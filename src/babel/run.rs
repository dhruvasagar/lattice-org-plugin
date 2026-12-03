//! Planning and starting a run (design §5.5).
//!
//! A babel key sends a [`PlanRequest`] and returns: planning reads the
//! whole buffer and asks about every block, which is work that grows with
//! the file, and a grammar call runs while the editor waits. The events seam
//! reads the buffer with `buffer-text`, plans over one [`Parsed`] read of
//! it, and posts the confirm, or claims the blocks in the store (so a second
//! run is refused and the running sign can find them) and hands the jobs
//! side the run request, where the script is written and the process
//! spawned.

use serde::{Deserialize, Serialize};

use super::block::{BlockKey, Parsed, SrcBlock};
use super::results::{Collection, ResultsSpec};
use super::vars::Binding;
use super::wrappers::Wrapper;
use super::Language;
use crate::lattice::plugin_host::buffer::Document;
use crate::lattice::plugin_host::host_services;
use crate::lattice::plugin_host::types::{
    ArgValue, Args, ConfirmPayload, EchoLevel, Effect, Position, Range,
};

/// The plugin event carrying a batch of [`RunRequest`]s to the jobs side of
/// the events seam. Both ends are org; the host moves the bytes unread.
pub(crate) const EV_RUN: &str = "org/babel-run";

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
    /// `C-c C-c`: the block on this line.
    Block { line: u32 },
    /// `:org-babel-execute-buffer`.
    Buffer,
    /// `:org-babel-execute-subtree`: the blocks under the headline above
    /// this line.
    Subtree { line: u32 },
    /// The confirm's `y`: the blocks it named, by [`pack`]ed keys.
    Confirmed { packed: String },
    /// `:org-babel-remove-result`: the result of the block on this line.
    RemoveResult { line: u32 },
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

/// `on-event` for [`EV_PLAN`]: read the buffer, plan, and post the answer.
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
    let effects: Vec<Effect> = plan_request(&request, &text)
        .into_iter()
        .filter(|e| !matches!(e, Effect::None))
        .collect();
    if !effects.is_empty() {
        super::jobs::post(effects);
    }
}

/// What `request` comes to over `text`: the confirm, the echo saying why
/// nothing runs, or (having started the run) its notes.
fn plan_request(request: &PlanRequest, text: &str) -> Vec<Effect> {
    let lines: Vec<&str> = text.lines().collect();
    let (buffer, base) = (request.buffer, request.base.as_deref());
    match &request.what {
        Planned::RemoveResult { line } => {
            super::remove_result(buffer, &lines, text.ends_with('\n'), *line)
        }
        Planned::Block { line } => match super::block::src_block_at(&lines, *line) {
            Some(block) => confirm_or_start(buffer, &Parsed::new(&lines), &[block], base),
            None => super::echo(
                EchoLevel::Info,
                "org: the source block moved before it could run",
            ),
        },
        Planned::Buffer => {
            let doc = Parsed::new(&lines);
            confirm_or_start(buffer, &doc, &doc.blocks, base)
        }
        Planned::Subtree { line } => {
            let Some((first, end)) = super::block::subtree_at(&lines, *line) else {
                return super::echo(EchoLevel::Info, "org: not under a headline");
            };
            let doc = Parsed::new(&lines);
            let blocks: Vec<SrcBlock> = doc
                .blocks
                .iter()
                .filter(|b| b.begin_line > first && b.end_line < end)
                .cloned()
                .collect();
            confirm_or_start(buffer, &doc, &blocks, base)
        }
        Planned::Confirmed { packed } => {
            let doc = Parsed::new(&lines);
            // Found again by key: the user may have typed while the prompt
            // was open, and what runs must be what the prompt named.
            let Some(blocks) = unpack(&doc, packed).filter(|b| !b.is_empty()) else {
                return super::echo(
                    EchoLevel::Warn,
                    "org: the blocks changed while the prompt was open — nothing ran",
                );
            };
            match check(buffer, &doc, &blocks) {
                Ok(checked) => start(buffer, &doc, &checked, base),
                Err(e) => e,
            }
        }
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

/// The whole buffer, in one crossing.
pub(crate) fn whole_text(doc: &Document) -> String {
    let count = doc.line_count();
    if count == 0 {
        return String::new();
    }
    let last = count - 1;
    let end = doc.line(last).map_or(0, |l| l.len() as u32);
    doc.get_text_range(Range {
        start: Position { line: 0, byte: 0 },
        end: Position {
            line: last,
            byte: end,
        },
    })
    .unwrap_or_default()
}

/// How a block is named to the user.
pub(crate) fn label(block: &SrcBlock) -> String {
    match &block.name {
        Some(n) => format!("{} block \"{n}\"", block.lang),
        None => format!("{} block", block.lang),
    }
}

/// The `#+begin_src` lines of the blocks in `doc` with a run in flight.
/// Claims are matched by finding their block again, not by comparing keys:
/// an unnamed block's key records the line it was on, and the user may have
/// typed above it since. One store listing for the whole plan.
fn running(buffer: u32, doc: &Parsed) -> Vec<u32> {
    let prefix = buffer_prefix(buffer);
    host_services::store_keys(&prefix)
        .iter()
        .filter_map(|k| {
            let key = BlockKey::decode(k.strip_prefix(&prefix)?)?;
            doc.find(&key).map(|b| b.begin_line)
        })
        .collect()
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

/// The blocks to run, checked: each in a configured language, none already
/// running. `Err` is the echo saying why not.
pub(crate) fn check<'a>(
    buffer: u32,
    doc: &Parsed,
    blocks: &'a [SrcBlock],
) -> Result<Vec<(&'a SrcBlock, Language)>, Vec<Effect>> {
    if blocks.is_empty() {
        return Err(super::echo(EchoLevel::Info, "org: no source blocks here"));
    }
    let languages = super::languages().map_err(|e| super::echo(EchoLevel::Error, e))?;
    let running = running(buffer, doc);
    let mut out = Vec::with_capacity(blocks.len());
    let mut scheduled = Vec::new();
    for block in blocks {
        // Emacs refuses a buffer run that meets a language it cannot run,
        // rather than skipping it; so does this.
        let Some(lang) = languages.iter().find(|l| l.name == block.lang) else {
            return Err(super::unconfigured(&block.lang));
        };
        if let Err(e) = plan(doc, block, lang, &scheduled) {
            return Err(super::echo(EchoLevel::Error, e));
        }
        scheduled.extend(block.name.clone());
        if running.contains(&block.begin_line) {
            return Err(super::echo(
                EchoLevel::Info,
                format!(
                    "org: the {} is already running — :org-babel-cancel stops it",
                    label(block)
                ),
            ));
        }
        out.push((block, lang.clone()));
    }
    Ok(out)
}

/// The confirm prompt for `blocks`: `Run sh block "disk"? (y/n)` for one,
/// `Run 4 blocks (sh ×3, python)? (y/n)` for several — a count per language,
/// in the order they first appear.
pub(crate) fn prompt(blocks: &[(&SrcBlock, Language)]) -> String {
    format!("Run {}? (y/n)", tally(blocks))
}

/// What `blocks` are, for a question about running them: `sh block "disk"`
/// for one, `4 blocks (sh ×3, python)` for several.
pub(crate) fn tally(blocks: &[(&SrcBlock, Language)]) -> String {
    if let [(block, _)] = blocks {
        return label(block);
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for (b, _) in blocks {
        match counts.iter_mut().find(|(l, _)| *l == b.lang) {
            Some(c) => c.1 += 1,
            None => counts.push((&b.lang, 1)),
        }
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
    format!("{} blocks ({})", blocks.len(), langs.join(", "))
}

/// The keys of `blocks`, packed into the confirm's ONE argument: a confirm's
/// arguments are cut to the yes-action's declared arity, and a block name
/// cannot hold a newline, so one string with one key per line is lossless.
pub(crate) fn pack(doc: &Parsed, blocks: &[(&SrcBlock, Language)]) -> String {
    blocks
        .iter()
        .map(|(b, _)| doc.key(b).encode())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The blocks `packed` names, found again in `doc` as it is now — the user
/// may have edited while the prompt was open — or `None` if any is gone.
pub(crate) fn unpack(doc: &Parsed, packed: &str) -> Option<Vec<SrcBlock>> {
    packed
        .lines()
        .map(|k| doc.find(&BlockKey::decode(k)?).cloned())
        .collect()
}

/// `blocks` with what they need run first: a block a `:var` names
/// that has no `#+RESULTS:`, or that is in this run anyway, runs before the
/// block naming it, and each block runs once. A cycle over names refuses the
/// whole run before anything starts.
pub(crate) fn expand(doc: &Parsed, blocks: &[SrcBlock]) -> Result<Vec<SrcBlock>, String> {
    fn visit(
        doc: &Parsed,
        asked: &[SrcBlock],
        block: &SrcBlock,
        order: &mut Vec<SrcBlock>,
        path: &mut Vec<SrcBlock>,
    ) -> Result<(), String> {
        let same = |b: &SrcBlock| b.begin_line == block.begin_line;
        if order.iter().any(same) {
            return Ok(());
        }
        if let Some(at) = path.iter().position(same) {
            let names: Vec<String> = path[at..]
                .iter()
                .chain(std::iter::once(block))
                .map(|b| b.name.clone().unwrap_or_else(|| label(b)))
                .collect();
            return Err(format!(
                "org: these blocks need each other's results ({}); nothing ran",
                names.join(" → ")
            ));
        }
        path.push(block.clone());
        for name in super::vars::references(&doc.header(block)) {
            let Some(dep) = doc.named(&name) else {
                continue;
            };
            let in_run = asked.iter().any(|b| b.begin_line == dep.begin_line);
            if dep.results.is_none() || in_run {
                visit(doc, asked, dep, order, path)?;
            }
        }
        path.pop();
        order.push(block.clone());
        Ok(())
    }
    let mut order = Vec::new();
    for b in blocks {
        visit(doc, blocks, b, &mut order, &mut Vec::new())?;
    }
    Ok(order)
}

/// Ask before running `blocks` — or, with `org.babel.confirm` off, run them.
/// What they need is run first, and asked about in the same question.
pub(crate) fn confirm_or_start(
    buffer: u32,
    doc: &Parsed,
    blocks: &[SrcBlock],
    base: Option<&str>,
) -> Vec<Effect> {
    let blocks = match expand(doc, blocks) {
        Ok(b) => b,
        Err(e) => return super::echo(EchoLevel::Error, e),
    };
    let checked = match check(buffer, doc, &blocks) {
        Ok(c) => c,
        Err(echo) => return echo,
    };
    if !crate::option_or("babel.confirm", "true").eq_ignore_ascii_case("true") {
        return start(buffer, doc, &checked, base);
    }
    vec![Effect::Confirm(ConfirmPayload {
        prompt: prompt(&checked),
        yes_action: super::RUN_CONFIRMED_NAME.to_string(),
        no_action: None,
        args: Args::List(vec![ArgValue::String(pack(doc, &checked))]),
    })]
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

/// Claim each block and ask the events seam to run them, in order, one
/// after another.
pub(crate) fn start(
    buffer: u32,
    doc: &Parsed,
    blocks: &[(&SrcBlock, Language)],
    base: Option<&str>,
) -> Vec<Effect> {
    let mut batch = Vec::with_capacity(blocks.len());
    let mut notes = Vec::new();
    let mut scheduled = Vec::new();
    for (block, lang) in blocks {
        match request(buffer, doc, block, lang, base, &mut scheduled, &mut notes) {
            Ok(r) => batch.push(r),
            Err(e) => return super::echo(EchoLevel::Error, e),
        }
    }
    let bytes = match rmp_serde::to_vec(&batch) {
        Ok(b) => b,
        Err(e) => return super::echo(EchoLevel::Error, format!("org: cannot start: {e}")),
    };
    for request in &batch {
        if let Err(e) = host_services::store_put(&claim_key(buffer, &request.key), &[]) {
            for r in &batch {
                let _ = host_services::store_delete(&claim_key(buffer, &r.key));
            }
            return super::echo(
                EchoLevel::Error,
                format!("org: cannot start the {}: {e}", request.label),
            );
        }
    }
    host_services::emit_event(EV_RUN, &bytes);
    // The claims are what the sign producer reads, so the signs are up
    // before the first process is.
    host_services::refresh_decorations();
    if notes.is_empty() {
        vec![Effect::None]
    } else {
        notes
    }
}

/// `:org-babel-cancel`: the events seam owns the jobs, so ask it.
/// It ends the buffer's sessions too, idle ones included: cancelling
/// is how a session is reset.
pub(crate) fn cancel(buffer: u32) -> Vec<Effect> {
    let running = host_services::store_keys(&buffer_prefix(buffer)).len();
    let sessions = host_services::store_keys(&super::session::buffer_prefix(buffer)).len();
    if running == 0 && sessions == 0 {
        return super::echo(EchoLevel::Info, "org: no source block is running here");
    }
    host_services::emit_event(EV_CANCEL, buffer.to_string().as_bytes());
    let count = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let what = match (running, sessions) {
        (_, 0) => format!("cancelling {}", count(running, "block")),
        (0, _) => format!("ending {}", count(sessions, "session")),
        _ => format!(
            "cancelling {} and ending {}",
            count(running, "block"),
            count(sessions, "session")
        ),
    };
    super::echo(EchoLevel::Info, format!("org: {what}"))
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
        let one = [(&blocks[0], lang("sh"))];
        assert_eq!(prompt(&one), "Run sh block \"disk\"? (y/n)");
        let all: Vec<_> = blocks.iter().map(|b| (b, lang(&b.lang))).collect();
        assert_eq!(prompt(&all), "Run 4 blocks (sh ×3, python)? (y/n)");
    }

    #[test]
    fn packed_keys_find_their_blocks_after_an_edit_above() {
        let text = "#+begin_src sh\nx\n#+end_src\n#+begin_src sh\nx\n#+end_src\n";
        let l: Vec<&str> = text.lines().collect();
        let doc = Parsed::new(&l);
        let checked: Vec<_> = doc.blocks.iter().map(|b| (b, lang("sh"))).collect();
        let packed = pack(&doc, &checked);
        let moved = format!("new\n{text}");
        let l2: Vec<&str> = moved.lines().collect();
        let doc2 = Parsed::new(&l2);
        let found = unpack(&doc2, &packed).unwrap();
        assert_eq!(
            found.iter().map(|b| b.begin_line).collect::<Vec<_>>(),
            [1, 4]
        );
        assert!(unpack(&doc2, "n:gone").is_none());
    }
}
