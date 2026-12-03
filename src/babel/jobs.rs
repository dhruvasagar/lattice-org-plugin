//! The events seam's half of a run (OB.6, design §2–§5.3): write the script,
//! spawn it, gather its output, and put the result back where the block is
//! NOW — or, when it is not there any more, in `*org-babel*`.
//!
//! The job table is this instance's memory. Every job this plugin starts is
//! started here, and every `job-output` / `job-finished` for it arrives here,
//! so nothing about a live job needs the store; the store holds only the
//! claim, which the grammar seam and the sign producer read.

use std::cell::RefCell;
use std::collections::HashMap;

use super::block::{self, BlockKey};
use super::results::{format, insertion_edit, Collection, Insertion};
use super::run::{claim_key, RunRequest, RUN_PREFIX};
use super::vars::{prelude, value_of_result, Binding, Value};
use crate::export::babel::Settled;
use crate::lattice::plugin_host::host_services;
use crate::lattice::plugin_host::types::{
    ApplyEditPayload, EchoLevel, EchoPayload, Edit, EditKind, Effect, GutterDecoration, GutterSign,
    Position, Range,
};

/// The output buffer a result goes to when its block cannot be found.
pub(crate) const OUTPUT_BUFFER: &str = "*org-babel*";

/// The sign on a running block's `#+begin_src`, before the host's `org.`
/// namespacing — and its namespaced name, which a placement must use.
pub(crate) const RUNNING_SIGN: &str = "babel-running";
pub(crate) const RUNNING_SIGN_NS: &str = "org.babel-running";

/// Where scripts are written, as the guest sees it.
const SCRIPT_DIR: &str = "/data/babel";

struct Job {
    request: RunRequest,
    /// The rest of its batch, started when this one finishes.
    rest: Vec<RunRequest>,
    /// The guest path of the script, removed at finish.
    script: String,
    output: Output,
}

/// A run's output as it arrives, capped at `max-output-lines`.
///
/// With a value sentinel (`:results value`), the cap applies on each side of
/// it. Whatever the body printed is noise, and the value after the sentinel
/// is the result, so a body that prints past the cap still has its value
/// kept. A sentinel is found at the END of a line: a body whose last output
/// had no newline (`print("a", end="")`) leaves it glued to that text.
pub(crate) struct Output {
    sentinel: Option<String>,
    max: usize,
    lines: Vec<String>,
    /// Where the sentinel line is in `lines`, once it has come.
    value_at: Option<usize>,
    dropped_before: usize,
    dropped_after: usize,
}

impl Output {
    pub(crate) fn new(sentinel: Option<String>, max: usize) -> Self {
        Self {
            sentinel,
            max,
            lines: Vec::new(),
            value_at: None,
            dropped_before: 0,
            dropped_after: 0,
        }
    }

    pub(crate) fn push(&mut self, line: String) {
        if self.value_at.is_none() && self.sentinel.as_deref().is_some_and(|s| line.ends_with(s)) {
            self.value_at = Some(self.lines.len());
            self.lines.push(line);
            return;
        }
        let (kept, dropped) = match self.value_at {
            Some(at) => (self.lines.len() - at - 1, &mut self.dropped_after),
            None => (self.lines.len(), &mut self.dropped_before),
        };
        if kept < self.max {
            self.lines.push(line);
        } else {
            *dropped += 1;
        }
    }

    /// The result: what followed the sentinel when it came, everything
    /// otherwise, since a body that failed before its value printed why. A
    /// final line counts what the cap dropped from it.
    pub(crate) fn into_result(mut self) -> Vec<String> {
        let (mut out, dropped) = match self.value_at {
            Some(at) => (self.lines.split_off(at + 1), self.dropped_after),
            None => (self.lines, self.dropped_before),
        };
        if dropped > 0 {
            out.push(format!("… {dropped} lines truncated"));
        }
        out
    }
}

thread_local! {
    static JOBS: RefCell<HashMap<u64, Job>> = RefCell::new(HashMap::new());
}

pub(crate) fn echo(level: EchoLevel, text: String) -> Effect {
    Effect::Echo(EchoPayload { level, text })
}

pub(crate) fn post(effects: Vec<Effect>) {
    // `err` only when the editor wired nowhere to post to — then there is
    // no one to tell either.
    let _ = host_services::post_effects(&effects);
}

/// `register-events`: no job survives a load, so neither does its script or
/// its claim. A crash, an unload or a reload (editing the languages table
/// reloads the plugin) would otherwise leave a block that reads as running
/// forever.
pub(crate) fn sweep() {
    if let Ok(entries) = std::fs::read_dir(SCRIPT_DIR) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    // Sessions are few; claims may be thousands, so they go in steps.
    for key in host_services::store_keys(super::session::SESSION_PREFIX) {
        let _ = host_services::store_delete(&key);
    }
    let keys = host_services::store_keys(RUN_PREFIX);
    let_go(|q| q.keys.extend(keys));
}

/// The plugin event that deletes queued claims, [`RELEASE_STEP`] at a time.
pub(crate) const EV_RELEASE: &str = "org/babel-release";

/// How many claims a step deletes. Each is a store write, which costs fuel
/// and time: a cancelled run of 20,000 blocks let go of in one call is more
/// than the call's fuel.
const RELEASE_STEP: usize = 200;

/// The claims waiting to be deleted: the runs whose claims they are, moved
/// here whole, and the store keys of claims no run holds (a load's sweep).
/// The keys of runs are made as they are deleted, so letting go of a run
/// costs nothing per block until its step.
#[derive(Default)]
struct Releasing {
    runs: Vec<RunRequest>,
    keys: Vec<String>,
}

thread_local! {
    static RELEASING: RefCell<Releasing> = RefCell::new(Releasing::default());
}

/// Queue claims for deletion, and start the steps if none are under way.
fn let_go(add: impl FnOnce(&mut Releasing)) {
    let start = RELEASING.with(|q| {
        let mut q = q.borrow_mut();
        let idle = q.runs.is_empty() && q.keys.is_empty();
        add(&mut q);
        idle && !(q.runs.is_empty() && q.keys.is_empty())
    });
    if start {
        host_services::emit_event(EV_RELEASE, &[]);
    }
}

/// Whether claims are waiting to be deleted. A plan neither checks for
/// running blocks nor claims until none are: a claim waiting here still
/// reads as running, and a queued delete could take a claim made after it.
pub(crate) fn releasing() -> bool {
    RELEASING.with(|q| {
        let q = q.borrow();
        !(q.runs.is_empty() && q.keys.is_empty())
    })
}

/// `on-event` for [`EV_RELEASE`]: delete the next claims, and the signs go
/// with the last.
pub(crate) fn on_release() {
    let more = RELEASING.with(|q| {
        let mut q = q.borrow_mut();
        for _ in 0..RELEASE_STEP {
            let key = match q.runs.pop() {
                Some(r) => claim_key(r.buffer, &r.key),
                None => match q.keys.pop() {
                    Some(k) => k,
                    None => break,
                },
            };
            let _ = host_services::store_delete(&key);
        }
        !(q.runs.is_empty() && q.keys.is_empty())
    });
    if more {
        host_services::emit_event(EV_RELEASE, &[]);
    } else {
        host_services::refresh_decorations();
        // A refresh only marks the signs stale; a post is what wakes the
        // editor to draw them, with no key pressed.
        post(Vec::new());
    }
}

/// `request` could not start, and so `rest`, which was to follow it, does
/// not either: their claims go, and the echo says why.
pub(crate) fn not_started(request: RunRequest, rest: Vec<RunRequest>, text: String) {
    release(vec![request]);
    release(rest);
    post(vec![echo(EchoLevel::Error, text)]);
}

/// Forget the claims of runs that will not start now, in steps (see
/// [`releasing`]), and their signs go with the last. An export's run took
/// no claim; its export hears that the block will not run.
pub(crate) fn release(mut runs: Vec<RunRequest>) {
    if runs.iter().any(|r| r.export.is_some()) {
        runs.retain(|r| match r.export {
            Some(run) => {
                crate::export::pipeline::on_block(run, Settled::Not);
                false
            }
            None => true,
        });
    }
    let_go(|q| q.runs.append(&mut runs));
}

/// `:org-export-cancel` or a newer export of the same file: stop the jobs
/// export `run` started and drop what was queued behind them. A session
/// block already sent finishes in its session, and its result is dropped
/// with the run.
pub(crate) fn cancel_export(run: u64) {
    let ids: Vec<u64> = JOBS.with(|j| {
        let mut jobs = j.borrow_mut();
        jobs.iter_mut()
            .filter(|(_, job)| job.request.export == Some(run))
            .map(|(id, job)| {
                job.rest.clear();
                *id
            })
            .collect()
    });
    for id in ids {
        host_services::cancel_job(id);
    }
}

/// The values of `request`'s `:var`s, or the block one still waits on —
/// which can only mean that block did not finish well, since every block a
/// chain waits on runs before the blocks waiting.
fn ready_vars(request: &RunRequest) -> Result<Vec<(String, Value)>, String> {
    request
        .vars
        .iter()
        .map(|(name, b)| match b {
            Binding::Ready(v) => Ok((name.clone(), v.clone())),
            Binding::After(block) => Err(block.clone()),
        })
        .collect()
}

/// Start the first of `runs`; the others wait for it to finish. A run that
/// cannot start stops the batch — what follows it was meant to follow it.
/// A run whose `:var` waits on a block that failed is skipped, and says so;
/// the rest go on, and any waiting on IT are skipped in turn (OB.12).
pub(crate) fn start_next(mut runs: Vec<RunRequest>) {
    let mut skipped = Vec::new();
    let (request, vars) = loop {
        if runs.is_empty() {
            if !skipped.is_empty() {
                host_services::refresh_decorations();
                post(skipped);
            }
            return;
        }
        let request = runs.remove(0);
        match ready_vars(&request) {
            Ok(vars) => break (request, vars),
            Err(needed) => {
                skipped.push(echo(
                    EchoLevel::Warn,
                    format!(
                        "org: the {} did not run — it needs `{needed}`'s result, and `{needed}` \
                         did not finish",
                        request.label
                    ),
                ));
                release(vec![request]);
            }
        }
    };
    if !skipped.is_empty() {
        host_services::refresh_decorations();
        post(skipped);
    }
    // OB.15: a `:session` block goes to its session, which reports it as
    // this function's jobs are reported, and starts the rest after it.
    if request.session.is_some() {
        return super::session::submit(request, runs, &vars);
    }
    let rest = runs;
    let Some(host_dir) = host_services::data_dir() else {
        let why = "org: babel needs this plugin's data directory, and it has none".to_string();
        return not_started(request, rest, why);
    };
    let uuid = match host_services::new_uuid() {
        Ok(u) => u,
        Err(e) => return not_started(request, rest, format!("org: cannot name the script: {e}")),
    };
    let file = format!("{uuid}.{}", request.ext);
    let script = format!("{SCRIPT_DIR}/{file}");
    // `:results value`: the body runs inside its wrapper, which prints the
    // value after a line no program prints by accident — this run's uuid.
    // `:var` (OB.11): assignments ahead of the body, inside any wrapper, so
    // `:results value` sees them. `plan` refused `:var` without a wrapper.
    let source = match request.wrapper {
        Some(w) => format!("{}{}", prelude(w, &vars), request.body),
        None => request.body.clone(),
    };
    let (mut body, sentinel) = match (request.results.collection, request.wrapper) {
        (Collection::Value, Some(w)) => {
            let sentinel = format!("org-babel-value-{uuid}");
            let (script, cut) = w.wrap(&source, &sentinel);
            (script, cut.then_some(sentinel))
        }
        _ => (source, None),
    };
    body.push('\n');
    if let Err(e) = std::fs::create_dir_all(SCRIPT_DIR).and_then(|_| std::fs::write(&script, body))
    {
        let why = format!("org: cannot write the {} script: {e}", request.label);
        return not_started(request, rest, why);
    }
    let host_file = format!("{}/babel/{file}", host_dir.trim_end_matches('/'));
    let args: Vec<String> = request
        .args
        .iter()
        .map(|a| a.replace("{file}", &host_file))
        .collect();
    let cwd = working_dir(request.dir.as_deref(), request.base.as_deref());
    match host_services::spawn_process(&request.command, &args, &cwd) {
        Ok(id) => JOBS.with(|j| {
            j.borrow_mut().insert(
                id,
                Job {
                    output: Output::new(sentinel, request.max_lines),
                    request,
                    rest,
                    script,
                },
            );
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&script);
            let why = format!("org: the {} did not start: {e}", request.label);
            not_started(request, rest, why);
        }
    }
}

/// Where a block runs: `:dir`, tilde-expanded, against the file's directory
/// when relative; without `:dir`, the file's directory; with neither, the
/// editor's (an empty `cwd`). A `:dir` that is not a directory is
/// `spawn-process`'s refusal, reported as the block not starting.
pub(crate) fn working_dir(dir: Option<&str>, base: Option<&str>) -> String {
    match (dir.map(crate::roam_scan::expand_tilde), base) {
        (Some(d), Some(b)) if !d.starts_with('/') => format!("{}/{d}", b.trim_end_matches('/')),
        (Some(d), _) => d,
        (None, Some(b)) => b.to_string(),
        (None, None) => String::new(),
    }
}

/// `:org-babel-cancel` reached us: kill this buffer's jobs and drop what
/// was queued behind them. Each killed job still reports `job-finished`
/// (`err("cancelled")`), which clears its claim and leaves its result alone.
pub(crate) fn on_cancel(payload: &[u8]) {
    let Ok(buffer) = String::from_utf8_lossy(payload).parse::<u32>() else {
        return;
    };
    // Counted before anything is let go of: what the cancel stops. It ends
    // the buffer's sessions too, idle ones included: cancelling is how a
    // session is reset.
    // From what is held here, not from the claims in the store: a run's
    // claims may be thousands, and listing them is more than a call's fuel.
    let sessions = host_services::store_keys(&super::session::buffer_prefix(buffer)).len();
    let (plans, claiming) = super::planner::cancel(buffer);
    let mut running = claiming + super::session::in_flight(buffer);
    let ids: Vec<u64> = JOBS.with(|j| {
        let mut jobs = j.borrow_mut();
        jobs.iter_mut()
            .filter(|(_, job)| job.request.buffer == buffer)
            .map(|(id, job)| {
                if job.request.export.is_none() {
                    running += 1 + job.rest.len();
                }
                release(std::mem::take(&mut job.rest));
                *id
            })
            .collect()
    });
    post(cancel_echo(running, sessions, plans));
    for id in ids {
        host_services::cancel_job(id);
    }
    super::session::end_all(buffer, super::session::Ending::Cancelled);
    host_services::refresh_decorations();
}

/// What a cancel says it stopped: `running` blocks, `sessions` sessions,
/// and `planned` runs not started yet.
fn cancel_echo(running: usize, sessions: usize, planned: usize) -> Vec<Effect> {
    let count = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let what = match (running, sessions) {
        (0, 0) if planned > 0 => "org: cancelling a run before it started".to_string(),
        (0, 0) => "org: no source block is running here".to_string(),
        (_, 0) => format!("org: cancelling {}", count(running, "block")),
        (0, _) => format!("org: ending {}", count(sessions, "session")),
        _ => format!(
            "org: cancelling {} and ending {}",
            count(running, "block"),
            count(sessions, "session")
        ),
    };
    vec![echo(EchoLevel::Info, what)]
}

/// `job-output`: keep the lines, up to the cap.
pub(crate) fn on_output(id: u64, lines: Vec<String>) {
    let Some(lines) = super::session::on_output(id, lines) else {
        return;
    };
    JOBS.with(|j| {
        if let Some(job) = j.borrow_mut().get_mut(&id) {
            for line in lines {
                job.output.push(line);
            }
        }
    });
}

/// `job-finished`: put the result back, or say where it went.
pub(crate) fn on_finished(id: u64, outcome: Result<(), String>) {
    let Some(outcome) = super::session::on_finished(id, outcome) else {
        return;
    };
    let Some(job) = JOBS.with(|j| j.borrow_mut().remove(&id)) else {
        return;
    };
    let _ = std::fs::remove_file(&job.script);
    complete(
        Finished {
            request: job.request,
            rest: job.rest,
            output: job.output,
        },
        outcome,
    );
}

/// A block's run, over: a script's process exited, or a session printed the
/// block's end (OB.15).
pub(crate) struct Finished {
    pub(crate) request: RunRequest,
    /// The rest of its batch.
    pub(crate) rest: Vec<RunRequest>,
    pub(crate) output: Output,
}

/// Put a finished run's result back, or say where it went, and start the
/// rest of its batch.
pub(crate) fn complete(job: Finished, outcome: Result<(), String>) {
    let export = job.request.export;
    if export.is_none() {
        let _ = host_services::store_delete(&claim_key(job.request.buffer, &job.request.key));
        host_services::refresh_decorations();
    }

    let label = job.request.label.clone();
    // Cancelled: the user asked for nothing to happen, so nothing is
    // written — the block keeps the result it had.
    if let (Some(run), Err(e)) = (export, &outcome) {
        if e == "cancelled" {
            release(job.rest);
            crate::export::pipeline::on_block(run, Settled::Cancelled);
            return;
        }
    }
    if outcome.as_ref().is_err_and(|e| e == "cancelled") {
        post(vec![echo(
            EchoLevel::Info,
            format!("org: the {label} was cancelled"),
        )]);
        return;
    }
    let mut rest = job.rest;
    let mut output = job.output.into_result();
    let mut effects = Vec::new();
    if let Err(e) = &outcome {
        // A program that never started has written nothing; its reason is
        // the result, so the block shows why (design §3).
        if output.is_empty() {
            output.push(e.clone());
        }
        effects.push(echo(
            EchoLevel::Warn,
            format!("org: the {label} failed: {e}"),
        ));
    }
    // OB.12: a block later in the chain waits on this one's result. It gets
    // what `#+RESULTS:` would now say, read the way a result in the file is.
    // A failed run fills nothing, and what waited on it is skipped.
    if let (Ok(()), Some(name)) = (&outcome, &job.request.name) {
        let r = &job.request;
        let placed = format(&r.results, &output, r.min_block, &r.lang);
        let lines: Vec<&str> = placed.iter().map(String::as_str).collect();
        let value = value_of_result(&lines);
        for waiting in &mut rest {
            for (_, b) in &mut waiting.vars {
                if *b == Binding::After(name.clone()) {
                    *b = Binding::Ready(value.clone());
                }
            }
        }
    }
    let insertion = job.request.results.insertion;
    if let Some(run) = export {
        // Into the export's copy, as the block's result would go into the
        // file; a `silent` or `none` result goes nowhere there either.
        let r = &job.request;
        crate::export::pipeline::on_block(
            run,
            Settled::Ran {
                key: r.key.clone(),
                body: format(&r.results, &output, r.min_block, &r.lang),
                insertion,
            },
        );
        post(effects);
        start_next(rest);
        return;
    }
    if matches!(insertion, Insertion::Silent | Insertion::None) {
        // `silent` shows the result in the echo area and `none` nowhere;
        // neither touches the file. A failure's echo, above, stands.
        if insertion == Insertion::Silent && outcome.is_ok() {
            effects.push(echo(
                EchoLevel::Info,
                if output.is_empty() {
                    format!("org: the {label} printed nothing")
                } else {
                    output.join("\n")
                },
            ));
        }
        post(effects);
        start_next(rest);
        return;
    }
    match place(&job.request, &output) {
        Ok(Some(edit)) => effects.insert(0, edit),
        Ok(None) => {}
        Err(why) => {
            let mut lines = vec![format!("── {label}: {why} ──")];
            lines.extend(output);
            // Never pointed at an empty buffer: if the lines did not go in,
            // the echo says the output is lost, and why.
            effects.push(match host_services::output_append(OUTPUT_BUFFER, &lines) {
                Ok(()) => echo(
                    EchoLevel::Warn,
                    format!("org: {why} — :org-babel-output shows the {label}'s output"),
                ),
                Err(e) => echo(
                    EchoLevel::Error,
                    format!("org: {why}, and the {label}'s output was lost: {e}"),
                ),
            });
        }
    }
    post(effects);
    // The next of its batch — after this one's result is posted, so the
    // results land in document order. A failure does not stop the batch,
    // as in emacs: each block's own result says how it went.
    start_next(rest);
}

/// The edit that writes `output` as the block's result, or why there is none.
fn place(request: &RunRequest, output: &[String]) -> Result<Option<Effect>, String> {
    let text = host_services::buffer_text(request.buffer)
        .ok_or_else(|| "its buffer closed while it ran".to_string())?;
    let lines = block::lines_within(&text, block::FIND_LINES, block::FIND_BYTES)
        .filter(|lines| block::markers_within(lines, block::FIND_MARKERS))
        .ok_or_else(|| {
            format!(
                "the file is too large to write the result into (over {} lines, {} MB or {} \
                 `#+` lines)",
                block::FIND_LINES,
                block::FIND_BYTES >> 20,
                block::FIND_MARKERS
            )
        })?;
    let block = BlockKey::decode(&request.key)
        .and_then(|k| block::find_by_keys(&lines, &[k]).pop().flatten())
        .ok_or_else(|| "the block changed while it ran".to_string())?;
    let body = format(&request.results, output, request.min_block, &request.lang);
    let Some(e) = insertion_edit(
        &lines,
        text.ends_with('\n'),
        &block,
        &body,
        request.results.insertion,
    ) else {
        return Ok(None);
    };
    Ok(Some(Effect::ApplyEdit(ApplyEditPayload {
        target: request.buffer,
        edit: Edit {
            range: Range {
                start: Position {
                    line: e.start.0,
                    byte: e.start.1,
                },
                end: Position {
                    line: e.end.0,
                    byte: e.end.1,
                },
            },
            kind: EditKind::Replace(e.text),
        },
        cursor: None,
    })))
}

/// The running signs for `buffer`: one per claimed block that is still there.
/// Free when nothing in this buffer runs — one store listing — which is the
/// case on almost every call, since the producer is asked about every buffer
/// on every edit.
pub(crate) fn running_signs(buffer: u64) -> Vec<GutterDecoration> {
    let Ok(buffer) = u32::try_from(buffer) else {
        return Vec::new();
    };
    let prefix = super::run::buffer_prefix(buffer);
    let keys = host_services::store_keys(&prefix);
    if keys.is_empty() {
        return Vec::new();
    }
    let Some(text) = host_services::buffer_text(buffer) else {
        return Vec::new();
    };
    // The decorations seam's budget is ten times the events seam's.
    let Some(lines) = block::lines_within(&text, 10 * block::FIND_LINES, 10 * block::FIND_BYTES)
        .filter(|lines| block::markers_within(lines, 10 * block::FIND_MARKERS))
    else {
        return Vec::new();
    };
    let keys: Vec<BlockKey> = keys
        .iter()
        .filter_map(|k| BlockKey::decode(k.strip_prefix(&prefix)?))
        .collect();
    block::find_by_keys(&lines, &keys)
        .into_iter()
        .flatten()
        .map(|b| {
            GutterDecoration::Sign(GutterSign {
                line: b.begin_line,
                name: RUNNING_SIGN_NS.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(sentinel: Option<&str>, max: usize, lines: &[&str]) -> Vec<String> {
        let mut o = Output::new(sentinel.map(str::to_string), max);
        for l in lines {
            o.push(l.to_string());
        }
        o.into_result()
    }

    #[test]
    fn the_value_is_what_follows_the_sentinel_even_glued_to_output() {
        assert_eq!(collect(Some("S"), 10, &["noise", "S", "42"]), ["42"]);
        assert_eq!(collect(Some("S"), 10, &["no newline S", "42"]), ["42"]);
        assert_eq!(
            collect(Some("S"), 10, &["Traceback", "boom"]),
            ["Traceback", "boom"],
            "no sentinel: the body failed, and all of it says why"
        );
    }

    #[test]
    fn printing_past_the_cap_keeps_the_value() {
        let mut lines = vec!["x"; 50];
        lines.extend(["S", "42"]);
        assert_eq!(collect(Some("S"), 5, &lines), ["42"]);
        assert_eq!(
            collect(None, 2, &["a", "b", "c"]),
            ["a", "b", "… 1 lines truncated"]
        );
        let mut long = vec!["S"];
        long.extend(["v"; 4]);
        assert_eq!(
            collect(Some("S"), 2, &long),
            ["v", "v", "… 2 lines truncated"],
            "a long value is capped too"
        );
    }

    #[test]
    fn a_block_runs_in_its_dir_or_its_files_dir() {
        let base = Some("/notes");
        assert_eq!(
            working_dir(None, base),
            "/notes",
            "the file's directory, as in emacs"
        );
        assert_eq!(working_dir(Some("sub"), base), "/notes/sub");
        assert_eq!(working_dir(Some("/abs"), base), "/abs");
        assert_eq!(working_dir(Some("sub"), None), "sub");
        assert_eq!(
            working_dir(None, None),
            "",
            "no file: the editor's directory"
        );
    }
}
