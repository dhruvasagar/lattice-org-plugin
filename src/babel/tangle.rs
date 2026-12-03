//! `:tangle` — write blocks out to the files they name (OB.10, design §7).
//!
//! Pure planning, then effects: every block with a `:tangle` other than `no`
//! goes to its target, the blocks for one target are joined in document
//! order, and each target is written WHOLE (`write-to-file`'s `whole`
//! anchor, saved), which makes it one undoable edit in a buffer the user has
//! open. Every target is checked with `can-write-file` before anything is
//! written: one refusal writes nothing.
//!
//! A `:shebang` target is made executable after its save lands. WASI has no
//! `chmod` and the file may not exist until the write does, so the target is
//! recorded in the store and the events seam calls `set-executable` when it
//! sees that path's `document-saved` — vim's `BufWritePost`, which is the
//! moment it is true.

use super::block::{Parsed, SrcBlock};
use super::header_args::HeaderArgs;
use super::Language;
use crate::lattice::plugin_host::host_services;
use crate::lattice::plugin_host::types::{
    EchoLevel, EchoPayload, Effect, FileAnchor, WriteToFilePayload,
};

/// Store prefix for targets waiting on their save to be made executable.
pub(crate) const CHMOD_PREFIX: &str = "babel/chmod/";

/// One file a tangle writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) path: String,
    pub(crate) text: String,
    pub(crate) blocks: usize,
    /// It has a `:shebang`, so it is made executable.
    pub(crate) executable: bool,
    /// What was written without something the blocks asked for.
    pub(crate) notes: Vec<String>,
}

/// A header argument as one string, quotes stripped: `:shebang "#!/bin/sh"`.
fn word(header: &HeaderArgs, key: &str) -> Option<String> {
    let w = header.get(key)?.join(" ");
    let w = w.trim();
    let w = w
        .strip_prefix('"')
        .and_then(|w| w.strip_suffix('"'))
        .unwrap_or(w);
    (!w.is_empty()).then(|| w.to_string())
}

/// The extension `:tangle yes` gives a language: its `org.babel.languages`
/// entry's `ext`, else babel's own name for it, else the language itself.
fn ext_for(lang: &str, languages: &[Language]) -> String {
    if let Some(ext) = languages
        .iter()
        .find(|l| l.name == lang)
        .and_then(|l| l.ext.clone())
    {
        return ext;
    }
    // `org-babel-tangle-lang-exts`, for the languages people tangle most.
    match lang {
        "python" => "py",
        "ruby" => "rb",
        "js" | "javascript" | "node" => "js",
        "shell" | "bash" | "sh" | "zsh" => "sh",
        "emacs-lisp" | "elisp" => "el",
        "rust" => "rs",
        "haskell" => "hs",
        "perl" => "pl",
        "clojure" => "clj",
        "lua" => "lua",
        "C" | "c" => "c",
        "C++" | "cpp" => "cpp",
        "go" => "go",
        other => other,
    }
    .to_string()
}

/// `path` with `.` and `..` folded away, lexically — the guest cannot
/// resolve links, and the host names a buffer's path the same way, so this
/// is what a saved buffer's `document-saved` path is compared against.
pub(crate) fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            p => parts.push(p),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Where `:tangle <value>` writes for a block in the file at `file`.
fn target_path(
    value: &str,
    block: &SrcBlock,
    file: Option<&str>,
    languages: &[Language],
) -> Result<String, String> {
    let dir = file.and_then(|f| f.rsplit_once('/')).map(|(d, _)| d);
    let named = if value.eq_ignore_ascii_case("yes") {
        let Some(file) = file else {
            return Err(
                "org: `:tangle yes` names the file after this one, and this buffer has no file"
                    .to_string(),
            );
        };
        let name = file.rsplit('/').next().unwrap_or(file);
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        format!("{stem}.{}", ext_for(&block.lang, languages))
    } else {
        crate::roam_scan::expand_tilde(value)
    };
    if named.starts_with('/') {
        return Ok(normalize(&named));
    }
    match dir {
        Some(d) => Ok(normalize(&format!("{d}/{named}"))),
        None => Err(format!(
            "org: `:tangle {value}` is relative to this file, and this buffer has no file"
        )),
    }
}

/// A target as its blocks are planned into it.
#[derive(Debug)]
struct Building {
    path: String,
    shebang: Option<String>,
    parts: Vec<(bool, String)>,
    notes: Vec<String>,
}

/// The files a tangle writes, planned a batch of blocks at a time: the
/// events seam plans a large file's blocks over several calls, as it does a
/// run's.
///
/// Babel's layout: a target's blocks in document order, a blank line between
/// two blocks unless the later one says `:padline no`, every block ending
/// in a newline, and the first `:shebang` among its blocks as line one.
#[derive(Debug, Default)]
pub(crate) struct Planning {
    targets: Vec<Building>,
    /// The bytes of code planned so far: noweb can make a block's tangled
    /// body far larger than the block, so a step is bounded by this too.
    bytes: usize,
}

impl Planning {
    /// Plan `blocks`, the next of `doc`'s in document order, or say why the
    /// tangle cannot be planned.
    pub(crate) fn step(
        &mut self,
        doc: &Parsed,
        blocks: &[SrcBlock],
        file: Option<&str>,
        languages: &[Language],
    ) -> Result<(), String> {
        for block in blocks {
            let header = doc.header(block);
            let Some(value) = word(&header, "tangle") else {
                continue;
            };
            if value.eq_ignore_ascii_case("no") {
                continue;
            }
            let path = target_path(&value, block, file, languages)?;
            let padline = !word(&header, "padline").is_some_and(|p| p.eq_ignore_ascii_case("no"));
            let shebang = word(&header, "shebang");
            let i = match self.targets.iter().position(|t| t.path == path) {
                Some(i) => i,
                None => {
                    self.targets.push(Building {
                        path,
                        shebang: None,
                        parts: Vec::new(),
                        notes: Vec::new(),
                    });
                    self.targets.len() - 1
                }
            };
            let t = &mut self.targets[i];
            if t.shebang.is_none() {
                t.shebang = shebang;
            }
            let mut body = super::noweb::expand(doc, block, super::noweb::Context::Tangle)?;
            // `:var` goes into the file as the run would set it, as babel's
            // `org-babel-expand-body` writes it: readable assignments first.
            let vars = super::vars::resolve_ready(doc, &header)?;
            if !vars.is_empty() {
                let wrapper = languages
                    .iter()
                    .find(|l| l.name == block.lang)
                    .and_then(|l| l.value.as_deref())
                    .and_then(super::wrappers::Wrapper::named);
                match wrapper {
                    Some(w) => body = format!("{}{body}", super::vars::prelude(w, &vars)),
                    None => t.notes.push(format!(
                        "org: {}'s `:var` is not in it — {} names no `value` in \
                         org.babel.languages",
                        t.path, block.lang
                    )),
                }
            }
            self.bytes += body.len();
            t.parts.push((padline, body));
        }
        Ok(())
    }

    /// The bytes of code planned so far.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// The targets, in the order they first appear.
    pub(crate) fn finish(self) -> Vec<Target> {
        self.targets
            .into_iter()
            .map(|t| {
                let mut text = String::new();
                if let Some(s) = &t.shebang {
                    text.push_str(s);
                    text.push('\n');
                }
                for (i, (padline, body)) in t.parts.iter().enumerate() {
                    if i > 0 && *padline {
                        text.push('\n');
                    }
                    text.push_str(body);
                    if !body.ends_with('\n') {
                        text.push('\n');
                    }
                }
                Target {
                    path: t.path,
                    text,
                    blocks: t.parts.len(),
                    executable: t.shebang.is_some(),
                    notes: t.notes,
                }
            })
            .collect()
    }
}

/// The files the blocks in `doc` tangle to, in the order they first
/// appear, or why the tangle cannot be planned: [`Planning`] in one step.
#[cfg(test)]
pub(crate) fn plan(
    doc: &Parsed,
    file: Option<&str>,
    languages: &[Language],
) -> Result<Vec<Target>, String> {
    let mut planning = Planning::default();
    planning.step(doc, &doc.blocks, file, languages)?;
    Ok(planning.finish())
}

/// The one echo of a tangle that writes nothing, saying why.
pub(crate) fn refused(text: String) -> Vec<Effect> {
    vec![Effect::Echo(EchoPayload {
        level: EchoLevel::Warn,
        text,
    })]
}

/// What can refuse a planned tangle (of the file at `file`) without asking
/// the host: no target at all, or a target that is the file itself.
pub(crate) fn precheck(targets: &[Target], file: Option<&str>) -> Result<(), Vec<Effect>> {
    let warn = |text| Err(refused(text));
    if targets.is_empty() {
        return Err(vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: "org: no source block here has a `:tangle`".to_string(),
        })]);
    }
    // A target that IS this file would replace the document being tangled
    // with one block's code (`#+begin_src org :tangle yes` names exactly
    // that) and save it. Refused whole, like any other refusal.
    if let Some(own) = file.map(normalize) {
        if let Some(t) = targets.iter().find(|t| t.path == own) {
            return warn(format!(
                "org: nothing tangled — a block tangles to {}, the file it is in, which would \
                 replace it",
                t.path
            ));
        }
    }
    Ok(())
}

/// Whether `target` may be written, asked of the host. Every target is asked
/// before any is written: one refusal and no file is touched, so a tangle
/// never leaves half its outputs from this run and half from the last.
pub(crate) fn check_grant(target: &Target) -> Result<(), Vec<Effect>> {
    host_services::can_write_file(&target.path).map_err(|reason| {
        refused(format!(
            "org: nothing tangled — {}: {reason}. A directory outside org.directory goes in \
             org.babel.tangle-directories",
            target.path
        ))
    })
}

/// `:org-babel-tangle` / `C-c C-v t`, once its `targets` have passed
/// [`precheck`] and [`check_grant`]: the effects that write every target,
/// and the echo.
pub(crate) fn write(targets: Vec<Target>) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut notes = Vec::new();
    let (count, blocks) = (
        targets.len(),
        targets.iter().map(|t| t.blocks).sum::<usize>(),
    );
    for t in targets {
        notes.extend(t.notes);
        if t.executable {
            if let Err(e) = host_services::store_put(&chmod_key(&t.path), t.path.as_bytes()) {
                notes.push(format!("org: {} will not be made executable: {e}", t.path));
            }
        }
        effects.push(Effect::WriteToFile(WriteToFilePayload {
            path: t.path,
            anchor: FileAnchor::Whole,
            text: t.text,
            cut: None,
            // Babel's `:mkdirp` is off by default, and a missing directory is
            // more often a typo than a wish.
            create_parents: false,
            // On disk is the point of a tangle: the file is read by whatever
            // runs it, not by the editor.
            save: true,
        }));
    }
    let plural = |n: usize, one: &str| {
        if n == 1 {
            one.to_string()
        } else {
            format!("{one}s")
        }
    };
    effects.push(Effect::Echo(EchoPayload {
        level: EchoLevel::Info,
        text: format!(
            "org: tangled {blocks} {} to {} {}",
            plural(blocks, "block"),
            count,
            plural(count, "file")
        ),
    }));
    effects.extend(notes.into_iter().map(|text| {
        Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text,
        })
    }));
    effects
}

fn chmod_key(path: &str) -> String {
    format!("{CHMOD_PREFIX}{path}")
}

/// `document-saved`: a tangle target waiting on its save is made executable
/// now that the file is there. Anything else saved is not ours.
pub(crate) fn on_saved(path: &str) {
    let key = chmod_key(&normalize(path));
    if host_services::store_get(&key).is_none() {
        return;
    }
    let _ = host_services::store_delete(&key);
    if let Err(e) = host_services::set_executable(path) {
        // `post-effects`, not a log: the guest must not import `logging`
        // (it would not instantiate on the grammar seam's linker), and the
        // user asked for an executable they did not get.
        let _ = host_services::post_effects(&[Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: tangled {path} but could not make it executable: {e}"),
        })]);
    }
}

/// Forget targets a previous load was waiting on.
pub(crate) fn sweep() {
    for key in host_services::store_keys(CHMOD_PREFIX) {
        let _ = host_services::store_delete(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(t: &str) -> Vec<&str> {
        t.lines().collect()
    }

    #[test]
    fn yes_is_the_files_stem_and_the_languages_ext() {
        let t = "#+begin_src python :tangle yes\nprint(1)\n#+end_src\n";
        let p = plan(&Parsed::new(&lines(t)), Some("/notes/setup.org"), &[]).unwrap();
        assert_eq!(p[0].path, "/notes/setup.py");
        assert!(
            plan(&Parsed::new(&lines(t)), None, &[]).is_err(),
            "no file, no stem"
        );
    }

    #[test]
    fn a_targets_blocks_join_in_order_with_padlines() {
        let t = "#+begin_src sh :tangle out.sh :shebang \"#!/bin/sh\"\none\n#+end_src\n\
                 #+begin_src sh :tangle other.sh\nx\n#+end_src\n\
                 #+begin_src sh :tangle out.sh\ntwo\n#+end_src\n\
                 #+begin_src sh :tangle out.sh :padline no\nthree\n#+end_src\n\
                 #+begin_src sh\nnot tangled\n#+end_src\n";
        let p = plan(&Parsed::new(&lines(t)), Some("/n/a.org"), &[]).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].path, "/n/out.sh");
        assert_eq!(p[0].text, "#!/bin/sh\none\n\ntwo\nthree\n");
        assert_eq!(p[0].blocks, 3);
        assert!(p[0].executable);
        assert_eq!(p[1].path, "/n/other.sh");
        assert!(!p[1].executable);
    }

    /// The tangle the events seam plans a batch of blocks at a time is the
    /// tangle planned in one: every batch size, over targets that interleave,
    /// a shebang that comes late, padlines and a noweb reference.
    #[test]
    fn the_plan_in_steps_is_the_plan_in_one() {
        let t = "#+begin_src sh :tangle out.sh\none\n#+end_src\n\
                 #+NAME: part\n#+begin_src sh\nshared\n#+end_src\n\
                 #+begin_src sh :tangle other.sh :noweb yes\n<<part>>\n#+end_src\n\
                 #+begin_src sh :tangle out.sh :shebang \"#!/bin/sh\"\ntwo\n#+end_src\n\
                 #+begin_src sh :tangle out.sh :padline no\nthree\n#+end_src\n\
                 #+begin_src sh :tangle other.sh\ny\n#+end_src\n";
        let l = lines(t);
        let doc = Parsed::new(&l);
        let whole = plan(&doc, Some("/n/a.org"), &[]).unwrap();
        assert_eq!(whole.len(), 2);
        for size in 1..=doc.blocks.len() {
            let mut planning = Planning::default();
            for batch in doc.blocks.chunks(size) {
                planning.step(&doc, batch, Some("/n/a.org"), &[]).unwrap();
            }
            assert_eq!(planning.finish(), whole, "batches of {size}");
        }
    }

    #[test]
    fn paths_fold_dots_lexically() {
        assert_eq!(normalize("/a/./b/../c"), "/a/c");
        assert_eq!(normalize("/../a"), "/a");
        assert_eq!(normalize("a/../../b"), "../b");
        let t = "#+begin_src sh :tangle ../bin/x.sh\nx\n#+end_src\n";
        assert_eq!(
            plan(&Parsed::new(&lines(t)), Some("/n/org/a.org"), &[]).unwrap()[0].path,
            "/n/bin/x.sh"
        );
    }

    #[test]
    fn a_file_wide_property_tangles_every_block() {
        let t = "#+PROPERTY: header-args :tangle all.sh\n\
                 #+begin_src sh\na\n#+end_src\n#+begin_src sh :tangle no\nb\n#+end_src\n";
        let p = plan(&Parsed::new(&lines(t)), Some("/n/a.org"), &[]).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text, "a\n");
    }
}
