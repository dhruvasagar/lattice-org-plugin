//! Planning and starting a run (design §5.5).
//!
//! A babel key sends a [`PlanRequest`] and returns: planning reads the
//! whole buffer and asks about every block, which is work that grows with
//! the file, and a grammar call runs while the editor waits. The events seam
//! plans it in steps ([`super::planner`]) and posts the confirm, or claims
//! the blocks in the store (so a second run is refused and the running sign
//! can find them) and hands the jobs side the run request, where the script
//! is written and the process spawned. This module is what a plan is made
//! of: a block's [`plan`] and [`request`], the order a run's blocks go in
//! ([`Expansion`]), and the confirm's prompt and packed keys.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::block::{BlockKey, Parsed, SrcBlock};
use super::results::{Collection, ResultsSpec};
use super::vars::Binding;
use super::wrappers::Wrapper;
use super::Language;
use crate::lattice::plugin_host::buffer::Document;
use crate::lattice::plugin_host::host_services;
use crate::lattice::plugin_host::types::{EchoLevel, Effect};

/// The plugin event carrying a [`PlanRequest`] from a babel key to the
/// events seam.
pub(crate) const EV_PLAN: &str = "org/babel-plan";

/// What a babel key asks the events seam to do, over the buffer as it is
/// when the plan runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PlanRequest {
    pub(crate) buffer: u32,
    /// The directory of the buffer's file, which only the key can read.
    pub(crate) base: Option<String>,
    pub(crate) what: Planned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Planned {
    /// `C-c C-c`: this block.
    Block { at: BlockAt },
    /// `:org-babel-execute-buffer`.
    Buffer,
    /// `:org-babel-execute-subtree`: the blocks under the headline above
    /// the line that was `line`, whose text is `text`.
    Subtree { line: u32, text: String },
    /// The confirm's `y`: the blocks it named, by [`pack`]ed keys.
    Confirmed { packed: String },
    /// `:org-babel-remove-result`: the result of this block.
    RemoveResult { at: BlockAt },
    /// `:org-babel-tangle`, of the buffer whose file is `file`.
    Tangle { file: Option<String> },
}

/// A source block as the key saw it: where its `#+begin_src` was, and what
/// makes it that block wherever it has moved since. The events seam reads
/// the buffer a moment after the key, and text typed in that moment moves
/// lines; the block is found again as a result's key finds it (§5.3), the
/// one of its language and body nearest where it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BlockAt {
    pub(crate) line: u32,
    pub(crate) lang: String,
    pub(crate) body_hash: u64,
}

impl BlockAt {
    /// `block`, read by the key, whose `#+begin_src` is on `line` of the
    /// buffer.
    pub(crate) fn of(block: &SrcBlock, line: u32) -> Self {
        BlockAt {
            line,
            lang: block.lang.clone(),
            body_hash: super::block::body_hash_of(block),
        }
    }
}

/// Send `request` to the events seam. What the key returns: the plan's
/// answer is posted from there.
pub(crate) fn request_plan(request: &PlanRequest) -> Vec<Effect> {
    match rmp_serde::to_vec(request) {
        Ok(bytes) => {
            host_services::emit_event(EV_PLAN, &bytes);
            vec![Effect::None]
        }
        Err(e) => super::echo(EchoLevel::Error, format!("org: cannot plan the run: {e}")),
    }
}

/// Where a running block's claim lives: `babel/run/<buffer>/<key>`.
pub(crate) const RUN_PREFIX: &str = "babel/run/";

/// The claim prefix of one buffer.
pub(crate) fn buffer_prefix(buffer: u32) -> String {
    format!("{RUN_PREFIX}{buffer}/")
}

/// The claim of one block.
pub(crate) fn claim_key(buffer: u32, key: &str) -> String {
    format!("{}{key}", buffer_prefix(buffer))
}

/// Everything the events seam needs to run a block and put its result back
/// — a run request is a LIST of these, run in order (`execute-buffer`),
/// so it never has to re-read the configuration the user may be editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RunRequest {
    pub(crate) buffer: u32,
    /// [`BlockKey::encode`].
    pub(crate) key: String,
    /// How the block is named in messages: `sh block "disk"` or `sh block`.
    pub(crate) label: String,
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    pub(crate) ext: String,
    /// The body as written; the `:var` prelude goes ahead of it at start,
    /// once every binding is known.
    pub(crate) body: String,
    /// `#+NAME:`, which later blocks in the chain wait on.
    pub(crate) name: Option<String>,
    /// `:var`, in order: values, or the earlier block each waits on.
    pub(crate) vars: Vec<(String, Binding)>,
    /// The block's language, for `:results code`.
    pub(crate) lang: String,
    /// The effective `:results`, parsed.
    pub(crate) results: ResultsSpec,
    /// The language's value wrapper, when `results` collects `value`.
    pub(crate) wrapper: Option<Wrapper>,
    /// `:dir` as written, quotes stripped; resolved in the events seam,
    /// where the environment (`HOME`) can be read.
    pub(crate) dir: Option<String>,
    /// The directory of the buffer's file: where a block runs without
    /// `:dir`, and what a relative `:dir` is relative to, as in emacs.
    pub(crate) base: Option<String>,
    /// `org.babel.min-lines-for-block-output`.
    pub(crate) min_block: usize,
    /// `org.babel.max-output-lines`.
    pub(crate) max_lines: usize,
    /// `:session`: the session's name, `""` for the language's
    /// default one; `None` runs the block as a script.
    pub(crate) session: Option<String>,
    /// The language's `session-args`, `{driver}` filled in.
    pub(crate) session_args: Vec<String>,
    /// The export run this block runs for, when an export runs it: its
    /// result goes to that export's copy of the file, never the buffer, and
    /// it takes no claim, since the buffer's block is not what runs.
    #[serde(default)]
    pub(crate) export: Option<u64>,
}

/// How a block is named to the user.
pub(crate) fn label(block: &SrcBlock) -> String {
    match &block.name {
        Some(n) => format!("{} block \"{n}\"", block.lang),
        None => format!("{} block", block.lang),
    }
}

/// The `#+begin_src` lines of the blocks in `doc` with a run in flight.
/// The claims of `buffer`'s runs in flight, as store keys, for
/// [`claimed_block`] to find a block for, a share at a time: a large run
/// holds thousands, and finding each one's block costs thousands of fuel.
pub(crate) fn claims(buffer: u32) -> Vec<String> {
    host_services::store_keys(&buffer_prefix(buffer))
}

/// The `#+begin_src` line in `doc` of the block `claim` (one of
/// [`claims`]) is on. Found again, not compared by key: an unnamed block's
/// key records the line it was on, and the user may have typed above it
/// since.
pub(crate) fn claimed_block(doc: &Parsed, buffer: u32, claim: &str) -> Option<u32> {
    let key = BlockKey::decode(claim.strip_prefix(&buffer_prefix(buffer))?)?;
    doc.find(&key).map(|b| b.begin_line)
}

fn number_option(name: &str, default: usize) -> usize {
    crate::option_or(name, &default.to_string())
        .trim()
        .parse()
        .unwrap_or(default)
}

/// The plugin event that asks the events seam to stop this buffer's runs;
/// the payload is the buffer id, as text.
pub(crate) const EV_CANCEL: &str = "org/babel-cancel";

thread_local! {
    /// Whether this session has said that a language without a value
    /// wrapper runs `:results value` as output — said once (design §5.2).
    static VALUE_NOTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a block's header and language make of a run.
pub(crate) struct Plan {
    pub(crate) results: ResultsSpec,
    pub(crate) wrapper: Option<Wrapper>,
    /// `value` was asked for and cannot be had, so it runs as output.
    pub(crate) fell_back: bool,
    /// `:var`: values, or blocks earlier in the chain.
    pub(crate) vars: Vec<(String, Binding)>,
    /// The body as it runs: noweb-expanded when `:noweb` says so.
    pub(crate) body: String,
    /// `:session` and the arguments that start it.
    pub(crate) session: Option<(String, Vec<String>)>,
}

/// What a block's `:results`, `:var` and language make of a run, or why it
/// cannot run. `scheduled` names the blocks running before it in the same
/// chain, whose fresh results its `:var`s take.
pub(crate) fn plan(
    doc: &Parsed,
    block: &SrcBlock,
    lang: &Language,
    scheduled: &[String],
) -> Result<Plan, String> {
    let wrapper = match &lang.value {
        None => None,
        Some(name) => Some(Wrapper::named(name).ok_or_else(|| {
            format!(
                "org: no value wrapper \"{name}\" for {} — python, ruby, node or sh",
                lang.name
            )
        })?),
    };
    let header = doc.header(block);
    let mut spec = ResultsSpec::parse(&header.results(), wrapper.is_some())?;
    let fell_back = spec.collection == Collection::Value && wrapper.is_none();
    if fell_back {
        spec.collection = Collection::Output;
    }
    // Resolved now, on the grammar seam, from the text the user sees: a bad
    // reference refuses before the confirm, and nothing runs.
    let vars = super::vars::resolve(doc, &header, scheduled)?;
    if !vars.is_empty() && wrapper.is_none() {
        return Err(format!(
            "org: {} cannot take `:var` — name its language in its org.babel.languages \
             entry: `value = \"sh\"` (or python, ruby, node)",
            lang.name
        ));
    }
    let body = super::noweb::expand(doc, block, super::noweb::Context::Run)?;
    let session = session_of(&header, lang, wrapper)?;
    Ok(Plan {
        results: spec,
        wrapper,
        fell_back,
        vars,
        body,
        session,
    })
}

/// `:session`: its name (`""` for a bare `:session`, the language's default)
/// and the arguments that start it, or `None` for `none` and no header. A
/// session runs each block through its wrapper's driver, so it needs the
/// record to say how to start one, and a wrapper to drive it.
fn session_of(
    header: &super::header_args::HeaderArgs,
    lang: &Language,
    wrapper: Option<Wrapper>,
) -> Result<Option<(String, Vec<String>)>, String> {
    let Some(words) = header.get("session") else {
        return Ok(None);
    };
    let name = words.join(" ").trim().trim_matches('"').to_string();
    if name.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let Some(args) = &lang.session_args else {
        return Err(format!(
            "org: {} has no sessions — give its org.babel.languages entry `session-args` \
             (see the babel guide's Sessions)",
            lang.name
        ));
    };
    let Some(wrapper) = wrapper else {
        return Err(format!(
            "org: a {} `:session` needs a value wrapper — name it in its org.babel.languages \
             entry: `value = \"sh\"` (or python, ruby, node)",
            lang.name
        ));
    };
    let driver = wrapper.driver();
    let mut filled = Vec::with_capacity(args.len());
    for a in args {
        if !a.contains("{driver}") {
            filled.push(a.clone());
            continue;
        }
        let Some(d) = driver else {
            return Err(format!(
                "org: {}'s session-args name `{{driver}}`, and its wrapper has none — sh reads \
                 its commands from stdin, so leave it out",
                lang.name
            ));
        };
        filled.push(a.replace("{driver}", d));
    }
    if driver.is_some() && !args.iter().any(|a| a.contains("{driver}")) {
        return Err(format!(
            "org: {}'s session-args must pass `{{driver}}` to the interpreter, which is what \
             reads the blocks (see the babel guide's Sessions)",
            lang.name
        ));
    }
    Ok(Some((name, filled)))
}

/// The directory of `doc`'s file, if it has one.
pub(crate) fn base_dir(doc: &Document) -> Option<String> {
    let path = doc.path()?;
    let (dir, _) = path.rsplit_once('/')?;
    Some(if dir.is_empty() {
        "/".to_string()
    } else {
        dir.to_string()
    })
}

/// The confirm prompt for `blocks`: `Run sh block "disk"? (y/n)` for one,
/// `Run 4 blocks (sh ×3, python)? (y/n)` for several — a count per language,
/// in the order they first appear.
pub(crate) fn prompt<'a>(blocks: impl IntoIterator<Item = &'a SrcBlock>) -> String {
    format!("Run {}? (y/n)", tally(blocks))
}

/// What `blocks` are, for a question about running them: `sh block "disk"`
/// for one, `4 blocks (sh ×3, python)` for several.
pub(crate) fn tally<'a>(blocks: impl IntoIterator<Item = &'a SrcBlock>) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    let (mut n, mut first) = (0, None);
    for b in blocks {
        n += 1;
        first.get_or_insert(b);
        match counts.iter_mut().find(|(l, _)| *l == b.lang) {
            Some(c) => c.1 += 1,
            None => counts.push((&b.lang, 1)),
        }
    }
    if let (1, Some(block)) = (n, first) {
        return label(block);
    }
    let langs: Vec<String> = counts
        .iter()
        .map(|(l, n)| {
            if *n == 1 {
                l.to_string()
            } else {
                format!("{l} ×{n}")
            }
        })
        .collect();
    format!("{n} blocks ({})", langs.join(", "))
}

/// The keys of `blocks`, added to `packed`, the confirm's ONE argument: a
/// confirm's arguments are cut to the yes-action's declared arity, and a
/// block name cannot hold a newline, so one string with one key per line is
/// lossless. A slice at a time, so a plan can pack many over several calls.
pub(crate) fn pack(doc: &Parsed, blocks: &[SrcBlock], packed: &mut String) {
    for b in blocks {
        if !packed.is_empty() {
            packed.push('\n');
        }
        packed.push_str(&doc.key(b).encode());
    }
}

/// Up to `n` more of the blocks `packed` names, from byte `at`, which moves
/// on, found again in `doc` as it is now (the user may have edited while the
/// prompt was open) and added to `found`. `None` if one is gone, else
/// whether every key is read.
pub(crate) fn unpack(
    doc: &Parsed,
    packed: &str,
    at: &mut usize,
    n: usize,
    found: &mut Vec<SrcBlock>,
) -> Option<bool> {
    for _ in 0..n {
        let rest = packed.get(*at..).unwrap_or_default();
        if rest.is_empty() {
            return Some(true);
        }
        let len = rest.find('\n').map_or(rest.len(), |i| i + 1);
        *at += len;
        let key = rest[..len].trim_end_matches('\n').trim_end_matches('\r');
        found.push(doc.find(&BlockKey::decode(key)?)?.clone());
    }
    Some(*at >= packed.len())
}

/// `blocks` with what they need run first: a block a `:var` names
/// that has no `#+RESULTS:`, or that is in this run anyway, runs before the
/// block naming it, and each block runs once. A cycle over names refuses the
/// whole run before anything starts.
pub(crate) fn expand(doc: &Parsed, blocks: &[SrcBlock]) -> Result<Vec<SrcBlock>, String> {
    let mut expansion = Expansion::new(blocks.iter().map(|b| b.begin_line));
    for b in blocks {
        expansion.push(doc, b)?;
        let mut unbounded = usize::MAX;
        expansion.walk(doc, &mut unbounded)?;
    }
    Ok(expansion.order)
}

/// [`expand`], resumable: a root is [`push`](Self::push)ed, then
/// [`walk`](Self::walk)ed a bounded number of blocks at a time, so a plan of
/// many blocks, or of one long `:var` chain, can do it over several calls.
/// Linear in the blocks it orders: what is ordered, what is on the path and
/// what was asked for are sets, and the path is a stack, not recursion.
#[derive(Default)]
pub(crate) struct Expansion {
    /// The blocks in the order they run.
    pub(crate) order: Vec<SrcBlock>,
    /// The `#+begin_src` lines of [`order`](Self::order).
    ordered: HashSet<u32>,
    /// The `#+begin_src` lines of the blocks the run was asked for.
    asked: HashSet<u32>,
    /// The walk in progress, from its root down: each block, and the names
    /// its `:var`s have still to visit, the next one last.
    path: Vec<(SrcBlock, Vec<String>)>,
    /// The `#+begin_src` lines of [`path`](Self::path).
    on_path: HashSet<u32>,
}

impl Expansion {
    /// An expansion of a run asked for the blocks on `asked`.
    pub(crate) fn new(asked: impl IntoIterator<Item = u32>) -> Self {
        Expansion {
            asked: asked.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether a walk is under way.
    pub(crate) fn walking(&self) -> bool {
        !self.path.is_empty()
    }

    /// Visit `block`: nothing if it is ordered already, the cycle if it is
    /// on the path, else onto the path for [`walk`](Self::walk).
    pub(crate) fn push(&mut self, doc: &Parsed, block: &SrcBlock) -> Result<(), String> {
        if self.ordered.contains(&block.begin_line) {
            return Ok(());
        }
        if self.on_path.contains(&block.begin_line) {
            let at = self
                .path
                .iter()
                .position(|(b, _)| b.begin_line == block.begin_line)
                .unwrap_or(0);
            let names: Vec<String> = self.path[at..]
                .iter()
                .map(|(b, _)| b)
                .chain(std::iter::once(block))
                .map(|b| b.name.clone().unwrap_or_else(|| label(b)))
                .collect();
            return Err(format!(
                "org: these blocks need each other's results ({}); nothing ran",
                names.join(" → ")
            ));
        }
        let mut names = super::vars::references(&doc.header(block));
        names.reverse();
        self.on_path.insert(block.begin_line);
        self.path.push((block.clone(), names));
        Ok(())
    }

    /// Go on with the walk, `budget` steps at most (a name looked up, or a
    /// block ordered), each taken off `budget`. `Ok(true)` once the path is
    /// empty: the root and all it needs are ordered.
    pub(crate) fn walk(&mut self, doc: &Parsed, budget: &mut usize) -> Result<bool, String> {
        while let Some((_, names)) = self.path.last_mut() {
            if *budget == 0 {
                return Ok(false);
            }
            *budget -= 1;
            if let Some(name) = names.pop() {
                let Some(dep) = doc.named(&name) else {
                    continue;
                };
                if dep.results.is_none() || self.asked.contains(&dep.begin_line) {
                    self.push(doc, dep)?;
                }
            } else if let Some((block, _)) = self.path.pop() {
                self.on_path.remove(&block.begin_line);
                self.ordered.insert(block.begin_line);
                self.order.push(block);
            }
        }
        Ok(true)
    }
}

/// The run of `block`, in `lang`, one of the blocks in `doc`: `scheduled`
/// names the blocks run before it in the same batch, whose fresh results
/// its `:var`s take, and gains its name. A note for the user (a `value` run
/// as output) goes to `notes`; `Err` is why it cannot run.
pub(crate) fn request(
    buffer: u32,
    doc: &Parsed,
    block: &SrcBlock,
    lang: &Language,
    base: Option<&str>,
    scheduled: &mut Vec<String>,
    notes: &mut Vec<Effect>,
) -> Result<RunRequest, String> {
    let Plan {
        results,
        wrapper,
        fell_back,
        vars,
        body,
        session,
    } = plan(doc, block, lang, scheduled)?;
    scheduled.extend(block.name.clone());
    if fell_back && !VALUE_NOTED.with(|n| n.replace(true)) {
        notes.extend(super::echo(
            EchoLevel::Info,
            format!(
                "org: {} has no value wrapper, so `:results value` runs as output \
                 — name one in its org.babel.languages entry",
                lang.name
            ),
        ));
    }
    let header = doc.header(block);
    let dir = header
        .get("dir")
        .map(|w| w.join(" ").trim_matches('"').to_string());
    Ok(RunRequest {
        buffer,
        key: doc.key(block).encode(),
        label: label(block),
        command: lang.command.clone(),
        args: lang
            .args
            .clone()
            .unwrap_or_else(|| vec!["{file}".to_string()]),
        ext: lang.ext.clone().unwrap_or_else(|| lang.name.clone()),
        body,
        name: block.name.clone(),
        vars,
        lang: block.lang.clone(),
        results,
        wrapper,
        dir,
        base: base.map(str::to_string),
        min_block: number_option("babel.min-lines-for-block-output", 10),
        max_lines: number_option("babel.max-output-lines", 10_000),
        session: session.as_ref().map(|(n, _)| n.clone()),
        session_args: session.map(|(_, a)| a).unwrap_or_default(),
        export: None,
    })
}

/// `:org-babel-cancel`: the events seam owns the jobs, so ask it, and it
/// says what it stopped. Nothing is counted here: a run's claims may be
/// thousands, and listing them is more than a key's fuel.
pub(crate) fn cancel(buffer: u32) -> Vec<Effect> {
    host_services::emit_event(EV_CANCEL, buffer.to_string().as_bytes());
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::super::block::src_blocks;
    use super::*;

    fn names(blocks: &[SrcBlock]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| b.name.clone().unwrap_or_default())
            .collect()
    }

    fn named(doc: &Parsed, name: &str) -> SrcBlock {
        doc.named(name).unwrap().clone()
    }

    #[test]
    fn what_a_block_needs_runs_first_and_once() {
        let doc = "#+NAME: a\n#+begin_src sh\nx\n#+end_src\n\
                   #+NAME: b\n#+begin_src sh :var x=a\nx\n#+end_src\n\
                   #+NAME: c\n#+begin_src sh :var y=b z=a\nx\n#+end_src\n";
        let lines: Vec<&str> = doc.lines().collect();
        let doc = Parsed::new(&lines);
        let order = expand(&doc, &[named(&doc, "c")]).unwrap();
        assert_eq!(names(&order), ["a", "b", "c"]);
        // The whole buffer: `a` and `b` are in the run already, and run once.
        let order = expand(&doc, &doc.blocks).unwrap();
        assert_eq!(names(&order), ["a", "b", "c"]);
    }

    #[test]
    fn a_result_in_the_file_is_read_not_rerun() {
        let doc = "#+NAME: a\n#+begin_src sh\nx\n#+end_src\n\n#+RESULTS: a\n: 1\n\n\
                   #+NAME: b\n#+begin_src sh :var x=a\nx\n#+end_src\n";
        let lines: Vec<&str> = doc.lines().collect();
        let doc = Parsed::new(&lines);
        assert_eq!(names(&expand(&doc, &[named(&doc, "b")]).unwrap()), ["b"]);
    }

    #[test]
    fn a_later_block_in_the_run_moves_before_what_needs_it() {
        let doc = "#+NAME: b\n#+begin_src sh :var x=a\nx\n#+end_src\n\
                   #+NAME: a\n#+begin_src sh\nx\n#+end_src\n\n#+RESULTS: a\n: old\n";
        let lines: Vec<&str> = doc.lines().collect();
        let doc = Parsed::new(&lines);
        assert_eq!(
            names(&expand(&doc, &doc.blocks).unwrap()),
            ["a", "b"],
            "`a` runs in this run anyway, so `b` takes its fresh result"
        );
    }

    /// A chain far longer than any step: ordered in full, needs first,
    /// whether walked at once or a step at a time, with no recursion.
    #[test]
    fn a_long_var_chain_is_ordered_in_steps() {
        let n = 5_000;
        let mut text = String::from("#+NAME: b0\n#+begin_src sh\necho 0\n#+end_src\n");
        for i in 1..n {
            text.push_str(&format!(
                "#+NAME: b{i}\n#+begin_src sh :var x=b{}\necho {i}\n#+end_src\n",
                i - 1
            ));
        }
        let l: Vec<&str> = text.lines().collect();
        let doc = Parsed::new(&l);
        let last = named(&doc, &format!("b{}", n - 1));
        let whole = expand(&doc, std::slice::from_ref(&last)).unwrap();
        assert_eq!(names(&whole).len(), n);
        assert_eq!(names(&whole)[..2], ["b0", "b1"]);
        let mut stepped = Expansion::new([last.begin_line]);
        stepped.push(&doc, &last).unwrap();
        let mut steps = 0;
        loop {
            let mut budget = 3;
            if stepped.walk(&doc, &mut budget).unwrap() {
                break;
            }
            steps += 1;
        }
        assert!(steps > n / 2, "{steps} steps");
        assert_eq!(stepped.order, whole);
    }

    #[test]
    fn a_cycle_names_itself() {
        let doc = "#+NAME: a\n#+begin_src sh :var x=b\nx\n#+end_src\n\
                   #+NAME: b\n#+begin_src sh :var y=a\nx\n#+end_src\n";
        let lines: Vec<&str> = doc.lines().collect();
        let doc = Parsed::new(&lines);
        let e = expand(&doc, &[named(&doc, "a")]).unwrap_err();
        assert!(e.contains("a → b → a"), "{e}");
        assert!(e.contains("nothing ran"), "{e}");
    }

    fn lang(name: &str) -> Language {
        Language {
            name: name.to_string(),
            command: name.to_string(),
            args: None,
            ext: None,
            session_args: None,
            value: None,
        }
    }

    fn session(
        lang: &Language,
        value: Option<Wrapper>,
        header: &str,
    ) -> Result<Option<(String, Vec<String>)>, String> {
        let text = format!("#+begin_src {} {header}\nx\n#+end_src\n", lang.name);
        let lines: Vec<&str> = text.lines().collect();
        let doc = Parsed::new(&lines);
        session_of(&doc.header(&doc.blocks[0]), lang, value)
    }

    #[test]
    fn a_session_needs_session_args_a_wrapper_and_the_driver() {
        let mut py = lang("python");
        assert_eq!(
            session(&py, Some(Wrapper::Python), "").unwrap(),
            None,
            "no header"
        );
        assert_eq!(
            session(&py, Some(Wrapper::Python), ":session none").unwrap(),
            None
        );
        let e = session(&py, Some(Wrapper::Python), ":session").unwrap_err();
        assert!(e.contains("python has no sessions"), "{e}");

        py.session_args = Some(vec!["-c".to_string(), "{driver}".to_string()]);
        let (name, args) = session(&py, Some(Wrapper::Python), ":session main")
            .unwrap()
            .unwrap();
        assert_eq!(name, "main");
        assert_eq!(
            args[1],
            Wrapper::Python.driver().unwrap(),
            "{{driver}} filled in"
        );
        assert_eq!(
            session(&py, Some(Wrapper::Python), ":session")
                .unwrap()
                .unwrap()
                .0,
            "",
            "a bare :session is the default one"
        );
        let e = session(&py, None, ":session").unwrap_err();
        assert!(e.contains("value wrapper"), "{e}");

        py.session_args = Some(vec!["-i".to_string()]);
        let e = session(&py, Some(Wrapper::Python), ":session").unwrap_err();
        assert!(
            e.contains("{driver}"),
            "a driver-less python would read nothing: {e}"
        );

        let mut sh = lang("sh");
        sh.session_args = Some(vec!["{driver}".to_string()]);
        let e = session(&sh, Some(Wrapper::Sh), ":session").unwrap_err();
        assert!(e.contains("sh reads"), "{e}");
        sh.session_args = Some(Vec::new());
        assert!(session(&sh, Some(Wrapper::Sh), ":session")
            .unwrap()
            .is_some());
    }

    #[test]
    fn the_prompt_names_one_block_or_counts_several_by_language() {
        let text = "#+NAME: disk\n#+begin_src sh\nx\n#+end_src\n#+begin_src sh\ny\n#+end_src\n\
                    #+begin_src python\nz\n#+end_src\n#+begin_src sh\nw\n#+end_src\n";
        let l: Vec<&str> = text.lines().collect();
        let blocks = src_blocks(&l);
        assert_eq!(prompt(&blocks[..1]), "Run sh block \"disk\"? (y/n)");
        assert_eq!(prompt(&blocks), "Run 4 blocks (sh ×3, python)? (y/n)");
    }

    #[test]
    fn packed_keys_find_their_blocks_after_an_edit_above() {
        let text = "#+begin_src sh\nx\n#+end_src\n#+begin_src sh\nx\n#+end_src\n";
        let l: Vec<&str> = text.lines().collect();
        let doc = Parsed::new(&l);
        // Packed and unpacked a block a step, as a plan does many.
        let mut packed = String::new();
        for b in doc.blocks.chunks(1) {
            pack(&doc, b, &mut packed);
        }
        let moved = format!("new\n{text}");
        let l2: Vec<&str> = moved.lines().collect();
        let doc2 = Parsed::new(&l2);
        let (mut at, mut found) = (0, Vec::new());
        while !unpack(&doc2, &packed, &mut at, 1, &mut found).unwrap() {}
        assert_eq!(
            found.iter().map(|b| b.begin_line).collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(unpack(&doc2, "n:gone", &mut 0, 1, &mut Vec::new()), None);
        assert_eq!(unpack(&doc2, "", &mut 0, 1, &mut found), Some(true));
    }
}
