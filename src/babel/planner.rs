//! Planning a babel run on the events seam, in steps (design §5.5).
//!
//! A babel key sends a [`PlanRequest`] and returns. This side reads the
//! buffer once, with `buffer-text`, and plans over that copy. One
//! events-seam call has a fuel budget, and reading and planning a large file
//! does not fit in one, so a [`Plan`] does a bounded amount of work per call
//! and emits [`EV_PLAN_STEP`] to itself for the next:
//!
//! 1. split the text into lines, [`SPLIT_BYTES`] a step;
//! 2. read the lines ([`IndexBuild`]), about [`READ_LINES`] a step;
//! 3. find the blocks asked for: the subtree's bounds, [`READ_LINES`] a
//!    step, or the confirm's keys, [`PLAN_BLOCKS`] a step;
//! 4. put them in the order they run, then check each, [`PLAN_BLOCKS`] a
//!    step;
//! 5. ask (the confirm, its keys packed [`PLAN_BLOCKS`] a step), or plan
//!    each block's run, [`PLAN_BLOCKS`] a step;
//! 6. claim the blocks, [`PLAN_BLOCKS`] a step, and hand the run to the
//!    jobs side, which is this same instance.
//!
//! Nothing a plan posts names a line: the confirm carries keys, and a
//! result is placed by finding its block again in the buffer as it is then.
//! So the copy growing stale while it is planned changes what runs only as
//! much as an edit made a moment before the key would have. Plans live in
//! guest memory between steps. Two plans of one buffer run side by side, but
//! claim one at a time, oldest first: a plan checks for running blocks when
//! it starts to claim, and no other plan of the buffer claims until it is
//! done, so the second to claim finds the first's blocks running.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use super::block::{self, Index, IndexBuild, Parsed, SrcBlock, SubtreeSearch};
use super::run::{self, Expansion, PlanRequest, Planned, RunRequest};
use super::Language;
use crate::lattice::plugin_host::host_services;
use crate::lattice::plugin_host::types::{ArgValue, Args, ConfirmPayload, EchoLevel, Effect};

/// The plugin event a [`Plan`] emits to itself to take its next step; the
/// payload is the plan's id.
pub(crate) const EV_PLAN_STEP: &str = "org/babel-plan-step";

/// How much text a step splits into lines. Splitting costs about 12 fuel a
/// byte (measured), so this is about an eighth of the events budget. A step
/// cuts after the last newline it reaches, so a line longer than this is
/// split over several steps, never searched to its end in one.
const SPLIT_BYTES: usize = 1 << 20;

/// How many lines a split step makes at most. Each costs up to 270 fuel on
/// top of its bytes (measured, on 1 MB of blank lines: 283M fuel, three
/// times the budget, under [`SPLIT_BYTES`] alone), so this many is a sixth
/// of the budget however short the lines.
const SPLIT_LINES: usize = 60_000;

/// About how many lines a step reads. A line that is not a keyword costs a
/// hundred or so fuel and a block about 20,000 (measured; a block counts as
/// [`block::BLOCK_LINES`] lines besides its own), so a step stays under a
/// fifth of the budget however the file mixes the two.
const READ_LINES: usize = 20_000;

/// How many claims a step finds the block of, when reading which blocks are
/// running: a decode and a lookup each, a few thousand fuel.
const CLAIMS_READ: usize = 1_000;

/// How many blocks a step orders, checks or plans the run of. Each is a
/// header lookup, a `:results` and `:var` resolution and a noweb expansion
/// of its body: tens of thousands of fuel, so this many is a tenth of the
/// budget with room for bodies larger than most.
pub(crate) const PLAN_BLOCKS: usize = 200;

/// The most code a tangle step plans, on top of [`PLAN_BLOCKS`]: a noweb
/// reference can make one block's tangled body far larger than the block,
/// and building it costs fuel by the byte.
const TANGLE_BYTES: usize = 1 << 20;

/// The buffer as the plan read it, and its lines, borrowed from it.
mod text {
    self_cell::self_cell!(
        pub(super) struct Text {
            owner: String,
            #[covariant]
            dependent: Lines,
        }
    );

    pub(super) type Lines<'a> = Vec<&'a str>;
}
use text::Text;

/// A text read in steps, as a plan reads its buffer: split into lines
/// [`SPLIT_BYTES`] a step, then read [`READ_LINES`] a step. For a walk that
/// holds its own copy of the text (export's), so it can plan over one read
/// rather than reading again each step.
pub(crate) struct Reading {
    text: Text,
    at: usize,
    scan: usize,
    build: Option<IndexBuild>,
    index: Option<Index>,
}

impl Reading {
    pub(crate) fn new(text: String) -> Self {
        Reading {
            text: Text::new(text, |_| Vec::new()),
            at: 0,
            scan: 0,
            build: None,
            index: None,
        }
    }

    /// Read a step further: `true` once the text is read, which may be
    /// this step.
    pub(crate) fn step(&mut self) -> bool {
        if self.index.is_some() {
            return true;
        }
        let Some(build) = &mut self.build else {
            let (at, scan) = (&mut self.at, &mut self.scan);
            if self.text.with_dependent_mut(|owner, lines| {
                split(owner, at, scan, lines, SPLIT_BYTES, SPLIT_LINES)
            }) {
                self.build = Some(IndexBuild::new());
            }
            return false;
        };
        if !build.step(self.text.borrow_dependent(), READ_LINES) {
            return false;
        }
        self.index = self.build.take().map(IndexBuild::finish);
        true
    }

    /// The text as read, once [`step`](Self::step) has said it is.
    pub(crate) fn parsed(&self) -> Option<Parsed<'_>> {
        Some(Parsed::over(
            self.text.borrow_dependent(),
            self.index.as_ref()?,
        ))
    }
}

thread_local! {
    /// The plans in flight, oldest first.
    static PLANS: RefCell<Vec<Plan>> = const { RefCell::new(Vec::new()) };
    static NEXT_PLAN: Cell<u64> = const { Cell::new(1) };
    /// How many plans have finished claiming: a plan whose read of the
    /// running blocks is older than the last reads them again before it
    /// claims.
    static CLAIMS_MADE: Cell<u64> = const { Cell::new(0) };
}

/// Which blocks of a buffer are running, read from its claims
/// [`CLAIMS_READ`] a step.
struct RunningRead {
    claims: Vec<String>,
    next: usize,
    found: HashSet<u32>,
    /// [`CLAIMS_MADE`] when the claims were listed.
    as_of: u64,
}

impl RunningRead {
    fn new(buffer: u32) -> Self {
        RunningRead {
            as_of: CLAIMS_MADE.with(Cell::get),
            claims: run::claims(buffer),
            next: 0,
            found: HashSet::new(),
        }
    }

    /// `true` once every claim is read.
    fn step(&mut self, doc: &Parsed, buffer: u32) -> bool {
        let end = (self.next + CLAIMS_READ).min(self.claims.len());
        for claim in &self.claims[self.next..end] {
            self.found.extend(run::claimed_block(doc, buffer, claim));
        }
        self.next = end;
        end == self.claims.len()
    }
}

/// A plan's read of the running blocks.
enum Running {
    /// Not begun: it waits while claims are being deleted, which still
    /// read as running.
    Unread,
    Reading(RunningRead),
    Read(HashSet<u32>),
}

/// One key's plan, between steps.
struct Plan {
    id: u64,
    request: PlanRequest,
    text: Text,
    stage: Stage,
    /// [`CLAIMS_MADE`] when the plan last read the running blocks.
    as_of: u64,
}

enum Stage {
    /// Splitting the text: split up to `at`, looked at up to `scan`.
    Split {
        at: usize,
        scan: usize,
    },
    Read(IndexBuild),
    /// Finding the bounds of the subtree the request was made in.
    Subtree {
        index: Index,
        search: SubtreeSearch,
    },
    /// Finding the confirm's blocks again, by key, from byte `at` of
    /// `packed`.
    Unpack {
        index: Index,
        packed: String,
        at: usize,
        found: Vec<SrcBlock>,
    },
    /// Putting the blocks asked for (`roots`, by `#+begin_src` line) in
    /// the order they run.
    Order {
        index: Index,
        roots: Vec<u32>,
        next: usize,
        expansion: Expansion,
    },
    /// Checking each block: a configured language, a plan that holds, not
    /// already running. `confirmed` when the confirm's `y` asked, so it is
    /// not asked again. `running` is read at the first step.
    Check {
        index: Index,
        order: Vec<SrcBlock>,
        checked: Vec<Language>,
        running: Running,
        languages: Vec<Language>,
        scheduled: Vec<String>,
        confirmed: bool,
    },
    /// Packing the keys of `order[..next]` for the confirm.
    Confirm {
        index: Index,
        order: Vec<SrcBlock>,
        packed: String,
        next: usize,
    },
    /// Planning each block's run.
    Start {
        index: Index,
        order: Vec<SrcBlock>,
        checked: Vec<Language>,
        batch: Vec<RunRequest>,
        scheduled: Vec<String>,
        notes: Vec<Effect>,
    },
    /// Planning a tangle's targets from `index.blocks[next..]`.
    Tangle {
        index: Index,
        next: usize,
        planning: super::tangle::Planning,
        file: Option<String>,
        languages: Vec<Language>,
    },
    /// Asking whether each of a tangle's targets may be written, from
    /// `targets[checked..]`, then writing them all in one post.
    TangleCheck {
        targets: Vec<super::tangle::Target>,
        checked: usize,
    },
    /// Claiming `batch[..claimed]`, then starting the run. A claim is a
    /// write to the plugin store, which is not free in fuel or in time.
    /// `recheck` reads the running blocks again first, when a plan has
    /// claimed since this one's check.
    Claim {
        index: Index,
        order: Vec<SrcBlock>,
        batch: Vec<RunRequest>,
        claimed: usize,
        notes: Vec<Effect>,
        recheck: Option<RunningRead>,
    },
}

/// What a step came to.
enum Step {
    More,
    Done(Vec<Effect>),
}

/// `on-event` for [`run::EV_PLAN`]: read the buffer and start a plan.
pub(crate) fn on_plan(payload: &[u8]) {
    let Ok(request) = rmp_serde::from_slice::<PlanRequest>(payload) else {
        super::jobs::post(super::echo(
            EchoLevel::Error,
            "org: a babel request was unreadable",
        ));
        return;
    };
    // A buffer closed before the plan ran has nothing to run.
    let Some(text) = host_services::buffer_text(request.buffer) else {
        return;
    };
    if let Planned::RemoveResult { at } = &request.what {
        // A result away from its block, which the key could not reach.
        // One call, from reading the buffer to posting the edit, so the
        // edit is made to the text it was worked out on as nearly as a
        // run's result is. The key sends this only for a file small enough
        // to read in one call.
        let lines: Vec<&str> = text.lines().collect();
        let begin = Parsed::new(&lines)
            .near(at.line, &at.lang, at.body_hash)
            .map(|b| b.begin_line);
        super::jobs::post(match begin {
            Some(begin) => {
                super::remove_result(request.buffer, &lines, text.ends_with('\n'), begin)
            }
            None => super::echo(
                EchoLevel::Info,
                "org: the source block changed before its result could be removed",
            ),
        });
        return;
    }
    let id = NEXT_PLAN.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    });
    PLANS.with(|plans| {
        plans.borrow_mut().push(Plan {
            id,
            request,
            text: Text::new(text, |_| Vec::new()),
            stage: Stage::Split { at: 0, scan: 0 },
            as_of: 0,
        })
    });
    host_services::emit_event(EV_PLAN_STEP, id.to_string().as_bytes());
}

/// `on-event` for [`EV_PLAN_STEP`]: one step of the plan it names.
pub(crate) fn on_step(payload: &[u8]) {
    let Some(id) = std::str::from_utf8(payload)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        super::jobs::post(super::echo(
            EchoLevel::Error,
            "org: a babel plan step was unreadable",
        ));
        return;
    };
    let step = PLANS.with(|plans| {
        let mut plans = plans.borrow_mut();
        // Absent when `:org-babel-cancel` dropped it.
        let at = plans.iter().position(|p| p.id == id)?;
        let buffer = plans[at].request.buffer;
        let waits = match plans[at].claiming() {
            None => false,
            // Starting to claim: not while older claims are being deleted.
            Some(0) if super::jobs::releasing() => true,
            Some(_) => plans[..at]
                .iter()
                .any(|p| p.request.buffer == buffer && p.claiming().is_some()),
        };
        let step = if waits { Step::More } else { plans[at].step() };
        if matches!(step, Step::Done(_)) {
            plans.remove(at);
        }
        Some(step)
    });
    match step {
        Some(Step::More) => host_services::emit_event(EV_PLAN_STEP, payload),
        Some(Step::Done(effects)) => {
            let effects: Vec<Effect> = effects
                .into_iter()
                .filter(|e| !matches!(e, Effect::None))
                .collect();
            if !effects.is_empty() {
                super::jobs::post(effects);
            }
        }
        None => {}
    }
}

/// `:org-babel-cancel`: the run plans of `buffer` stop, so none starts a
/// run after the cancel, and the claims of one claiming are let go. How
/// many plans stopped, and how many blocks they had claimed. A tangle is
/// not a run, and goes on.
pub(crate) fn cancel(buffer: u32) -> (usize, usize) {
    PLANS.with(|plans| {
        let mut plans = plans.borrow_mut();
        let (before, mut claimed_by_them) = (plans.len(), 0);
        plans.retain_mut(|p| {
            if p.request.buffer != buffer || matches!(p.request.what, Planned::Tangle { .. }) {
                return true;
            }
            if let Stage::Claim { batch, claimed, .. } = &mut p.stage {
                let mut claims = std::mem::take(batch);
                claims.truncate(*claimed);
                claimed_by_them += claims.len();
                super::jobs::release(claims);
            }
            false
        });
        (before - plans.len(), claimed_by_them)
    })
}

impl Plan {
    /// How many blocks the plan has claimed, once it is claiming.
    fn claiming(&self) -> Option<usize> {
        match self.stage {
            Stage::Claim { claimed, .. } => Some(claimed),
            _ => None,
        }
    }

    fn step(&mut self) -> Step {
        let Plan {
            request,
            text,
            stage,
            as_of,
            ..
        } = self;
        let next = match stage {
            Stage::Split { at, scan } => {
                let done = text.with_dependent_mut(|owner, lines| {
                    split(owner, at, scan, lines, SPLIT_BYTES, SPLIT_LINES)
                });
                if !done {
                    return Step::More;
                }
                Ok(Stage::Read(IndexBuild::new()))
            }
            Stage::Read(build) => {
                let lines = text.borrow_dependent();
                if !build.step(lines, READ_LINES) {
                    return Step::More;
                }
                begin(request, lines, std::mem::take(build).finish())
            }
            Stage::Subtree { index, search } => {
                let Some(found) = search.step(text.borrow_dependent(), READ_LINES) else {
                    return Step::More;
                };
                let Some((first, end)) = found else {
                    return Step::Done(super::echo(EchoLevel::Info, "org: not under a headline"));
                };
                let roots = index
                    .blocks
                    .iter()
                    .filter(|b| b.begin_line > first && b.end_line < end)
                    .map(|b| b.begin_line)
                    .collect();
                Ok(ordering(std::mem::take(index), roots))
            }
            Stage::Unpack {
                index,
                packed,
                at,
                found,
            } => {
                let lines = text.borrow_dependent();
                let doc = Parsed::over(lines, index);
                match run::unpack(&doc, packed, at, PLAN_BLOCKS, found) {
                    Some(false) => return Step::More,
                    Some(true) if !found.is_empty() => {
                        drop(doc);
                        let found = std::mem::take(found);
                        checking(std::mem::take(index), found, true)
                    }
                    // Found again by key: the user may have typed while the
                    // prompt was open, and what runs must be what it named.
                    _ => Err(super::echo(
                        EchoLevel::Warn,
                        "org: the blocks changed while the prompt was open — nothing ran",
                    )),
                }
            }
            Stage::Order {
                index,
                roots,
                next,
                expansion,
            } => {
                let lines = text.borrow_dependent();
                let mut budget = PLAN_BLOCKS;
                {
                    let doc = Parsed::over(lines, index);
                    loop {
                        match expansion.walk(&doc, &mut budget) {
                            Ok(true) => {}
                            Ok(false) => return Step::More,
                            Err(e) => return Step::Done(super::echo(EchoLevel::Error, e)),
                        }
                        let Some(&line) = roots.get(*next) else {
                            break;
                        };
                        if budget == 0 {
                            return Step::More;
                        }
                        budget -= 1;
                        *next += 1;
                        let Some(root) = doc.block_at(line) else {
                            continue;
                        };
                        if let Err(e) = expansion.push(&doc, root) {
                            return Step::Done(super::echo(EchoLevel::Error, e));
                        }
                    }
                }
                debug_assert!(!expansion.walking());
                let order = std::mem::take(&mut expansion.order);
                checking(std::mem::take(index), order, false)
            }
            Stage::Check {
                index,
                order,
                checked,
                running,
                languages,
                scheduled,
                confirmed,
            } => {
                let doc = Parsed::over(text.borrow_dependent(), index);
                match running {
                    Running::Unread if super::jobs::releasing() => return Step::More,
                    Running::Unread => {
                        *running = Running::Reading(RunningRead::new(request.buffer));
                        return Step::More;
                    }
                    Running::Reading(read) => {
                        if read.step(&doc, request.buffer) {
                            *as_of = read.as_of;
                            *running = Running::Read(std::mem::take(&mut read.found));
                        }
                        return Step::More;
                    }
                    Running::Read(_) => {}
                }
                let Running::Read(running) = running else {
                    return Step::More;
                };
                let end = (checked.len() + PLAN_BLOCKS).min(order.len());
                for block in &order[checked.len()..end] {
                    // Emacs refuses a buffer run that meets a language it
                    // cannot run, rather than skipping it; so does this.
                    let Some(lang) = languages.iter().find(|l| l.name == block.lang) else {
                        return Step::Done(super::unconfigured(&block.lang));
                    };
                    if let Err(e) = run::plan(&doc, block, lang, scheduled) {
                        return Step::Done(super::echo(EchoLevel::Error, e));
                    }
                    scheduled.extend(block.name.clone());
                    if running.contains(&block.begin_line) {
                        return Step::Done(already_running(block));
                    }
                    checked.push(lang.clone());
                }
                if checked.len() < order.len() {
                    return Step::More;
                }
                let ask = !*confirmed
                    && crate::option_or("babel.confirm", "true").eq_ignore_ascii_case("true");
                drop(doc);
                if ask {
                    Ok(Stage::Confirm {
                        index: std::mem::take(index),
                        order: std::mem::take(order),
                        packed: String::new(),
                        next: 0,
                    })
                } else {
                    Ok(Stage::Start {
                        index: std::mem::take(index),
                        order: std::mem::take(order),
                        checked: std::mem::take(checked),
                        batch: Vec::new(),
                        scheduled: Vec::new(),
                        notes: Vec::new(),
                    })
                }
            }
            Stage::Confirm {
                index,
                order,
                packed,
                next,
            } => {
                let doc = Parsed::over(text.borrow_dependent(), index);
                let end = (*next + PLAN_BLOCKS).min(order.len());
                run::pack(&doc, &order[*next..end], packed);
                *next = end;
                if end < order.len() {
                    return Step::More;
                }
                return Step::Done(vec![Effect::Confirm(ConfirmPayload {
                    prompt: run::prompt(order.iter()),
                    yes_action: super::RUN_CONFIRMED_NAME.to_string(),
                    no_action: None,
                    args: Args::List(vec![ArgValue::String(std::mem::take(packed))]),
                })]);
            }
            Stage::Start {
                index,
                order,
                checked,
                batch,
                scheduled,
                notes,
            } => {
                let doc = Parsed::over(text.borrow_dependent(), index);
                let (buffer, base) = (request.buffer, request.base.as_deref());
                let end = (batch.len() + PLAN_BLOCKS).min(order.len());
                for (block, lang) in order[batch.len()..end].iter().zip(&checked[batch.len()..]) {
                    match run::request(buffer, &doc, block, lang, base, scheduled, notes) {
                        Ok(r) => batch.push(r),
                        Err(e) => return Step::Done(super::echo(EchoLevel::Error, e)),
                    }
                }
                if batch.len() < order.len() {
                    return Step::More;
                }
                drop(doc);
                Ok(Stage::Claim {
                    index: std::mem::take(index),
                    order: std::mem::take(order),
                    batch: std::mem::take(batch),
                    claimed: 0,
                    notes: std::mem::take(notes),
                    recheck: None,
                })
            }
            Stage::Tangle {
                index,
                next,
                planning,
                file,
                languages,
            } => {
                let doc = Parsed::over(text.borrow_dependent(), index);
                let (first, bytes) = (*next, planning.bytes());
                while *next < doc.blocks.len()
                    && *next - first < PLAN_BLOCKS
                    && planning.bytes() - bytes < TANGLE_BYTES
                {
                    let block = std::slice::from_ref(&doc.blocks[*next]);
                    if let Err(e) = planning.step(&doc, block, file.as_deref(), languages) {
                        return Step::Done(super::tangle::refused(e));
                    }
                    *next += 1;
                }
                if *next < doc.blocks.len() {
                    return Step::More;
                }
                let targets = std::mem::take(planning).finish();
                if let Err(refusal) = super::tangle::precheck(&targets, file.as_deref()) {
                    return Step::Done(refusal);
                }
                Ok(Stage::TangleCheck {
                    targets,
                    checked: 0,
                })
            }
            Stage::TangleCheck { targets, checked } => {
                let end = (*checked + PLAN_BLOCKS).min(targets.len());
                for t in &targets[*checked..end] {
                    if let Err(refusal) = super::tangle::check_grant(t) {
                        return Step::Done(refusal);
                    }
                }
                *checked = end;
                if end < targets.len() {
                    return Step::More;
                }
                // Every grant asked, and none refused: all the writes go in
                // one post.
                return Step::Done(super::tangle::write(std::mem::take(targets)));
            }
            Stage::Claim {
                index,
                order,
                batch,
                claimed,
                notes,
                recheck,
            } => {
                let buffer = request.buffer;
                if *claimed == 0 && *as_of != CLAIMS_MADE.with(Cell::get) {
                    // Another plan of this buffer has claimed since this
                    // one's check: read the running blocks again. No plan
                    // of the buffer claims meanwhile; this one is first.
                    let doc = Parsed::over(text.borrow_dependent(), index);
                    let read = recheck.get_or_insert_with(|| RunningRead::new(buffer));
                    if !read.step(&doc, buffer) {
                        return Step::More;
                    }
                    if let Some(block) = order.iter().find(|b| read.found.contains(&b.begin_line)) {
                        return Step::Done(already_running(block));
                    }
                    *as_of = read.as_of;
                    *recheck = None;
                    return Step::More;
                }
                let end = (*claimed + PLAN_BLOCKS).min(batch.len());
                while *claimed < end {
                    let request = &batch[*claimed];
                    if let Err(e) =
                        host_services::store_put(&run::claim_key(buffer, &request.key), &[])
                    {
                        let label = request.label.clone();
                        let mut claims = std::mem::take(batch);
                        claims.truncate(*claimed);
                        super::jobs::release(claims);
                        return Step::Done(super::echo(
                            EchoLevel::Error,
                            format!("org: cannot start the {label}: {e}"),
                        ));
                    }
                    *claimed += 1;
                }
                if *claimed < batch.len() {
                    return Step::More;
                }
                CLAIMS_MADE.with(|n| n.set(n.get() + 1));
                // The claims are what the sign producer reads, so the signs
                // are up before the first process is.
                host_services::refresh_decorations();
                super::jobs::start_next(std::mem::take(batch));
                return Step::Done(std::mem::take(notes));
            }
        };
        match next {
            Ok(next) => {
                *stage = next;
                Step::More
            }
            Err(effects) => Step::Done(effects),
        }
    }
}

/// Look at the next `size` bytes of `text`, from `scan`, and split onto
/// `lines` what they finish, `max_lines` at most: from byte `at` to just
/// past the last newline among them (or the last line taken), or to the
/// end. `at` and `scan` move on; `true` once the whole text is split. Whole
/// lines only, so the lines are `text.lines()`'s.
fn split<'a>(
    text: &'a String,
    at: &mut usize,
    scan: &mut usize,
    lines: &mut Vec<&'a str>,
    size: usize,
    max_lines: usize,
) -> bool {
    let bytes = text.as_bytes();
    let from = (*scan).max(*at);
    let to = from.saturating_add(size.max(1)).min(bytes.len());
    let window = &bytes[from..to];
    // A newline byte is never inside a character, so one past it is a
    // character boundary.
    let cut = if to == bytes.len() {
        Some(to)
    } else {
        window
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|n| from + n + 1)
    };
    if let Some(cut) = cut {
        // What earlier steps looked at, `at..from`, has no newline: the
        // first line runs to the window's first newline, and only the
        // window is split, so a long line is never looked at twice.
        match window.iter().position(|&b| b == b'\n') {
            Some(n) => {
                let first = &text[*at..from + n];
                lines.push(first.strip_suffix('\r').unwrap_or(first));
                let room = max_lines.saturating_sub(1);
                let before = lines.len();
                lines.extend(text[from + n + 1..cut].lines().take(room));
                if lines.len() - before == room {
                    // Stopped at the cap, or exactly at it: the next step
                    // starts past the newline that ends the last line taken.
                    let end = lines.last().map_or(from + n, |l| {
                        l.as_ptr() as usize - text.as_ptr() as usize + l.len()
                    });
                    let next = match bytes.get(end..end + 2) {
                        Some(b"\r\n") => end + 2,
                        _ => (end + 1).min(bytes.len()),
                    };
                    *at = next;
                    *scan = next;
                    return *at == bytes.len();
                }
            }
            // The end, with no newline after the last line: it is the
            // rest of the text, which `lines` would also give whole.
            None if cut > *at => lines.push(&text[*at..cut]),
            None => {}
        }
        *at = cut;
    }
    *scan = to;
    *at == bytes.len()
}

/// What the plan does once the file is read: find the blocks `request`
/// asked for, then order them, or (for the confirm's `y`, whose blocks are
/// already in order) check them.
fn begin(request: &PlanRequest, lines: &[&str], index: Index) -> Result<Stage, Vec<Effect>> {
    match &request.what {
        Planned::Block { at } => {
            let Some(begin) = index
                .near(at.line, &at.lang, at.body_hash)
                .map(|b| b.begin_line)
            else {
                return Err(super::echo(
                    EchoLevel::Info,
                    "org: the source block changed before it could run",
                ));
            };
            Ok(ordering(index, vec![begin]))
        }
        Planned::Buffer => {
            let roots = index.blocks.iter().map(|b| b.begin_line).collect();
            Ok(ordering(index, roots))
        }
        Planned::Subtree { line, text } => Ok(Stage::Subtree {
            // Where the line the key was on is now; where it was, if it is
            // gone.
            search: SubtreeSearch::new(
                lines,
                block::line_near(lines, *line, text).unwrap_or(*line),
            ),
            index,
        }),
        Planned::Confirmed { packed } => Ok(Stage::Unpack {
            index,
            packed: packed.clone(),
            at: 0,
            found: Vec::new(),
        }),
        Planned::Tangle { file } => Ok(Stage::Tangle {
            index,
            next: 0,
            planning: super::tangle::Planning::default(),
            file: file.clone(),
            // A bad languages table costs `:tangle yes` its configured
            // extensions, not the tangle: babel's own names still apply.
            languages: super::languages().unwrap_or_default(),
        }),
        // Never planned in steps: `on_plan` answers it in one call.
        Planned::RemoveResult { .. } => Err(Vec::new()),
    }
}

/// The ordering of `roots`, the `#+begin_src` lines of the blocks asked for.
fn ordering(index: Index, roots: Vec<u32>) -> Stage {
    Stage::Order {
        expansion: Expansion::new(roots.iter().copied()),
        index,
        roots,
        next: 0,
    }
}

/// The check of `order`, or the echo saying why nothing runs.
fn checking(index: Index, order: Vec<SrcBlock>, confirmed: bool) -> Result<Stage, Vec<Effect>> {
    if order.is_empty() {
        return Err(super::echo(EchoLevel::Info, "org: no source blocks here"));
    }
    let languages = super::languages().map_err(|e| super::echo(EchoLevel::Error, e))?;
    Ok(Stage::Check {
        index,
        running: Running::Unread,
        checked: Vec::with_capacity(order.len()),
        order,
        languages,
        scheduled: Vec::new(),
        confirmed,
    })
}

fn already_running(block: &SrcBlock) -> Vec<Effect> {
    super::echo(
        EchoLevel::Info,
        format!(
            "org: the {} is already running — :org-babel-cancel stops it",
            run::label(block)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The roots `C-c C-c` on `line` of `before` runs once the plan reads
    /// `after`, the text an edit made in between.
    fn block_roots(before: &str, line: u32, after: &str) -> Option<Vec<u32>> {
        let before: Vec<&str> = before.lines().collect();
        let block = block::src_block_at(&before, line).expect("a block at the key");
        let first = block::src_block_at(&before, line)
            .map(|b| b.begin_line)
            .unwrap();
        let request = PlanRequest {
            buffer: 1,
            base: None,
            what: Planned::Block {
                at: super::super::run::BlockAt::of(&block, first),
            },
        };
        let lines: Vec<&str> = after.lines().collect();
        let mut build = IndexBuild::new();
        while !build.step(&lines, usize::MAX) {}
        match begin(&request, &lines, build.finish()).ok()? {
            Stage::Order { roots, .. } => Some(roots),
            _ => panic!("a block's plan orders it"),
        }
    }

    /// Text typed above the block between the key and the plan's read moves
    /// it: the plan runs the block the key was on, where it is now.
    #[test]
    fn a_block_moved_before_the_plan_reads_is_the_one_run() {
        let doc = "* Run\n#+begin_src sh\necho hi\n#+end_src\nafter\n";
        let moved = format!("new line\nanother\n{doc}");
        assert_eq!(block_roots(doc, 2, &moved), Some(vec![3]));
        assert_eq!(block_roots(doc, 2, doc), Some(vec![1]));
        // Its twin far above is not it.
        let twin = "#+begin_src sh\necho hi\n#+end_src\n";
        let doc = format!("{twin}{}{twin}", "prose\n".repeat(20));
        let moved = format!("x\ny\n{doc}");
        assert_eq!(block_roots(&doc, 24, &moved), Some(vec![25]));
        assert_eq!(block_roots(&doc, 1, &moved), Some(vec![2]));
    }

    /// A block whose body changed between the key and the read is not run.
    #[test]
    fn a_block_changed_before_the_plan_reads_is_not_run() {
        let doc = "#+begin_src sh\necho hi\n#+end_src\n";
        let changed = "#+begin_src sh\necho ho\n#+end_src\n";
        assert_eq!(block_roots(doc, 1, changed), None);
    }

    /// The split in steps is `str::lines`, wherever a step's cut falls:
    /// in `\r\n`, in a multibyte character, before a missing final newline.
    #[test]
    fn the_split_in_steps_is_the_split_in_one() {
        let texts = [
            "a\r\nb\n\nc\r",
            "é\nü\r\n\n\nlast",
            "one line, no newline",
            "a line longer than any step's look\nshort\n",
            "\n\n\n",
            "",
            "a\r\n\r\n\n\rx\r\n",
        ];
        for t in texts {
            let text = t.repeat(3);
            for size in [0, 1, 2, 3, 7, SPLIT_BYTES] {
                for max in [1, 2, 3, 5, SPLIT_LINES] {
                    let mut lines = Vec::new();
                    let (mut at, mut scan) = (0, 0);
                    while !split(&text, &mut at, &mut scan, &mut lines, size, max) {}
                    let what = format!("{t:?} by {size} bytes, {max} lines");
                    assert_eq!(lines, text.lines().collect::<Vec<_>>(), "{what}");
                }
            }
        }
    }

    /// A text read in steps is read as it is in one: its lines, and its
    /// blocks, past a split step's line cap.
    #[test]
    fn a_reading_in_steps_is_the_reading_in_one() {
        let text = format!(
            "#+begin_src sh\necho a\n#+end_src\n{}#+begin_src sh\necho b\n#+end_src\n",
            "\n".repeat(SPLIT_LINES * 2 + 7)
        );
        let mut reading = Reading::new(text.clone());
        let mut steps = 0;
        while !reading.step() {
            steps += 1;
        }
        assert!(steps > 2, "split over steps: {steps}");
        let read = reading.parsed().expect("read");
        let lines: Vec<&str> = text.lines().collect();
        let whole = Parsed::new(&lines);
        assert_eq!(read.lines, &lines[..]);
        assert_eq!(read.blocks, whole.blocks);
    }

    /// A step makes no more than its lines, however short they are.
    #[test]
    fn a_split_step_is_bounded_by_lines() {
        let text = "\n".repeat(10);
        let (mut lines, mut at, mut scan) = (Vec::new(), 0, 0);
        assert!(!split(
            &text,
            &mut at,
            &mut scan,
            &mut lines,
            SPLIT_BYTES,
            4
        ));
        assert_eq!(lines.len(), 4);
        while !split(&text, &mut at, &mut scan, &mut lines, SPLIT_BYTES, 4) {}
        assert_eq!(lines.len(), 10);
    }
}
