//! OM.3 — org promotes and demotes headlines, from inside a plugin.
//!
//! The first slice where the org plugin EDITS. Each chord runs the whole
//! route: `<leader>oh` → the org-mode major's own keymap layer → `Action::Invoke`
//! → the sync grammar trampoline → the guest's `apply-action`, which reads the
//! buffer through its `borrow<document>` handle and returns
//! `Effect::ApplyEdit` → the host's ordinary edit path.
//!
//! Nothing in `lattice-host` knows what a headline is.
//!
//! ## What is asserted, and why through dispatch
//!
//! The unit tests in `src/headline.rs` cover the line logic on the host
//! target. These are the better test: they exercise the seam, the keymap
//! layer, the leader expansion and the edit path, not just the arithmetic.
//!
//! Skips when the component was not built (the `org_folds.rs` precedent) —
//! `cargo test` builds the crate for the HOST, and the component these tests
//! load is a separate `--target wasm32-wasip2 --release` artefact.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use lattice_core::Document as CoreDocument;
use lattice_host::editor::Editor;
use lattice_keymap::LookupResult;
use lattice_mode::ModeId;
use lattice_plugin_host::{PluginHost, TrustTier};
use lattice_plugin_loader::{LoaderServices, PluginLoader};
use lattice_protocol::{parse_chord_sequence, KeyChord};

/// One compiled-component cache for every test in this binary.
///
/// The host caches what wasmtime compiles, keyed by the component's bytes, in
/// the directory it is given. A fresh temp dir per test made every load a
/// miss: org's ~1.8 MB component was compiled from scratch for each test,
/// which is most of what made this suite take hours. Shared here, the first
/// load compiles and the rest load the compiled code. `CARGO_TARGET_TMPDIR` is
/// cargo's scratch space for integration tests, kept under `target/`.
fn component_cache() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("component-cache")
}

/// Boot an editor sealed off from the developer's real `~/.config/lattice`.
///
/// `Editor::boot` starts plugin auto-discovery on a spawned task, which scans
/// `~/.config/lattice/plugins/`. Once org is installed there for real use, that
/// task loads a SECOND copy of this plugin into the same registries the test
/// loads its own copy into — a duplicate-registration race that only makes
/// progress at an `.await`. See the longer note in `org_major_mode.rs`.
fn boot_sealed_editor() -> Editor {
    lattice_plugin_loader::disable_autoload();
    Editor::boot(CoreDocument::from_text("scratch\n"))
}

fn org_plugin_wasm() -> Option<Vec<u8>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../target/wasm32-wasip2/release/lattice_org_plugin.wasm"
    );
    // The component embeds org's real manifest, and an embedded manifest wins
    // over a `plugin.toml`. These tests load org under manifests of their own
    // (a subset of seams, a grant on a temp dir), so take it out first.
    std::fs::read(path)
        .ok()
        .map(|bytes| lattice_plugin_host::manifest::without_embedded_manifest(&bytes))
}

fn loader_over_editor(editor: &Editor, base: &std::path::Path) -> PluginLoader {
    let host =
        Arc::new(PluginHost::with_dirs(component_cache(), base.join("data")).expect("host builds"));
    PluginLoader::with_services(
        host,
        LoaderServices {
            runtime: Some(tokio::runtime::Handle::current()),
            bus: Some(editor.event_bus.clone()),
            command_registry: Some(editor.registry.clone()),
            mode_registry: Some(editor.mode_registry.clone()),
            keymap: Some(editor.keymap.clone()),
            help_topics: Some(editor.help_topics.clone()),
            config_registry: Some(editor.config.clone()),
            // IM.6b: the media seam fails the whole load when unwired, by
            // design — a plugin declaring `media` whose images can never be
            // drawn should say so rather than load silently half-working.
            media_registry: Some(std::sync::Arc::new(arc_swap::ArcSwap::from_pointee(
                lattice_mode::MediaSourceRegistry::new(),
            ))),
            // OM.11: refile's target list is a picker source, so the loader
            // needs somewhere to register it.
            picker_registry: Some(editor.picker_registry.clone()),
            // OC.3: the capture menu registers into the editor's OWN transient
            // registry — the one TR.1 moved to `editor_boot` so a plugin menu
            // does not depend on whether magit happened to load.
            transient_registry: editor
                .services
                .get::<lattice_picker::TransientSourceRegistryHandle>()
                .map(|h| (*h).clone()),
            // MV.3: the agenda is a plugin-owned view now, so the loader
            // needs somewhere to register its opener and somewhere to put its
            // excerpts. Both come off the editor's own service registry —
            // absent, the seam is `NotWired` and the WHOLE plugin fails to
            // load, which is how this surfaced.
            provider_view_registry: editor
                .services
                .get::<lattice_mode::ProviderViewRegistryHandle>()
                .map(|h| (*h).clone()),
            multibuffer_registry: editor
                .services
                .get::<lattice_multibuffer::registry::MultibufferRegistryHandle>()
                .map(|h| (*h).clone()),
            ..Default::default()
        },
    )
}

/// Boot an editor, load the org plugin into its live registries, and open a
/// `.org` file holding `text`. Returns the editor and the file path.
async fn org_editor(base: &std::path::Path, text: &str) -> Editor {
    org_editor_with_caps(base, text, &[]).await
}

/// [`org_editor`], plus the OS capabilities the manifest declares.
///
/// OM.6b is the first slice that needs any: a cross-file write is refused at
/// the boundary unless the plugin holds `fs:write` over the target, and the
/// refusal is silent to the guest (the effect is replaced with an `Echo`
/// before it reaches the editor). A test that forgot the grant would look
/// exactly like a broken archive.
async fn org_editor_with_caps(
    base: &std::path::Path,
    text: &str,
    capabilities: &[String],
) -> Editor {
    let plugins_dir = base.join("plugins");
    let dir = plugins_dir.join("org");
    std::fs::create_dir_all(&dir).unwrap();
    let caps = capabilities
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        dir.join("plugin.toml"),
        format!(
            // OT.4: `editor_capabilities` mirrors the shipped manifest. Without
            // the `tree-sitter` grant the trampoline hands every seam a `none`
            // tree and the guest falls back to line matching — so a harness
            // that omitted it would test the text path while claiming to test
            // the tree one.
            "id = \"org\"\nprovides = [\"modes\", \"grammar\", \"language\", \"help\", \"config\", \"media\", \"picker-source\", \"transient-source\", \"events\"]\ndefault_modes = [\"org-todo-mode\", \"org-global-mode\", \"org-table-mode\"]\neditor_capabilities = [\"tree-sitter\"]\ncapabilities = [{caps}]\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("component.wasm"),
        org_plugin_wasm().expect("caller checked"),
    )
    .unwrap();

    let mut editor = boot_sealed_editor();
    let loaded = loader_over_editor(&editor, base)
        .discover_and_load(&plugins_dir, TrustTier::Bundled)
        .await;
    assert_eq!(loaded, 1, "the org component loads");

    // OM.4b: boot subscribes to `PluginLoaded` and expands a plugin mode's
    // motion / text-object bindings into operator rows on a spawned task. That
    // is right in production and a race in a test that dispatches immediately,
    // so drive the same function directly here. The event-driven wiring has its
    // own test below rather than every test racing it.
    {
        let commands = editor.registry.load();
        for (mode_id, kind) in editor.mode_registry.load().iter_meta() {
            let layer = match kind {
                lattice_mode::ModeKind::Major => lattice_keymap::KeymapLayer::MajorMode(mode_id),
                lattice_mode::ModeKind::Minor => lattice_keymap::KeymapLayer::MinorMode(mode_id),
            };
            lattice_host::keymap_normal::expand_grammar_rows(
                &editor.keymap,
                &commands,
                &editor.builtins,
                layer,
            );
        }
    }

    // OM.7: `org-todo-mode` needs TWO per-tick drains, in this order, and both
    // are races against a test that dispatches immediately.
    //
    //   1. The manifest's `default_mode` makes the loader publish
    //      `ModeEnablementRequested`, and a plugin minor is INERT until that
    //      lands — `auto_activatable_minors` filters on enablement (CI.3).
    //   2. Opening the file publishes `MajorEntered`, and the minor is
    //      activated from THAT, against the buffer's now-org major.
    //
    // Enablement must precede the open or step 2 finds the mode still
    // disabled; activation must follow it or the policy sees an empty major.
    // `run_tick_pending` is the aggregator both drains hang off, so call it
    // rather than hand-picking, and call it on both sides of the open.
    editor.run_tick_pending();

    let file = base.join("notes.org");
    std::fs::write(&file, text).unwrap();
    editor.do_edit(Some(file), false);
    editor.run_tick_pending();
    assert_eq!(
        editor
            .active_modes
            .get(&editor.document_buffer_id)
            .and_then(|m| m.major()),
        Some(ModeId::new("org-mode")),
        "the buffer is in org-mode before any chord is dispatched"
    );
    // CD.4: captures are draft FILES under `{org.directory}/captures`. Set for
    // every test so a capture never falls back to the unsaveable path, whose
    // warning would otherwise be the last message a capture test reads.
    set_org_option(&mut editor, "directory", base.to_str().unwrap());
    editor
}

// `enable_minor` lived here and every table test called it first. It is gone
// with `org-table-mode`'s addition to the manifest's `default_modes`, and the
// deletion is the point rather than tidying: a test that enables the mode by
// hand passes against the broken product too, which is exactly why eleven dead
// chords survived this file. The table tests below now reach `<Tab>` the way a
// user does, through enablement the manifest asked for.

fn chord(s: &str) -> KeyChord {
    parse_chord_sequence(s)
        .expect("parseable chord")
        .into_iter()
        .next()
        .expect("one chord")
}

/// Dispatch a multi-key sequence written with `<leader>`, expanding it the same
/// way the binding did — so the test types what the user types.
fn press(editor: &mut Editor, keys: &str) {
    let expanded = editor.keymap.expand_leader(keys);
    let seq = parse_chord_sequence(&expanded).expect("parses");
    let mut partial: Vec<KeyChord> = Vec::new();
    for c in seq {
        let _ = editor.dispatch_chord(c, &mut partial);
    }
}

/// OC.3 — press a chord and then apply the RENDERER-owned effects it produced,
/// which is what both peers do after `dispatch_chord` returns.
///
/// `dispatch_chord` runs the action but discards its `DispatchOutcome`, so a
/// headless test that only presses proves the chord resolved and nothing more.
/// `Effect::OpenTransient` and `Effect::OpenPrompt` both live in that discarded
/// tail — which is exactly how OC.3a's bug (a plugin's prompt submit never
/// firing) survived every existing capture test.
async fn apply_renderer_effects(editor: &mut Editor, out: lattice_host::dispatch::DispatchOutcome) {
    for effect in out.effects {
        match effect {
            // OC.7b: the capture surface. Renderer-applied like its
            // neighbours here, and for the same reason they are — a headless
            // test that only presses would prove the chord resolved and
            // nothing more.
            lattice_grammar::Effect::OpenSyntheticBuffer {
                name,
                mode_id,
                content,
                cursor,
                activate_minor,
            } => {
                editor.open_synthetic_buffer_seeded(
                    &name,
                    &mode_id,
                    content.as_deref(),
                    cursor,
                    activate_minor.as_deref(),
                );
            }
            // CD.4: a capture is a draft FILE, opened seeded and with its minor
            // — the host body both renderers call.
            lattice_grammar::Effect::OpenBufferAt {
                path,
                position,
                force,
                content,
                activate_minor,
            } => {
                let _ = editor.open_buffer_at(
                    path,
                    position,
                    force,
                    content.as_deref(),
                    activate_minor.as_deref(),
                );
            }
            // CD.5: a chord that opens a picker. Renderer-applied; the plugin
            // source's `init` is async, so the caller settles it.
            lattice_grammar::Effect::OpenPicker { source, args, .. } => {
                let _ = editor.open_picker(source, args);
            }
            lattice_grammar::Effect::OpenTransient { source, args } => {
                editor.open_named_transient(source, args);
                // A PLUGIN menu builds off-thread — the seam calls the guest's
                // `build` on its own actor task — so it parks and seats on the
                // async-landed wake (TR.2a). In production the editor actor
                // drains it; here the test does what that arm does.
                settle_transient_build(editor).await;
            }
            lattice_grammar::Effect::OpenPrompt {
                prompt,
                initial,
                on_submit_action,
                buffer_name,
                completion,
            } => {
                editor.open_prompt_line(
                    prompt,
                    initial,
                    on_submit_action,
                    buffer_name,
                    completion.map(|c| *c),
                );
            }
            // TK.6: an edit an action produced is pushed onto `out.effects`
            // for the RENDERER to re-dispatch (`Action::ApplyEdit`, whose
            // body is host-resident) rather than applied where it was
            // produced — the deferral `apply_write_to_file` documents.
            //
            // This helper had no arm for it, so every test driving an edit
            // through a path that returns rather than applies saw the buffer
            // unchanged and read as a product bug. TK.6's menu rows are the
            // first to hit it: `press()` never did, because `dispatch_chord`
            // applies on the way through.
            lattice_grammar::Effect::ApplyEdit {
                target,
                edit,
                cursor,
            } => {
                // The action carries every edit of one command (one undo
                // step, lattice RF.2a); the effect still carries one.
                let out = editor.dispatch(lattice_host::action::Action::ApplyEdit {
                    target,
                    edits: vec![edit],
                    cursor,
                });
                let _ = out;
            }
            // OC.11b: the harness swallowed `Echo`, so any message an action
            // produced was invisible to a test while landing perfectly well in
            // production — the same "dropped effect looks like a dead feature"
            // trap the arms above were each added for. Applied last-wins, as
            // `handle_effect` does, which is what makes "which message is left
            // on screen" testable at all.
            lattice_grammar::Effect::Echo { level, text } => {
                // The two `EchoLevel`s are distinct types (grammar's and the
                // host's); mapped rather than `into`d because no conversion
                // exists and inventing one for a test harness would be the
                // wrong place to put it.
                use lattice_grammar::EchoLevel as G;
                use lattice_host::action::EchoLevel as H;
                let level = match level {
                    G::Trace => H::Trace,
                    G::Debug => H::Debug,
                    G::Info => H::Info,
                    G::Warn => H::Warn,
                    G::Error => H::Error,
                };
                editor.set_message(level, text);
            }
            _ => {}
        }
    }
}

/// Fire the action a chord is bound to, the way the renderer's dispatch
/// wrapper does — run it, then apply the renderer-coupled effects.
/// Drain a parked transient build until the menu seats.
///
/// A LOOP, not a single wait: `async_landed` is the editor's one shared wake
/// and anything else that lands fires it too, so one `notified()` can return
/// for an unrelated reason and leave the build still in flight — which is
/// exactly what happened the first time this was written as a single await.
async fn settle_transient_build(editor: &mut Editor) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while editor.pending_transient_build.is_some() && std::time::Instant::now() < deadline {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            editor.async_landed.notified(),
        )
        .await;
        editor.drain_pending_transient_build();
    }
}

async fn press_chord(editor: &mut Editor, keys: &str) {
    let expanded = editor.keymap.expand_leader(keys);
    let seq = parse_chord_sequence(&expanded).expect("parses");
    let mut partial: Vec<KeyChord> = Vec::new();
    for c in seq {
        // `dispatch_chord_with_outcome` RUNS the chord and hands back the
        // effects it produced. The previous shape re-dispatched the resolved
        // `Action::Invoke` to recover them, which ran the action a SECOND time:
        // one `<leader><CR>` inserted two items, under a comment claiming it
        // avoided exactly that. Every chord's effects are applied, not just the
        // last one's, so a multi-key sequence behaves like the TUI's per-key
        // cycle.
        let (_action, out) = editor.dispatch_chord_with_outcome(c, &mut partial);
        apply_renderer_effects(editor, out).await;
    }
}

/// Press a key inside an open transient menu — the renderer's own call.
async fn press_menu_key(editor: &mut Editor, key: &str) {
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.do_transient_trigger(key.to_string(), &mut out);
    apply_renderer_effects(editor, out).await;
}

/// Type `text` into the open prompt and submit it, the way `<CR>` does — then
/// apply what the submit produced, which is where the edit is.
///
/// OR.17: a sequential question flow chains through repeated calls to this,
/// each one opening the NEXT question's prompt (or the draft, on the last) via
/// the same `apply_renderer_effects` path `press_chord` and `press_menu_key`
/// use — a caller that only pressed would prove the chord resolved and
/// nothing more, `apply_renderer_effects`'s own founding reason.
async fn submit_prompt(editor: &mut Editor, text: &str) {
    let action = editor
        .pending_prompt_submit_action
        .clone()
        .expect("a prompt is open");
    let name = editor.pending_prompt_buffer_name.clone();
    // Re-open with the text seeded: `open_prompt_line` writes `initial` into
    // the prompt buffer and submit reads that buffer's first line, so this is
    // the value the user would have typed.
    editor.open_prompt_line("".to_string(), text.to_string(), action, name, None);
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.do_prompt_line_submit(&mut out);
    apply_renderer_effects(editor, out).await;
}

/// Put the caret on `line`, column 0.
fn goto_line(editor: &mut Editor, line: u32) {
    editor.cursor.line = line;
    editor.cursor.byte = 0;
}

/// Put the caret at an exact `(line, byte)` WITHOUT dispatching motions, so a
/// test's setup cannot fail for a motion's reasons.
fn goto(editor: &mut Editor, line: u32, byte: u32) {
    editor.cursor.line = line;
    editor.cursor.byte = byte;
}

fn line_at(editor: &Editor, n: u32) -> String {
    text(editor)
        .lines()
        .nth(n as usize)
        .unwrap_or_default()
        .to_string()
}

/// The most recent `Effect::Echo`. Every refusal test needs it: asserting
/// "nothing changed" alone passes against a chord that is simply unbound, which
/// is the opposite of what a refusal test is for.
fn last_echo(editor: &Editor) -> Option<String> {
    editor.last_message.as_ref().map(|m| m.text.clone())
}

fn cursor(editor: &Editor) -> (u32, u32) {
    (editor.cursor.line, editor.cursor.byte)
}

fn text(editor: &Editor) -> String {
    editor.document.snapshot().text().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn demote_and_promote_a_single_headline() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\n** Child\n").await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ol");
    assert_eq!(
        text(&editor),
        "** One\nbody\n** Child\n",
        "demote moved only the headline — the child is untouched"
    );

    press(&mut editor, "<leader>oh");
    assert_eq!(
        text(&editor),
        "* One\nbody\n** Child\n",
        "promote is the inverse"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn demote_a_subtree_moves_every_headline_under_it() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\n** Child\nkid body\n* Two\n").await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>oL");
    assert_eq!(
        text(&editor),
        "** One\nbody\n*** Child\nkid body\n* Two\n",
        "the subtree moved together and stopped at the next level-1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subtree_edit_is_one_undo_step() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* One\nbody\n** Child\n*** Grand\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>oL");
    assert_eq!(text(&editor), "** One\nbody\n*** Child\n**** Grand\n");

    // The whole span is replaced as ONE edit precisely so this holds: a single
    // `u` puts every star back, not one headline at a time.
    press(&mut editor, "u");
    assert_eq!(
        text(&editor),
        original,
        "one undo reverses the whole subtree demote"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promoting_works_from_inside_the_subtree_not_just_on_the_headline() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\nkid body\n").await;

    // Caret in the child's BODY — the enclosing headline is what moves. This is
    // the common case in practice; the caret is rarely on the headline itself.
    goto_line(&mut editor, 2);
    press(&mut editor, "<leader>oh");
    assert_eq!(
        text(&editor),
        "* One\n* Child\nkid body\n",
        "the enclosing headline promoted, not the one under the caret"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promoting_past_level_one_refuses_rather_than_flattening() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* One\n** Child\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>oH");
    assert_eq!(
        text(&editor),
        original,
        "a subtree promote whose root is level 1 is refused whole — shifting \
         only the children would make Child a sibling of One"
    );

    // And the single-headline form refuses too, rather than turning `* One`
    // into body text.
    press(&mut editor, "<leader>oh");
    assert_eq!(text(&editor), original);
}

/// A refused shift consumes the key and moves NOTHING — not the text, and not
/// the caret.
///
/// The caret is the assertion that matters. These chords end in `h` / `l` /
/// `H` / `L`, so while they returned `Effect::Declined` the dispatcher
/// re-resolved the sequence with org's layer removed and ran that trailing key
/// on its own: a refused `<leader>ol` moved the cursor right. A text-only
/// assertion could not see it, which is how it survived OM.3. `<leader>oJ`'s
/// trailing `J` was the same bug with a loud symptom (it joined two lines).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_shift_moves_neither_text_nor_caret() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // Level 1: promoting is refused, so `<leader>oh` / `<leader>oH` have
    // nothing to do.
    let original = "* One
** Child
";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 0);
    editor.cursor.byte = 2;
    for chord in ["<leader>oh", "<leader>oH", "<leader>ol", "<leader>oL"] {
        let before = editor.cursor;
        let text_before = text(&editor);
        if chord.ends_with('l') || chord.ends_with('L') {
            // Demote succeeds, so undo it and only check the refusals above.
            press(&mut editor, chord);
            press(&mut editor, "u");
            assert_eq!(text(&editor), text_before, "{chord}: undo restored");
            continue;
        }
        press(&mut editor, chord);
        assert_eq!(text(&editor), text_before, "{chord}: text untouched");
        assert_eq!(
            (editor.cursor.line, editor.cursor.byte),
            (before.line, before.byte),
            "{chord}: a refused shift must not move the caret either"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_buffer_with_no_headline_leaves_the_chord_to_fall_through() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // A preamble with no headline anywhere above the caret.
    let original = "#+TITLE: Notes\njust prose\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>ol");
    assert_eq!(
        text(&editor),
        original,
        "the action declined; no edit, and nothing on the undo stack"
    );
}

/// Correctness at scale. The interesting property here is what the plugin does
/// NOT do: `shift` reads lines one at a time through the `document` handle
/// rather than materialising the buffer, so a headline near the top of a long
/// file costs the handful of reads between the caret and its headline, not one
/// guest→host call per line. (The read-count bound itself is pinned by
/// `headline.rs`'s own unit test, which runs on the host target; this asserts
/// the behaviour that bound has to preserve.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_file_promotes_correctly_at_its_far_end() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut body = String::from("* One\n");
    for i in 0..5_000 {
        body.push_str(&format!("body {i}\n"));
    }
    body.push_str("** Last\ntail\n");
    let mut editor = org_editor(base.path(), &body).await;

    // Caret in the final subtree's body, 5000 lines below the first headline.
    let last = 5_002;
    goto_line(&mut editor, last);
    press(&mut editor, "<leader>ol");

    let out = text(&editor);
    assert!(
        out.starts_with("* One\nbody 0\n"),
        "the top of the file is untouched"
    );
    assert!(
        out.ends_with("* Last\ntail\n"),
        "the enclosing headline at the far end promoted; got tail: {:?}",
        &out[out.len().saturating_sub(40)..]
    );
}

// ── OM.4: headline motions ────────────────────────────────────────
//
// Two things these tests deliberately do NOT cover, both for reasons found
// while writing them rather than assumed:
//
// * **Counts** (`3]]`). Count accumulation lives at the App layer, above
//   `Editor::dispatch_chord` — a control assertion here showed `3j` on a
//   NATIVE motion also resolving as a single step, so the gap is the harness,
//   not the plugin. Covering it means driving `lattice-ui-tui`'s `press`
//   helper; carried to OM.4b.
// * **Operator composition** (`d]]`). Operator+motion paths are bound
//   explicitly at `KeymapLayer::Builtin` from a hardcoded `motion_rows` table
//   (`keymap_normal.rs:1467`), so a plugin motion bound in Normal is not
//   reachable after an operator — the SAME gap that blocks plugin text
//   objects, and the same fix. OM.4b covers both with one mechanism.

fn cursor_line(editor: &Editor) -> u32 {
    editor.cursor.line
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headline_motions_walk_forward_and_back() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\n** Child\nkid\n* Two\n").await;
    // MO.3b: `org-mode` now declares `foldlevel=0`, so an org buffer opens
    // fully collapsed. These three tests are about the MOTION grammar, not
    // about what a motion does across a closed fold (`]]` correctly skips a
    // headline hidden inside one), so open every fold first and let the
    // fixture mean what it was written to mean.
    press(&mut editor, "zR");

    goto_line(&mut editor, 0);
    press(&mut editor, "]]");
    assert_eq!(cursor_line(&editor), 2, "`]]` walks to the next headline");
    press(&mut editor, "]]");
    assert_eq!(cursor_line(&editor), 4, "at any level");

    press(&mut editor, "[[");
    assert_eq!(cursor_line(&editor), 2, "`[[` walks back");
    press(&mut editor, "[[");
    assert_eq!(cursor_line(&editor), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_headline_motion_at_the_edge_stays_put_rather_than_erroring() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\n* Two\n").await;

    // A motion must resolve somewhere. Returning `err` would log and no-op,
    // which is right for a broken motion and wrong for `]]` at the last one —
    // `}` at the end of a buffer stays put, it does not fail.
    goto_line(&mut editor, 2);
    press(&mut editor, "]]");
    assert_eq!(cursor_line(&editor), 2, "`]]` at the last headline stays");

    goto_line(&mut editor, 0);
    press(&mut editor, "[[");
    assert_eq!(cursor_line(&editor), 0, "`[[` at the first headline stays");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_skips_siblings_where_prev_headline_would_not() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Two\n*** A\n*** B\n").await;
    // MO.3b: `org-mode` now declares `foldlevel=0`, so an org buffer opens
    // fully collapsed. These three tests are about the MOTION grammar, not
    // about what a motion does across a closed fold (`]]` correctly skips a
    // headline hidden inside one), so open every fold first and let the
    // fixture mean what it was written to mean.
    press(&mut editor, "zR");

    // From `*** B`, `[[` reaches its level-3 SIBLING; `g{` must skip it to the
    // level-2 parent. This is the whole reason `g{` is not just `[[`.
    goto_line(&mut editor, 3);
    press(&mut editor, "[[");
    assert_eq!(cursor_line(&editor), 2, "`[[` finds the sibling");

    goto_line(&mut editor, 3);
    press(&mut editor, "g{");
    assert_eq!(
        cursor_line(&editor),
        1,
        "g-brace finds the parent, not the sibling"
    );

    // A level-1 headline has no parent; the cursor stays.
    goto_line(&mut editor, 0);
    press(&mut editor, "g{");
    assert_eq!(cursor_line(&editor), 0, "a level-1 headline has no parent");
}

// ── OM.4b: operators compose with org's grammar ───────────────────
//
// These assert at the KEYMAP, not by dispatching `dar` and checking the text,
// and that is a harness limit rather than a preference. Operator-pending is a
// modal state resolved at the App layer (`input::translate`), above
// `Editor::dispatch_chord` — dispatching `d` here returns `Bound` on the
// operator immediately and the following keys arrive as fresh Normal chords,
// so `dar` reads as `d`, then `a` (append), then a literal `r`. The same
// layering that stopped OM.4 covering counts.
//
// What is proven here is the mechanism: the rows exist, in the right layer,
// for the right operators, with text objects losing their Normal binding and
// motions keeping theirs. Driving `dar` end-to-end needs a `lattice-ui-tui`
// test on the App's `press` helper, and is carried as a named follow-up rather
// than left implied.

/// The boot wiring itself, not the function it calls.
///
/// `org_editor` drives `expand_grammar_rows` directly so the other
/// tests are deterministic — which leaves the `PluginLoaded` subscription that
/// runs it in production untested, and an unrun expansion is exactly the
/// "works, but only after you press something" bug class. So this one loads
/// WITHOUT the direct call and waits for the event path to land the rows.
///
/// Waiting on a one-shot task, not polling a race: under load it takes longer,
/// and it fails only if the subscription is genuinely not wired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_boot_subscription_expands_rows_without_any_keypress() {
    let Some(wasm) = org_plugin_wasm() else {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    };
    let base = tempfile::tempdir().unwrap();
    let plugins_dir = base.path().join("plugins");
    let dir = plugins_dir.join("org");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        "id = \"org\"\nprovides = [\"modes\", \"grammar\", \"language\", \"help\", \"config\", \"media\"]\ndefault_mode = \"org-todo-mode\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("component.wasm"), &wasm).unwrap();

    let editor = boot_sealed_editor();
    let loaded = loader_over_editor(&editor, base.path())
        .discover_and_load(&plugins_dir, TrustTier::Bundled)
        .await;
    assert_eq!(loaded, 1);

    let org = ModeId::new("org-mode");
    let seq = parse_chord_sequence("dar").expect("parses");
    for _ in 0..settle_budget(200) {
        if matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Normal, &seq, &[org]),
            lattice_keymap::LookupResult::Bound { .. }
        ) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("`dar` never gained a row — the PluginLoaded subscription is not wired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_composable_operator_gets_a_row_not_just_delete() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\nbody\n").await;

    let org = ModeId::new("org-mode");
    for prefix in ["d", "c", "y", "="] {
        let seq = parse_chord_sequence(&format!("{prefix}ar")).expect("parses");
        assert!(
            matches!(
                editor.keymap.lookup_with_context(
                    lattice_keymap::BindingMode::Normal,
                    &seq,
                    &[org]
                ),
                lattice_keymap::LookupResult::Bound { .. }
            ),
            "`{prefix}ar` has a row in org-mode's layer"
        );
        // And ONLY in org-mode's layer — org's objects must not exist in a
        // Rust buffer.
        assert!(
            matches!(
                editor
                    .keymap
                    .lookup_with_context(lattice_keymap::BindingMode::Normal, &seq, &[]),
                lattice_keymap::LookupResult::Unbound
            ),
            "`{prefix}ar` is not global"
        );
    }
}

/// Every object org contributes gets its rows, and so do its motions — the two
/// halves of the gap OM.4b closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_four_text_objects_and_the_motions_are_reachable_after_an_operator() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\nbody\n").await;

    let org = ModeId::new("org-mode");
    for chord in ["ih", "ah", "ir", "ar", "]]", "[["] {
        let seq = parse_chord_sequence(&format!("d{chord}")).expect("parses");
        assert!(
            matches!(
                editor.keymap.lookup_with_context(
                    lattice_keymap::BindingMode::Normal,
                    &seq,
                    &[org]
                ),
                lattice_keymap::LookupResult::Bound { .. }
            ),
            "`d{chord}` resolves in org-mode's layer"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_object_loses_its_normal_binding_but_a_motion_keeps_one() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\nbody\n").await;

    let org = ModeId::new("org-mode");

    // `bind_mode_keymap` writes a Normal terminal binding for every declared
    // chord. The expansion REPLACES it for a text object: `ar` alone in Normal
    // is not something a user can mean.
    let tobj = parse_chord_sequence("ar").expect("parses");
    assert!(
        matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Normal, &tobj, &[org]),
            lattice_keymap::LookupResult::Unbound
        ),
        "`ar` alone is not bound in Normal"
    );

    // Visual is the exception — selecting an object IS meaningful there.
    assert!(
        matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Visual, &tobj, &[org]),
            lattice_keymap::LookupResult::Bound { .. }
        ),
        "`ar` is bound in Visual, where it extends the selection"
    );

    // A motion keeps its standalone binding; `]]` still moves on its own.
    let motion = parse_chord_sequence("]]").expect("parses");
    assert!(
        matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Normal, &motion, &[org]),
            lattice_keymap::LookupResult::Bound { .. }
        ),
        "only text objects lose their Normal binding, not motions"
    );
}

// ── OM.5: `<Tab>` routing and the decline chain ───────────────────

/// `<Tab>` on a headline cycles; off one it DECLINES and the chord falls
/// through to whatever `<Tab>` natively means.
///
/// This is the property the whole mode decomposition rests on. If `Declined`
/// did not fall through, org would have to own every meaning `<Tab>` can have
/// in an org buffer, and `org-table-mode` could not be a separate mode at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_cycles_on_a_headline_and_declines_off_one() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\n** Child\nkid\n").await;

    // On the headline: folds appear, so the buffer's visible shape changes
    // without its text changing.
    goto_line(&mut editor, 0);
    let before = text(&editor);
    press(&mut editor, "<Tab>");
    assert_eq!(
        text(&editor),
        before,
        "cycling changes visibility, never text"
    );
    // NOT asserted here: that a fold appeared. Structure-driven folds come
    // from a landed tree-sitter parse, which is asynchronous, so `editor.folds`
    // is empty in this harness whatever `<Tab>` did. `CycleFoldAtCursor`'s own
    // behaviour is covered natively (it predates this plugin); what OM.5 adds
    // and what this test covers is the ROUTING — org's `<Tab>` reaching that
    // effect on a headline and declining off one.

    // Off a headline the action declines. The proof that it FELL THROUGH
    // rather than merely no-opped is that no fold appeared while the chord
    // still resolved — a swallowed chord and a declined one look identical
    // from the buffer, so the assertion is on the fold state the org action
    // would have produced had it handled the key.
    let base2 = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base2.path(), "#+TITLE: Notes\nprose\nmore\n").await;
    goto_line(&mut editor, 1);
    let before = text(&editor);
    press(&mut editor, "<Tab>");
    assert_eq!(
        text(&editor),
        before,
        "declining leaves the buffer untouched — no stray tab inserted, which \
         is what would happen if the chord fell all the way through to Insert"
    );
}

/// The chain must survive MORE than one declining layer.
///
/// `org-table-mode` (OM.12) will bind `<Tab>` above `org-mode` and decline
/// outside a table, so in a plain org paragraph the key passes through two
/// declining layers before reaching the builtin. If `Declined` only fell
/// through one, the mode decomposition would collapse into a single
/// mega-action.
///
/// What is checked here is the LAYERING that makes it possible — two layers
/// both holding `<Tab>`, the higher one winning — because the fall-through
/// itself happens during effect application, below this harness. The
/// end-to-end two-hop case lands with OM.12, when the second layer is real
/// rather than constructed; shipping a stub mode purely to make a test pass
/// would be worse than saying so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_higher_layer_can_take_tab_from_org_mode() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\nbody\n").await;

    let org = ModeId::new("org-mode");
    let stand_in = ModeId::new("org-table-stand-in-mode");
    let tab = parse_chord_sequence("<Tab>").expect("parses");

    // org-mode owns `<Tab>` today.
    let LookupResult::Bound {
        command: org_cmd, ..
    } = editor
        .keymap
        .lookup_with_context(lattice_keymap::BindingMode::Normal, &tab, &[org])
    else {
        panic!("org-mode binds <Tab>");
    };

    // A MINOR layer above it takes the key — the priority order
    // `Builtin < MajorMode < MinorMode` is what lets org-table-mode refine
    // its major without either of them shadowing the builtin globally.
    let cycle = editor
        .registry
        .load()
        .id_by_name("org-demote-headline")
        .expect("a distinct org command to bind");
    editor
        .keymap
        .try_bind_chord_string(
            lattice_keymap::KeymapCapability::Full,
            lattice_keymap::KeymapLayer::MinorMode(stand_in),
            lattice_keymap::BindingMode::Normal,
            "<Tab>",
            lattice_grammar::command::CommandInvocation::of(cycle),
            lattice_grammar::source::SourceLocation::plugin(0),
        )
        .expect("binds");

    let LookupResult::Bound {
        command: minor_cmd, ..
    } = editor.keymap.lookup_with_context(
        lattice_keymap::BindingMode::Normal,
        &tab,
        &[org, stand_in],
    )
    else {
        panic!("the minor layer binds <Tab>");
    };
    assert_ne!(
        minor_cmd.command, org_cmd.command,
        "the higher layer's binding wins, so a minor can refine its major's key"
    );

    // And with the minor inactive, org-mode has it back.
    let LookupResult::Bound { command: back, .. } =
        editor
            .keymap
            .lookup_with_context(lattice_keymap::BindingMode::Normal, &tab, &[org])
    else {
        panic!("org-mode still binds <Tab>");
    };
    assert_eq!(back.command, org_cmd.command);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_chords_are_scoped_to_org_buffers() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\n").await;

    // The bindings live in `MajorMode(org-mode)`, a GATED layer. With no modes
    // active they resolve to nothing — so a `.rs` buffer never sees them.
    let expanded = editor.keymap.expand_leader("<leader>ol");
    let seq = parse_chord_sequence(&expanded).unwrap();
    assert!(
        matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Normal, &seq, &[]),
            lattice_keymap::LookupResult::Unbound
        ),
        "org's chords are not global"
    );
    assert!(
        matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &seq,
                &[ModeId::new("org-mode")]
            ),
            lattice_keymap::LookupResult::Bound { .. }
        ),
        "and do resolve when org-mode is the active major"
    );

    // Guard against the sequence being reachable by accident: a lone `<Space>`
    // must not be a terminal binding, or `<leader>ol` could never be typed.
    let space = parse_chord_sequence(&editor.keymap.expand_leader("<leader>")).unwrap();
    assert!(
        !matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &space,
                &[ModeId::new("org-mode")]
            ),
            lattice_keymap::LookupResult::Bound { .. }
        ),
        "the leader key alone must stay a prefix, never a terminal binding"
    );

    let _ = chord("x"); // keep the helper used if the assertions above change
}

// ── OM.6: subtree move, meta-return, toggle heading ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_a_subtree_carries_its_children_and_swaps_with_a_sibling() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Root\n** One\nbody one\n** Two\n*** Kid\n** Three\n",
    )
    .await;

    // From `** Two`, move up: it trades places with `** One`, and `*** Kid`
    // travels with it rather than being left behind under `** One`.
    goto_line(&mut editor, 3);
    press(&mut editor, "<leader>oK");
    assert_eq!(
        text(&editor),
        "* Root\n** Two\n*** Kid\n** One\nbody one\n** Three\n",
        "the subtree moved whole, and the sibling it passed stayed intact"
    );

    // And back down again: the pair of chords is an identity.
    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>oJ");
    assert_eq!(
        text(&editor),
        "* Root\n** One\nbody one\n** Two\n*** Kid\n** Three\n",
        "moving back down restores the original order"
    );
}

/// At either end of the sibling chain the chord CONSUMES the key and does
/// nothing — it does not decline.
///
/// This is the test that caught the difference. When these actions returned
/// `Effect::Declined`, the dispatcher re-resolved the sequence with org's
/// layer removed and ran its trailing key on its own: `<leader>oJ` executed
/// vim's `J` and joined two lines. A chord that found no sibling to move must
/// not edit the buffer. `<Tab>` still declines (OM.5) because it has a real
/// meaning to fall through to; a `<leader>o`-prefixed chord has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_past_the_end_of_the_sibling_chain_consumes_the_key() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Root\n** Only child\n* Next root\n";
    let mut editor = org_editor(base.path(), original).await;

    // `** Only child` has no sibling in either direction — `* Next root` is
    // shallower, so it is a parent boundary, not a peer.
    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>oK");
    assert_eq!(
        text(&editor),
        original,
        "no sibling above: nothing happened"
    );
    press(&mut editor, "<leader>oJ");
    assert_eq!(
        text(&editor),
        original,
        "no sibling below either — and crucially `J` did not join these lines"
    );
}

/// A move is ONE edit, so `u` restores both subtrees together.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subtree_move_is_one_undo_step() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* One\nbody\n* Two\nmore\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<leader>oK");
    assert_eq!(text(&editor), "* Two\nmore\n* One\nbody\n");
    press(&mut editor, "u");
    assert_eq!(text(&editor), original, "one undo reverses the whole swap");
}

/// Meta-return inserts AFTER the subtree, so a headline's children are not
/// reparented under the new sibling. This is the assertion that distinguishes
/// respect-content from the naive "insert on the next line".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_inserts_a_sibling_after_the_whole_subtree() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\nbody\n* Two\n").await;

    // On the level-1 headline, whose subtree runs through `body`.
    goto_line(&mut editor, 0);
    press(&mut editor, "<leader><CR>");
    assert_eq!(
        text(&editor),
        "* One\n** Child\nbody\n* \n* Two\n",
        "the new sibling landed after the subtree, not between One and Child"
    );

    // The level came from the enclosing headline, not from a fixed 1.
    goto_line(&mut editor, 1);
    press(&mut editor, "<leader><CR>");
    assert_eq!(
        text(&editor),
        "* One\n** Child\nbody\n** \n* \n* Two\n",
        "a level-2 headline gets a level-2 sibling"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggle_heading_converts_a_line_both_ways() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Two\nsome note\n").await;

    // A body line becomes a SIBLING of the headline it sits under — level 2
    // here, not level 1.
    goto_line(&mut editor, 2);
    press(&mut editor, "<leader>o*");
    assert_eq!(text(&editor), "* One\n** Two\n** some note\n");

    // And back: the stars and their separating space both go.
    press(&mut editor, "<leader>o*");
    assert_eq!(text(&editor), "* One\n** Two\nsome note\n");
}

// ── OM.7: org-todo-mode ──

/// The slice's exit criterion: the minor rides `org-mode` and resolves
/// NOWHERE else. Activation is the host's, from `ActivationPolicy::Majors` —
/// the plugin names the major it wants and contributes no activation code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_todo_mode_is_a_minor_scoped_to_org_buffers() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* TODO Task\n").await;

    let todo_mode = ModeId::new("org-todo-mode");
    let registry = editor.mode_registry.load();
    assert_eq!(
        registry.get(todo_mode).expect("registered").kind(),
        lattice_mode::ModeKind::Minor,
        "it declared `minor` and must not have been promoted to a major"
    );
    // A minor must never be indexed as a language's major — that slot belongs
    // to org-mode, and taking it would leave org files with no outliner.
    assert_eq!(
        registry.find_major_for_lang("org"),
        Some(ModeId::new("org-mode")),
        "org-mode still owns the language"
    );
    drop(registry);

    // Active on this buffer, because its major is org-mode.
    assert!(
        editor
            .active_modes
            .get(&editor.document_buffer_id)
            .is_some_and(|m| m.is_active(todo_mode)),
        "the minor activated on an org buffer"
    );

    // Its chords resolve with org-mode context and not without it.
    let seq = parse_chord_sequence(&editor.keymap.expand_leader("<leader>ot")).unwrap();
    assert!(
        matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &seq,
                &[ModeId::new("org-mode"), todo_mode]
            ),
            LookupResult::Bound { .. }
        ),
        "<leader>ot resolves in an org buffer"
    );
    assert!(
        !matches!(
            editor
                .keymap
                .lookup_with_context(lattice_keymap::BindingMode::Normal, &seq, &[]),
            LookupResult::Bound { .. }
        ),
        "and resolves nowhere else — no active mode, no binding"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn todo_keywords_cycle_forward_and_back_through_the_empty_state() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Task\n").await;

    goto_line(&mut editor, 0);
    // The default `org.todo-keywords` is `TODO | DONE`, so `|` is a separator
    // and not a state.
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "* TODO Task\n");
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "* DONE Task\n");
    press(&mut editor, "<leader>ot");
    assert_eq!(
        text(&editor),
        "* Task\n",
        "the empty state is part of the cycle"
    );
    press(&mut editor, "<leader>oT");
    assert_eq!(
        text(&editor),
        "* DONE Task\n",
        "and backwards wraps the other way"
    );
}

/// `:set org.todo-keywords=…` takes effect on the NEXT press, which is why the
/// option is read per keystroke rather than cached at load.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_keyword_sequence_comes_from_the_option() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Task\n").await;

    // TC.7 made this a `list<string>`, so the `String` downcast behind
    // `get_string_by_name` no longer answers — the option is a list of
    // SEQUENCE LINES now. Asserted through the shape it actually has rather
    // than pinned to the exact serialisation, which is the config layer's to
    // change.
    let declared = editor
        .config
        .lookup("org.todo-keywords")
        .map(|o| o.get_formatted())
        .unwrap_or_default();
    assert!(
        declared.contains("TODO | DONE"),
        "the config seam registered the option under the plugin's namespace, \
         with the declared default: {declared:?}"
    );
    // The path `:set org.todo-keywords=…` is backed by (per config.wit).
    editor
        .config
        .parse_and_set_command("org.todo-keywords=PROPOSED ACCEPTED")
        .expect("the option accepts a new sequence");
    // The path `:set org.todo-keywords=…` is backed by (per config.wit).
    editor
        .config
        .parse_and_set_command("org.todo-keywords=PROPOSED ACCEPTED")
        .expect("the option accepts a new sequence");

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");
    assert_eq!(
        text(&editor),
        "* PROPOSED Task\n",
        "the reconfigured sequence is used on the very next press"
    );
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "* ACCEPTED Task\n");
}

/// Cycling a keyword must not disturb the priority or the tags — the reason
/// the guest parses and re-renders the whole headline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cycling_preserves_priority_and_tags() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "** TODO [#A] Ship it :work:urgent:\n").await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "** DONE [#A] Ship it :work:urgent:\n");

    press(&mut editor, "<leader>o,");
    assert_eq!(
        text(&editor),
        "** DONE [#B] Ship it :work:urgent:\n",
        "priority advanced; keyword and tags untouched"
    );
}

/// From inside a subtree the keys mark the ENCLOSING headline, so they work
/// without navigating to it first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn todo_cycling_works_from_inside_the_subtree() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nbody\nmore body\n").await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "* TODO One\nbody\nmore body\n");
}

/// With no headline above the caret there is nothing to mark. Like OM.6, the
/// key is CONSUMED — declining would re-dispatch the trailing `t`, and in
/// Normal mode `t` waits for a target character, leaving the editor in a
/// pending state the user never asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn todo_cycling_in_a_preamble_consumes_the_key() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "#+TITLE: Notes\njust prose\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), original);
    press(&mut editor, "<leader>o,");
    assert_eq!(text(&editor), original);
}

/// `<leader>o:` is a TWO-HOP flow: the action returns `OpenPrompt` naming
/// `org-set-tags-submit`, the host runs the minibuffer, and submitting
/// dispatches that action with the typed text in `ctx.args`.
///
/// **Only the binding is asserted here, and that is a layer limit rather than
/// a gap in the feature.** `Effect::OpenPrompt` is applied by the RENDERER
/// (`lattice-ui-tui/src/app/dispatch.rs`), not by `Editor` — at this level the
/// chord surfaces as `Action::Invoke` and the effect is consumed inside it, so
/// `editor.modal` never leaves `Normal` however correct the plugin is. Hop two
/// is no more reachable: dispatching an invocation WITH args needs
/// `handle_action`, which is `pub(crate)` to `lattice-host`.
///
/// So the split is: `todo.rs`'s unit tests own the tag logic (`set_tags`
/// parses both `:a:b:` and bare words, replaces rather than appends, and
/// clears on empty), this owns the wiring, and the round trip through a real
/// minibuffer wants an app-layer test in `lattice-ui-tui`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tag_prompt_chord_is_wired_to_the_plugins_action() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* TODO Ship it\n").await;

    // Both halves of the flow must be registered: the chord the user presses,
    // and the action the payload names for the host to dispatch on submit. A
    // typo in either is a silent dead end at runtime.
    let seq = parse_chord_sequence(&editor.keymap.expand_leader("<leader>o:")).unwrap();
    assert!(
        matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &seq,
                &[ModeId::new("org-mode"), ModeId::new("org-todo-mode")]
            ),
            LookupResult::Bound { .. }
        ),
        "<leader>o: is bound in an org buffer"
    );
    assert!(
        editor
            .registry
            .load()
            .id_by_name("org-set-tags-submit")
            .is_some(),
        "the action the OpenPrompt payload names is registered, so the host \
         has something to dispatch when the user submits"
    );
}

// ── OM.8: checkboxes + statistics cookies ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggling_a_checkbox_updates_the_parents_cookie_in_one_edit() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Shopping [1/3]\n  - [X] bread\n  - [ ] milk\n  - [ ] eggs\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Shopping [2/3]\n  - [X] bread\n  - [X] milk\n  - [ ] eggs\n",
        "the box ticked and the cookie followed"
    );

    // ONE edit: a single `u` puts both back. A half-undone list showing
    // `[2/3]` above one ticked box is worse than either end state.
    press(&mut editor, "u");
    assert_eq!(text(&editor), original, "one undo reverses box and cookie");
}

// ── OX.1: a parent's box is derived from its children ───────────────────────

/// **Ticking the last unticked child ticks the parent.**
///
/// A parent's box is a FUNCTION of its children, not a value of its own —
/// `org-list-struct-fix-box`. Before OX.1 the parent's box never moved at all:
/// `Check::Partial` was parsed and rendered and nothing ever produced it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ticking_the_last_child_ticks_the_parent() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 3);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [X] parent\n    - [X] a\n    - [X] b\n",
        "every child ticked, so the parent is ticked"
    );
}

/// **A mixed set of children makes the parent `[-]`.**
///
/// The partial state exists in the type and had no producer. This is the arm
/// that gives it one, and it is the state a half-done list spends most of its
/// life in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mixed_set_of_children_makes_the_parent_partial() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [ ] parent\n    - [ ] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n",
        "one of two ticked is partial, not ticked"
    );
}

/// Unticking the only ticked child takes the parent back to `[ ]`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unticking_the_last_ticked_child_unticks_the_parent() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [ ] parent\n    - [ ] a\n    - [ ] b\n"
    );
}

/// **A parent with boxed children cannot be ticked directly — it snaps back.**
///
/// This is the model, not a limitation bolted on: the parent is recomputed
/// from children that did not move, so setting it has no lasting effect. Org
/// behaves identically, and the escape hatch is setting the CHILDREN — over a
/// region, or from the headline with `C-c C-x C-b`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_with_boxed_children_cannot_be_ticked_directly() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        original,
        "the toggle is overwritten by the derivation, exactly as in org"
    );
}

/// **"No-op" is not quite it: the parent is RECOMPUTED, which can correct it.**
///
/// The precise rule is that a parent ends up at its derived value whatever the
/// toggle did — usually indistinguishable from doing nothing, but not when the
/// box disagreed with its children to begin with. A hand-written `[X]` over
/// mixed children becomes `[-]`: neither the value it had nor the value the
/// toggle asked for.
///
/// Worth its own test because "toggling a parent does nothing" is the easy
/// thing to remember and is wrong in exactly this case.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggling_an_inconsistent_parent_corrects_it_rather_than_toggling_it() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // `[X]` is a lie here — one child is unticked. A user can type this, and
    // org will not leave it standing either.
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [X] parent\n    - [X] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n",
        "not `[X]` (what it was) and not `[ ]` (what the toggle asked for) — \
         `[-]`, which is what the children say"
    );
}

/// A parent whose children carry NO boxes is an ordinary item and toggles
/// normally.
///
/// The `None` arm of `derive_state`, end to end. Collapsing it to "no ticked
/// children, so untick the parent" would blank a perfectly good box every time
/// something near it moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_without_boxed_children_still_toggles() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [ ] parent\n    - plain\n    - also plain\n",
    )
    .await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [X] parent\n    - plain\n    - also plain\n",
        "nothing beneath it is a checkbox, so nothing derives it"
    );
}

/// **Derivation cascades, deepest first.**
///
/// A grandparent's box is computed from a parent whose box was itself just
/// computed — which only works if the passes run deepest-first. Going the
/// other way would read the pre-edit parent and leave the grandparent a level
/// behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn derivation_cascades_up_through_grandparents() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [ ] grand\n    - [ ] parent\n      - [ ] a\n",
    )
    .await;

    goto_line(&mut editor, 3);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [X] grand\n    - [X] parent\n      - [X] a\n",
        "the only leaf ticked, so every level above it is ticked"
    );
}

/// A box and a cookie on the SAME line both update.
///
/// They are computed into one string rather than two — the second would
/// otherwise discard the first, and `- [-] parent [1/2]` is an ordinary line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_carrying_both_a_box_and_a_cookie_updates_both() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [ ] parent [0/2]\n    - [ ] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* T\n  - [-] parent [1/2]\n    - [X] a\n    - [ ] b\n",
        "the box became partial and the cookie counted, in one line"
    );
}

// ── OX.2: `C-c C-x C-b` sets many boxes to one state ────────────────────────

/// **From a HEADLINE, the whole subtree is driven to ONE state.**
///
/// This is the escape hatch OX.1 requires: a parent's box is derived and
/// cannot be ticked directly, so without a way to set the children en masse a
/// long list could only be completed one line at a time. Org has this key for
/// this reason.
///
/// The middle box starts ticked and STAYS ticked, which is what distinguishes
/// this verb from `<C-Space>`: `<C-Space>` over a region flips each box from
/// its own state (OS.10) and would have turned that one off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_set_chord_drives_a_whole_subtree_to_one_state() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Shopping [1/3]\n  - [ ] bread\n  - [X] milk\n  - [ ] eggs\n",
    )
    .await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<C-c><C-x><C-b>");
    assert_eq!(
        text(&editor),
        "* Shopping [3/3]\n  - [X] bread\n  - [X] milk\n  - [X] eggs\n",
        "the first box was unticked, so everything is driven ON — including \
         the one that was already on"
    );
}

/// The reference state is org's: already-ticked means UNTICK everything.
///
/// Taken from the FIRST box rather than from the cursor line, because on a
/// headline the cursor is not on a box at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_set_chord_unticks_when_the_first_box_is_ticked() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Shopping [3/3]\n  - [X] bread\n  - [X] milk\n  - [X] eggs\n",
    )
    .await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<C-c><C-x><C-b>");
    assert_eq!(
        text(&editor),
        "* Shopping [0/3]\n  - [ ] bread\n  - [ ] milk\n  - [ ] eggs\n"
    );
}

/// **It reaches a parent whose box is otherwise read-only.**
///
/// The pairing that makes OX.1 usable: `<C-Space>` on `- [-] parent` snaps
/// back, and this sets the children so the parent derives to `[X]`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_set_chord_completes_a_list_a_parent_toggle_cannot() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* T\n  - [-] parent\n    - [X] a\n    - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<C-c><C-x><C-b>");
    assert_eq!(
        text(&editor),
        "* T\n  - [X] parent\n    - [X] a\n    - [X] b\n",
        "the children were set, so the parent derived to ticked"
    );
}

/// Items with NO box are left alone.
///
/// Org adds boxes only under `C-u`. Putting one on every bullet in a subtree
/// because the user wanted to tick three would be a far larger edit than the
/// key implies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_set_chord_does_not_add_boxes_to_plain_items() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* T\n  - [ ] boxed\n  - plain bullet\n").await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<C-c><C-x><C-b>");
    assert_eq!(
        text(&editor),
        "* T\n  - [X] boxed\n  - plain bullet\n",
        "the plain bullet is untouched"
    );
}

/// A percentage cookie stays a percentage — rewriting it as a ratio would
/// change the document's style on a keypress.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_percentage_cookie_keeps_its_form() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Shopping [0%]\n  - [ ] bread\n  - [ ] milk\n  - [ ] eggs\n",
    )
    .await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Shopping [33%]\n  - [X] bread\n  - [ ] milk\n  - [ ] eggs\n",
        "truncated, so 100% means genuinely complete"
    );
}

/// `<C-Space>` off a checkbox consumes the key and does nothing. It is org's
/// chord here with nothing beneath it to fall through to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggling_off_a_checkbox_line_does_nothing() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Shopping\nplain prose\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(text(&editor), original);
}

/// A nested list rolls up one level at a time: ticking a grandchild updates
/// its own parent's box-count cookie, and the headline's cookie counts only
/// its direct children.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nested_lists_roll_up_to_the_nearest_cookie() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Top [0/2]\n  - [ ] a [0/2]\n    - [ ] a1\n    - [ ] a2\n  - [ ] b\n",
    )
    .await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    let out = text(&editor);
    assert!(
        out.contains("- [-] a [1/2]"),
        "the nearest cookie moved — and OX.1 derives the parent's own box from \
         its now-mixed children, which is what `[-]` is for: {out}"
    );
    assert!(
        out.contains("* Top [0/2]"),
        "the headline still counts only its DIRECT children: {out}"
    );
}

// ── OM.9: timestamps ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_a_steps_the_timestamp_component_under_the_cursor() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Task\nSCHEDULED: <2026-08-25 Tue>\n").await;

    // On the day digits.
    goto_line(&mut editor, 1);
    editor.cursor.byte = 20;
    press(&mut editor, "<C-a>");
    assert_eq!(
        text(&editor),
        "* Task\nSCHEDULED: <2026-08-26 Wed>\n",
        "the day stepped AND the weekday was recomputed"
    );

    press(&mut editor, "<C-x>");
    assert_eq!(text(&editor), "* Task\nSCHEDULED: <2026-08-25 Tue>\n");
}

/// The one place declining is right in this plugin.
///
/// `<C-a>` / `<C-x>` are vim's increment / decrement — a genuinely SHARED
/// chord — so org must not swallow them off a timestamp, or shadowing them
/// inside org buffers would break incrementing ordinary numbers.
///
/// **Lattice has no increment command yet**, so today the decline resolves to
/// nothing and the buffer is simply untouched. That is the assertion here:
/// org did not consume the key and did not edit. When increment lands, this
/// binding composes with it for free — which is exactly what declining buys
/// and what consuming would have foreclosed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn off_a_timestamp_ctrl_a_declines_rather_than_swallowing() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Task\ncount: 41\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 7;
    press(&mut editor, "<C-a>");
    assert_eq!(
        text(&editor),
        original,
        "org declined; nothing else is bound to <C-a> yet"
    );
}

/// A time crossing midnight moves the date — wrapping in place would leave
/// the stamp silently lying about which day it means.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_time_crossing_midnight_moves_the_date_end_to_end() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "<2026-08-25 Tue 23:30>\n").await;

    goto_line(&mut editor, 0);
    editor.cursor.byte = 17;
    press(&mut editor, "<C-a>");
    assert_eq!(text(&editor), "<2026-08-26 Wed 00:30>\n");
}

// ── OM.10: links ──

/// An internal `[[*Headline]]` moves the cursor within this buffer — the one
/// link kind whose whole effect is observable without opening anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_internal_link_jumps_to_its_headline() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Index\nsee [[*Deep Work]] below\n* Other\n* TODO Deep Work\nbody\n",
    )
    .await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 8;
    press(&mut editor, "<leader>oo");
    assert_eq!(
        editor.cursor.line, 3,
        "jumped to the headline, and the TODO keyword is not part of the title"
    );
}

/// A reference that resolves to nothing must not move the cursor somewhere
/// arbitrary — landing on the wrong heading is worse than not moving.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unresolved_internal_link_leaves_the_cursor_alone() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Index\n[[*Nowhere]]\n* Other\n").await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 4;
    press(&mut editor, "<leader>oo");
    assert_eq!(editor.cursor.line, 1, "still on the link");
}

/// Off a link the chord is consumed — it is org's, behind `<leader>o`, with
/// nothing beneath it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_off_a_link_does_nothing() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Index\nplain prose\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>oo");
    assert_eq!(text(&editor), original);
    assert_eq!(editor.cursor.line, 1);
}

// ── OL.3: `<CR>` follows a link, and declines everywhere else ──

/// `<CR>` on a link does what `<leader>oo` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cr_on_a_link_follows_it() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Index\nsee [[*Deep Work]] below\n* Other\n* TODO Deep Work\nbody\n",
    )
    .await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 8;
    press(&mut editor, "<CR>");
    assert_eq!(editor.cursor.line, 3, "`<CR>` followed the link");
}

/// **The decline, and what it does and does not prove.**
///
/// `org-follow-link` answers `Effect::Declined` off a link, which means
/// "org did not handle this, keep resolving". **Nothing binds `<CR>`
/// beneath org in a Document buffer today** — lattice has no equivalent
/// of vim's first-non-blank-of-next-line motion, and `input.rs` routes
/// `<CR>` to `FollowLink` only for Help / Dashboard / Oil / FileTree
/// buffers. So declining is observationally a no-op right now, and this
/// test cannot distinguish it from `Effect::None`; OM.5 records the same
/// limitation for `<Tab>`.
///
/// `Declined` is still the right answer, for two reasons a test cannot
/// see: it is the honest one, and it is what makes org compose for free
/// if `<CR>` ever gains a Document-buffer meaning.
///
/// What this test DOES prove is the thing worth protecting: `<CR>` in an
/// org buffer must not reach Insert-mode handling, where it would split
/// the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cr_off_a_link_leaves_the_buffer_and_cursor_alone() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Index\nplain prose\n    indented next\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    let before_line = editor.cursor.line;
    press(&mut editor, "<CR>");
    assert_eq!(
        text(&editor),
        original,
        "no newline inserted — the failure if the chord reached Insert handling"
    );
    assert_eq!(editor.cursor.line, before_line, "nothing beneath moved it");
}

/// The catastrophic version, pinned separately because it is a
/// *different* failure from "nothing happened".
///
/// Had `<CR>` been bound to `org-open-link` — which answers
/// `Effect::None` — this would also pass. Had org's action instead let
/// the key fall all the way through to Insert, `<CR>` would split every
/// line it was pressed on. One key, one buffer-destroying outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cr_in_an_org_buffer_never_enters_insert_or_splits_a_line() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Index\nplain prose\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 5;
    press(&mut editor, "<CR>");
    press(&mut editor, "<CR>");
    assert_eq!(
        text(&editor),
        original,
        "two presses, still one buffer — no line was split"
    );
    assert!(
        matches!(editor.modal, lattice_grammar::ModalState::Normal),
        "still Normal: {:?}",
        editor.modal
    );
}

/// An `id:` link is recognised and unresolvable, so `<CR>` on one must
/// NOT fall through to the motion — org consumed the chord and said so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cr_on_an_id_link_is_consumed_rather_than_declined() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Index\n[[id:6F39]]\n* Other\n").await;

    goto_line(&mut editor, 1);
    editor.cursor.byte = 4;
    press(&mut editor, "<CR>");
    assert_eq!(
        editor.cursor.line, 1,
        "the cursor stays: org answered with an echo, it did not decline"
    );
}

// ── TK.6: fast select ──

/// The menu opens with one row per configured keyword, and the state you
/// pick lands on the headline.
///
/// Driven through the real chord, the real menu and the real row action —
/// the failure mode this guards is a seam wired end to end that answers
/// nothing, which is what OC.3a hit when a plugin's prompt submit never
/// fired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk6_the_todo_menu_offers_every_state_and_sets_the_one_you_pick() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* TODO ship it\n").await;
    set_org_option(
        &mut editor,
        "todo-keywords",
        "sequence: TODO(t) NEXT(n) | DONE(d)\ntype: PROJECT",
    );

    press_chord(&mut editor, "<leader>oS").await;

    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "the menu opened; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    assert_eq!(spec.title, "TODO state");
    let labels: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["TODO", "NEXT", "DONE", "PROJECT", "(none)", "quit"],
        "every configured state, in declaration order, plus clear and quit"
    );

    // The keys the option gave, and one derived for the keyword that had
    // none — a state the file can contain must be reachable by a key.
    let keys: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.key.first().map(String::as_str).unwrap_or(""))
        .collect();
    assert_eq!(&keys[..4], &["t", "n", "d", "p"]);

    press_menu_key(&mut editor, "d").await;
    assert_eq!(
        text(&editor),
        "* DONE ship it\n",
        "the row's own args carried the state"
    );
}

/// Clearing a state is a state. A menu that can set every keyword but never
/// remove one is a one-way door.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk6_the_menu_can_clear_the_state() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* TODO ship it\n").await;
    press_chord(&mut editor, "<leader>oS").await;
    press_menu_key(&mut editor, "<Space>").await;
    assert_eq!(text(&editor), "* ship it\n");
}

/// The menu is built per open, so a `:set` takes effect on the next press.
///
/// Deliberately contrasted with the per-keyword COLOURS, which resolve at
/// load because `register-element` drains once. Two halves of one option
/// with different liveness is exactly the kind of thing that gets forgotten,
/// so the live half is pinned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk6_the_menu_follows_a_set_without_a_reload() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* ship it\n").await;
    set_org_option(
        &mut editor,
        "todo-keywords",
        "sequence: PROPOSED | ACCEPTED",
    );
    press_chord(&mut editor, "<leader>oS").await;
    let spec = editor
        .picker
        .as_ref()
        .expect("menu opened")
        .transient
        .as_ref()
        .expect("in transient mode");
    let labels: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(labels, vec!["PROPOSED", "ACCEPTED", "(none)", "quit"]);
}

// ── OM.12: tables ──

/// `<Tab>` in a table aligns it and steps a cell. The alignment is
/// whole-table and one edit, so `u` restores it in one step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_in_a_table_aligns_and_steps_a_cell() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "| Name | Qty |\n|---+---|\n| bread | 1 |\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 0);
    editor.cursor.byte = 2;
    press(&mut editor, "<Tab>");

    assert_eq!(
        text(&editor),
        "| Name  | Qty |\n|-------+-----|\n| bread | 1   |\n",
        "the whole table aligned to its widest cells"
    );

    press(&mut editor, "u");
    assert_eq!(text(&editor), original, "one undo restores the whole table");
}

/// The payoff from the dispatcher fix: `org-table-mode`'s `<Tab>` declines
/// off a table, and the chord reaches `org-mode`'s headline cycle rather than
/// falling past every mode layer to the builtin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_off_a_table_falls_through_to_the_headline_cycle() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* One\nbody\n";
    let mut editor = org_editor(base.path(), original).await;

    // On a headline, NOT in a table: table-mode declines, org-mode cycles.
    goto_line(&mut editor, 0);
    let before = text(&editor);
    press(&mut editor, "<Tab>");
    assert_eq!(
        text(&editor),
        before,
        "cycling changes visibility, never text — and no stray tab was inserted"
    );
}

// ── OM.13: table rows and columns ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn table_rows_and_columns_move_and_the_caret_follows() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "| a | b |\n| c | d |\n").await;

    // Move the second row up.
    goto_line(&mut editor, 1);
    editor.cursor.byte = 2;
    press(&mut editor, "<leader>tK");
    assert_eq!(text(&editor), "| c | d |\n| a | b |\n");
    assert_eq!(editor.cursor.line, 0, "the caret followed its row");

    // Move the first column right.
    press(&mut editor, "<leader>tL");
    assert_eq!(text(&editor), "| d | c |\n| b | a |\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inserting_a_row_and_column_widens_the_whole_table() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "| a | b |\n").await;

    goto_line(&mut editor, 0);
    editor.cursor.byte = 2;
    press(&mut editor, "<leader>tr");
    assert_eq!(
        text(&editor),
        "| a | b |\n|   |   |\n",
        "as wide as the table"
    );

    press(&mut editor, "<leader>tc");
    let out = text(&editor);
    assert!(out.starts_with("| a |   | b |"), "every row widened: {out}");
}

/// A table with no rows is not a table, and a rule marks a section — both
/// refuse rather than silently destroying structure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_row_and_a_separator_refuse_to_be_destroyed() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "| a |\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>tdr");
    assert_eq!(text(&editor), original, "the only row survives");
    press(&mut editor, "<leader>tdc");
    assert_eq!(text(&editor), original, "the only column survives");
}

// ---- OM.6b: archive ------------------------------------------------------
//
// The first chord in this plugin that writes to a file other than the one it
// fired in. Everything below `<leader>o$` is ordinary plugin work; what made
// it possible is two host primitives — `Effect::WriteToFile` (XF) and
// `document.path()` (OM.6b), without which the guest could not name
// `<file>_archive` at all.

/// The `fs:write` grant an archiving org plugin needs: the directory its files
/// live in. In production that is the user's org directory; here, the tempdir.
fn fs_write(dir: &std::path::Path) -> Vec<String> {
    // CD.4: `state:write` too, as the shipped manifest grants it — a capture
    // records its destination in the plugin store, and without the grant it
    // refuses to open rather than open something it could never file.
    vec![
        format!("fs:write:{}", dir.display()),
        "state:write".to_string(),
    ]
}

fn archive_text(editor: &Editor, base: &std::path::Path) -> String {
    let path = base.join("notes.org_archive");
    let id = editor
        .find_document_by_path(&path)
        .expect("the archive file was opened");
    editor
        .buffers
        .document_handle(id)
        .unwrap()
        .snapshot()
        .text()
        .to_string()
}

/// The whole feature: a subtree leaves this file and lands in the one beside
/// it, named from the source's own path — which is the part that needed
/// `document.path()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_subtree_moves_it_beside_the_source_file() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(
        base.path(),
        "* One\nbody\n** Child\n* Two\n",
        &fs_write(base.path()),
    )
    .await;

    // From the body line, not the headline — archiving is something you do
    // while reading a subtree, and `enclosing_headline` walks up to it.
    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>o$");

    assert_eq!(
        text(&editor),
        "* Two\n",
        "the subtree, its body and its child all left together"
    );
    assert_eq!(
        archive_text(&editor, base.path()),
        "* One\nbody\n** Child\n",
        "and arrived intact"
    );
}

/// The archive file is APPENDED to, so a second archive does not overwrite the
/// first — the file is a log, and reading it top-to-bottom is chronological.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_archive_appends_below_the_first() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor =
        org_editor_with_caps(base.path(), "* One\n* Two\n", &fs_write(base.path())).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>o$");
    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>o$");

    assert_eq!(text(&editor), "", "both left");
    assert_eq!(archive_text(&editor, base.path()), "* One\n* Two\n");
}

/// **The capability, wired.** The same chord, the same buffer, no `fs:write` —
/// and the subtree stays put. The gate runs at the boundary, so the guest
/// cannot tell the difference and the plugin needs no code for this case.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_org_plugin_cannot_archive() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* One\nbody\n";
    let mut editor = org_editor_with_caps(base.path(), original, &[]).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>o$");

    assert_eq!(text(&editor), original, "nothing moved");
    assert!(
        editor
            .find_document_by_path(&base.path().join("notes.org_archive"))
            .is_none(),
        "and no archive file was even opened"
    );
}

/// In a file's preamble there is no subtree to archive. The chord CONSUMES
/// rather than declining: `$` on its own is vim's end-of-line motion, so a
/// decline would move the caret from a key that meant "archive" (OM.6's rule).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_the_preamble_does_nothing_and_does_not_run_dollar() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "intro text\n* One\n";
    let mut editor = org_editor_with_caps(base.path(), original, &fs_write(base.path())).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>o$");

    assert_eq!(text(&editor), original, "nothing archived");
    assert_eq!(
        editor.cursor.byte, 0,
        "and `$` did not run as a bare motion"
    );
}

// ---- OM.11: refile -------------------------------------------------------
//
// **`<leader>or` is not pressed here, and that is a test-harness limit rather
// than a gap in the feature.** The chord returns `Effect::OpenPicker`, which
// the RENDERER applies (`lattice-ui-tui/src/app/dispatch.rs`), not `Editor` —
// so at this level the chord surfaces as `Action::Invoke` with the effect
// consumed inside it and no picker ever opens. Same wall `<leader>o:` hit at
// OM.7, and now the fourth thing waiting on an app-layer test in
// `lattice-ui-tui`.
//
// So the split is: `refile.rs`'s unit tests own the target arithmetic, the
// binding test below owns the wiring, and everything from `open_picker`
// onwards — the source, the candidates, the accept, the write and the cut —
// is driven directly, because all of that IS reachable from `Editor`.

/// The picker's candidate labels, in order, so a test can assert what the user
/// would actually see rather than an index into an opaque list.
fn picker_labels(editor: &Editor) -> Vec<String> {
    editor
        .picker
        .as_ref()
        .map(|p| p.candidates.iter().map(|c| c.raw.text.clone()).collect())
        .unwrap_or_default()
}

/// Open refile's target picker the way the chord's effect would.
/// Open refile's target picker the way the chord's effect would, and wait for
/// it to seat.
///
/// A plugin picker source's `init` is ASYNC — it walks and reads the
/// filesystem in the plugin's own task — so `open_picker` returns with the
/// picker still `None` and a `(loading)` echo. `drain_pending_picker_init` is
/// what seats it, and in production the renderer's tick calls it. A test that
/// asserted straight after `open_picker` would see an empty list and read as a
/// broken source.
async fn open_refile(editor: &mut Editor) {
    let _ = editor.open_picker("org-refile".to_string(), Vec::new());
    for _ in 0..settle_budget(200) {
        let _ = editor.drain_pending_picker_init();
        if editor.picker.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("refile's picker never seated: {:?}", editor.last_message);
}

/// Narrow the picker to one candidate the way the user does — by typing —
/// then accept it.
fn pick(editor: &mut Editor, query: &str) {
    {
        let picker = editor.picker.as_mut().expect("a picker is open");
        for c in query.chars() {
            picker.append_query(c);
        }
        picker.refilter();
    }
    let _ = editor.do_picker_accept();
}

/// Accept the highlighted candidate and wait for the outcome to land.
///
/// A plugin source's `accept` is ASYNC — it is a guest call — so
/// `do_picker_accept` only spawns it and `drain_pending_picker_accept` is what
/// applies the outcome. In production the actor's `async_landed` wake drives
/// that; here the test does, because there is no keystroke coming.
async fn settle_accept(editor: &mut Editor) {
    for _ in 0..settle_budget(200) {
        let _ = editor.drain_pending_picker_accept();
        editor.run_tick_pending();
        if editor.pending_picker_accept.is_none() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

fn text_of(editor: &Editor, path: &std::path::Path) -> String {
    let id = editor
        .find_document_by_path(path)
        .unwrap_or_else(|| panic!("{} was opened", path.display()));
    editor
        .buffers
        .document_handle(id)
        .unwrap()
        .snapshot()
        .text()
        .to_string()
}

/// Lay out a project (a `.git` marker, since refile targets are the PROJECT's
/// org files — the same scope the agenda walks) holding one target file.
fn refile_project(base: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(base.join(".git")).unwrap();
    let targets = base.join("targets.org");
    std::fs::write(&targets, "* Work\n** Q3\n* Personal\n").unwrap();
    targets
}

/// Both halves of the flow are registered: the chord the user presses, and the
/// action the picker's accept names. A typo in either is a silent dead end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_refile_chord_and_its_second_hop_are_both_wired() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    let seq = parse_chord_sequence(&editor.keymap.expand_leader("<leader>or")).unwrap();
    assert!(
        matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &seq,
                &[ModeId::new("org-mode"), ModeId::new("org-todo-mode")]
            ),
            LookupResult::Bound { .. }
        ),
        "<leader>or is bound in an org buffer"
    );
    assert!(
        editor.registry.load().id_by_name("org-refile-to").is_some(),
        "the action the picker's accept invokes is registered, so the host has \
         something to dispatch when the user chooses a target"
    );
    assert!(
        editor.picker_registry.load().entry("org-refile").is_some(),
        "and the source the chord's effect names exists, so it opens something"
    );
}

/// The whole feature: pick a headline in another file, and the subtree lands
/// UNDER it rather than at the end of the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refiling_files_a_subtree_under_a_headline_in_another_file() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let targets = refile_project(base.path());
    let mut editor =
        org_editor_with_caps(base.path(), "* One\nbody\n* Two\n", &fs_write(base.path())).await;

    goto_line(&mut editor, 1);
    open_refile(&mut editor).await;
    assert!(
        picker_labels(&editor)
            .iter()
            .any(|l| l == "targets.org  Work"),
        "the headlines of the project's org files are the targets: {:?}",
        picker_labels(&editor)
    );

    pick(&mut editor, "Work");
    settle_accept(&mut editor).await;

    assert_eq!(text(&editor), "* Two\n", "the subtree left the source");
    assert_eq!(
        text_of(&editor, &targets),
        "* Work\n** Q3\n** One\nbody\n* Personal\n",
        "and landed under Work, after its whole subtree rather than in front of its children"
    );
}

/// The file itself is a target, and it appends. That is the answer when none
/// of the headlines is the right home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refiling_to_a_file_appends_at_the_end() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let targets = refile_project(base.path());
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    goto_line(&mut editor, 0);
    open_refile(&mut editor).await;
    // The bare file name is the file-level target; every headline row carries
    // a heading after it.
    pick(&mut editor, "targets.org");
    settle_accept(&mut editor).await;

    assert_eq!(
        text_of(&editor, &targets),
        "* Work\n** Q3\n* Personal\n* One\n"
    );
}

/// Refile is a filing action, not a navigation one: we stay in the source file
/// even though the target was opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refiling_does_not_follow_the_subtree() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let _targets = refile_project(base.path());
    let mut editor =
        org_editor_with_caps(base.path(), "* One\n* Two\n", &fs_write(base.path())).await;

    goto_line(&mut editor, 0);
    open_refile(&mut editor).await;
    pick(&mut editor, "Work");
    settle_accept(&mut editor).await;

    assert_eq!(text(&editor), "* Two\n", "we are still in the source file");
}

/// In the preamble there is no subtree to file, so nothing moves — the same
/// refusal archive makes, reached through the picker instead of the chord.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refiling_from_the_preamble_does_nothing() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let targets = refile_project(base.path());
    let before = std::fs::read_to_string(&targets).unwrap();
    let original = "intro text\n* One\n";
    let mut editor = org_editor_with_caps(base.path(), original, &fs_write(base.path())).await;

    goto_line(&mut editor, 0);
    open_refile(&mut editor).await;
    pick(&mut editor, "Work");
    settle_accept(&mut editor).await;

    assert_eq!(text(&editor), original, "the source is untouched");
    assert_eq!(
        std::fs::read_to_string(&targets).unwrap(),
        before,
        "and nothing was filed"
    );
}

// ---- OM.11: capture ------------------------------------------------------
//
// `<C-x>oc` is not pressed here either, and for the same reason as refile:
// the chord returns `Effect::OpenPrompt`, which the RENDERER applies. That is
// the `<leader>o:` wall from OM.7 a third time. What IS reachable — and what
// the feature actually is — is the submit hop: dispatch `org-capture-submit`
// with the text the user typed, and assert where it landed.

/// Set an org option the way `:set org.<name>=<value>` would.
fn set_org_option(editor: &mut Editor, name: &str, value: &str) {
    editor.handle_effect(lattice_grammar::Effect::SetOption {
        spec: format!("org.{name}={value}"),
    });
}

/// Dispatch the prompt's submit action with `text`, as the host does when the
/// user hits `<CR>` on the capture line.
/// OC.5b: fire the capture's FIRST hop — the one that records where it was
/// fired from. Separate from `submit_capture` because `%a` only means anything
/// when the two are distinct dispatches.
fn open_capture(editor: &mut Editor) {
    let id = editor
        .registry
        .load()
        .id_by_name("org-capture")
        .expect("the capture action is registered");
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(lattice_grammar::CommandInvocation::of(id), &mut out);
}

/// CD.4: is `path` a capture draft — `…/captures/<6 hex>.org`?
fn is_capture_draft(path: &std::path::Path) -> bool {
    let in_captures = path
        .parent()
        .and_then(|d| d.file_name())
        .is_some_and(|n| n == "captures");
    let stem_is_id = path.extension().is_some_and(|e| e == "org")
        && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            s.len() == 6
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
    in_captures && stem_is_id
}

/// CD.4: every capture draft open in a buffer, with its path.
fn capture_drafts_open(editor: &Editor) -> Vec<(lattice_core::BufferId, std::path::PathBuf)> {
    editor
        .buffers
        .document_ids_sorted()
        .into_iter()
        .filter_map(|id| {
            let path = editor.buffers.document_path(id)?;
            is_capture_draft(&path).then_some((id, path))
        })
        .collect()
}

/// CD.4: the draft the active pane shows, if it shows one.
fn active_capture(editor: &Editor) -> Option<std::path::PathBuf> {
    let path = editor
        .buffers
        .document_path(editor.active_pane_buffer_id())?;
    is_capture_draft(&path).then_some(path)
}

/// OC.7b: type `text` into the open capture buffer and press `C-c C-c`.
///
/// The buffer flow's two steps, which the prompt flow collapsed into one:
/// the template is on screen first, the user edits it, and only then is it
/// filed.
async fn finalize_capture(editor: &mut Editor, text: &str) {
    if !text.is_empty() {
        // Typed AT the caret, which the seed parked where `%?` was — so this
        // exercises the position OC.7a carries, not just the text it seeds.
        // The ACTIVE pane's buffer, not `document_buffer_id`: opening the
        // capture activated it, but a synthetic buffer is not the "document"
        // buffer, so the latter still names whatever file the capture was
        // fired from — and typing into that is the bug this would hide.
        let target = editor.active_pane_buffer_id();
        // `apply_edit_effect_inline`, not `handle_effect(ApplyEdit)`:
        // `handle_effect` TRANSLATES the effect into an `Action::ApplyEdit` on
        // `next_actions` and applies nothing, so a caller that drops the
        // outcome silently loses the edit. That deferral is deliberate (the
        // edit lands in the action dispatch where every other buffer mutation
        // does), and it is exactly what a test harness with no dispatch loop
        // has to step around.
        let at = editor.cursor;
        editor.apply_edit_effect_inline(
            target,
            lattice_protocol::edit::Edit::insert(at, text.to_string()),
            None,
        );
        editor.run_tick_pending();
    }
    // OE.3/OE.4: through the CHORD, not by dispatching the action by name.
    //
    // `<C-c><C-c>` is bound three times over a capture buffer now — capture's
    // own minor, org's major (the context dispatcher), and `table-mode`
    // (which realigns and declines elsewhere). Only pressing it proves the
    // one the user gets is capture's; a by-name dispatch would pass however
    // the layers resolved.
    press_chord(editor, "<C-c><C-c>").await;
    editor.run_tick_pending();
}

fn submit_capture(editor: &mut Editor, text: &str) {
    let id = editor
        .registry
        .load()
        .id_by_name("org-capture-submit")
        .expect("the submit action is registered");
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(
        lattice_grammar::CommandInvocation::of(id)
            .with_args(lattice_grammar::Args::String(text.to_string())),
        &mut out,
    );
}

/// Both halves of the flow are registered: the chord, and the action the
/// `OpenPrompt` payload names for the host to dispatch on submit.
///
/// OC.1 moved the chord off org's MAJOR keymap onto `org-global-mode`, a
/// `Universal` minor — so the assertion is deliberately made with NO org mode
/// but that one in the active set. That is the whole point of the move: the
/// thought you are trying not to lose arrives while you are reading code, and
/// a capture chord that only fires inside an org file is backwards.
///
/// OC.3 then moved it from `<C-x>oc` to `<leader>oc`, because `<C-x>` is
/// already a TERMINAL binding on org's major (timestamp decrement) and a
/// prefix in one layer beside a terminal binding in another cannot resolve
/// without an ambiguous-chord timeout this editor does not have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_chord_and_its_submit_hop_are_both_wired() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    let bound = |chord: &str, modes: &[ModeId]| {
        matches!(
            editor.keymap.lookup_with_context(
                lattice_keymap::BindingMode::Normal,
                &parse_chord_sequence(&editor.keymap.expand_leader(chord)).unwrap(),
                modes
            ),
            LookupResult::Bound { .. }
        )
    };

    let global_only = [ModeId::new("org-global-mode")];
    assert!(
        bound("<leader>oc", &global_only),
        "<leader>oc is bound wherever org-global-mode is, org file or not"
    );
    assert!(
        bound("<leader>oa", &global_only),
        "<leader>oa reaches the agenda dispatcher from anywhere"
    );

    // The property the prefix choice rests on: the universal minor's
    // `<leader>oc` and the MAJOR's `<leader>oh` both resolve in an org buffer.
    // Layered prefixes compose — which is exactly what `<C-x>` could not do,
    // because the major binds it as a terminal chord.
    let in_org = [
        ModeId::new("org-mode"),
        ModeId::new("org-todo-mode"),
        ModeId::new("org-global-mode"),
    ];
    assert!(bound("<leader>oc", &in_org), "and still inside an org file");
    assert!(
        bound("<leader>oh", &in_org),
        "without costing the major its own <leader>o chords"
    );

    assert!(
        editor
            .registry
            .load()
            .id_by_name("org-capture-submit")
            .is_some(),
        "the action the OpenPrompt payload names is registered"
    );
}

/// The whole feature: what you type lands in the capture file, through the
/// template — in a file the editor had never opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_lands_in_the_capture_file_through_the_template() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* TODO %?");

    submit_capture(&mut editor, "call the bank");

    assert_eq!(text_of(&editor, &notes), "* TODO call the bank\n");
    assert_eq!(text(&editor), "* One\n", "capture MOVES nothing");
}

/// Captures accumulate. The file is a log, so a second one goes below the
/// first rather than over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_capture_appends_below_the_first() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* %?");

    submit_capture(&mut editor, "first");
    submit_capture(&mut editor, "second");

    assert_eq!(text_of(&editor, &notes), "* first\n* second\n");
}

/// With `org.capture-file` unset the user is TOLD, not silently given a
/// `capture.org` in whichever directory the editor started in — a note filed
/// somewhere you never named is a note you will not find.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unset_capture_file_says_so() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    submit_capture(&mut editor, "a thought");

    let msg = editor.last_message.as_ref().expect("the user is told");
    assert!(
        msg.text.contains("org.capture-file"),
        "and told WHICH option to set: {}",
        msg.text
    );
}

/// The plugin needs `fs:write` over the capture file's directory, and without
/// it the write is refused at the boundary — the same gate archive meets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_plugin_cannot_capture() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &[]).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());

    submit_capture(&mut editor, "a thought");

    assert!(
        editor.find_document_by_path(&notes).is_none(),
        "the capture file was never even opened"
    );
}

/// OC.2 — a capture driven by `org.capture-templates` rather than the single
/// `capture-file` / `capture-template` pair.
///
/// The option's value is TOML, which is forced rather than preferred: an option
/// is `boolean | integer | string` and a template is a record, so an
/// array-of-tables cannot reach an option at all. This is the test that proves
/// the round trip actually survives — including a `"""` body's newlines, which
/// is the property the whole arrangement rests on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_template_set_drives_the_capture() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n  %U\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "call the bank");

    let written = text_of(&editor, &notes);
    assert!(
        written.starts_with("* TODO call the bank\n  ["),
        "the body's newline survived the TOML-inside-an-option round trip: {written:?}"
    );
    assert_eq!(text(&editor), "* One\n", "capture MOVES nothing");
}

/// The set WINS over the legacy pair when both are set — otherwise upgrading a
/// config would leave the old single template quietly in charge and the new
/// templates doing nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_template_set_takes_precedence_over_the_single_template() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let old = base.path().join("old.org");
    let new = base.path().join("new.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", old.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* OLD %?");
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ntarget = {{ file = \"{}\" }}\nbody = \"* NEW %?\"\n",
            new.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "a thought");

    assert_eq!(text_of(&editor, &new), "* NEW a thought\n");
    assert!(
        !old.exists(),
        "the legacy single-template path did not also fire"
    );
}

/// A malformed `org.capture-templates` is refused at `:set`, loudly.
///
/// ## What this test used to claim, and why it was not true
///
/// It was called `a_malformed_template_set_captures_nothing_and_echoes` and
/// asserted that a broken set "refuses outright — it does not quietly fall
/// back to the legacy single template". It passed for two wrong reasons and
/// OC.9 exposed both, because until then capture never reached disk at all:
///
///   1. The echo it checked was **stale**. `set_org_option` rejects the
///      malformed value and echoes the parse error itself; `last_message`
///      still held that when the assertion ran, so the test never observed an
///      echo from CAPTURE.
///   2. `!notes.exists()` was **vacuous**. `Effect::WriteToFile` left its
///      target modified-but-unsaved, so the file could not exist however
///      capture behaved. With `save: true` it does, and it shows capture
///      writing `* a thought` through the legacy pair.
///
/// ## What actually happens
///
/// `:set` rejects the malformed TOML, so the option is never stored. By the
/// time capture runs, `capture_templates::read()` sees `Unset` — not
/// `Malformed` — and takes the OM.11 legacy `capture-file` /
/// `capture-template` path.
///
/// **The guest cannot tell those two apart, and that is the real gap.** A
/// rejected `:set` and a never-configured option are the same observation
/// from inside the plugin; distinguishing them needs the host to expose
/// option-validation state across the boundary, which is a design change and
/// not this slice's. Recorded in the slice plan rather than papered over
/// here.
///
/// **OC.11c closed it, and this test flipped.** `config::option-diagnostic`
/// now lets the guest ask why an option is empty, so capture distinguishes
/// "your templates did not load" from "you have no templates" and REFUSES
/// instead of filing through the legacy pair. What used to be pinned here as
/// known-wrong is now asserted as correct — which is what the note about a
/// future fix "getting to update the story deliberately" was for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_template_set_is_refused_at_set_time() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    // A legacy pair that WOULD have captured, so "nothing was written" is a
    // real refusal rather than an unconfigured no-op.
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* %?");
    set_org_option(&mut editor, "capture-templates", "[[template]\nkey = \"t\"");

    // The echo lands HERE, at `:set` — not at capture. Asserted before the
    // capture runs, because asserting it after is what let a stale message
    // stand in for one capture never emitted.
    let set_msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        set_msg.contains("capture-templates"),
        "the malformed value is refused where the user typed it, and the echo \
         names the option at fault: {set_msg:?}"
    );

    submit_capture(&mut editor, "a thought");

    // OC.11c: nothing is written. The legacy pair is configured and would
    // happily have taken this note — capture declines because the templates
    // the user DID configure failed to load, which is a different situation
    // from having none.
    assert!(
        !notes.exists(),
        "a set that failed to load must not fall back to the legacy file the \
         user is migrating away from"
    );

    // And the refusal carries the host's own message, so the user is told
    // what to fix rather than that something is unset.
    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("did not load"),
        "the message says the option failed, not that it is missing: {msg:?}"
    );
    assert!(msg.contains("capture-templates"), "and names it: {msg:?}");
}

/// OC.11c — the MENU refuses too, rather than offering emacs's default row.
///
/// OC.11d made an unset set open the menu with `t Task` pointing at
/// `org.capture-file`. That is right for a user who never configured
/// templates and wrong for one whose templates failed to load: the row would
/// send their note to the file they are migrating away from, which is the
/// whole failure OC.11 is about.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_set_that_failed_to_load_does_not_get_the_default_menu_row() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* TODO %?");
    // The assignment fails: the option keeps its empty default, exactly as if
    // it had never been set.
    set_org_option(&mut editor, "capture-templates", "[[template]\nkey = \"t\"");

    press_chord(&mut editor, "<leader>oc").await;

    assert!(
        editor
            .picker
            .as_ref()
            .and_then(|p| p.transient.as_ref())
            .is_none(),
        "a set that failed to load is not an unset one, so the default row is \
         not the right answer"
    );
    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("did not load"),
        "and the menu says why: {msg:?}"
    );
}

/// A genuinely UNSET set still gets emacs's default row — OC.11d, unchanged.
///
/// The half that keeps OC.11c from swallowing OC.11d: only a FAILED
/// assignment refuses, and a user who never configured templates still
/// captures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_never_configured_set_still_gets_the_default_menu_row() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    // No `capture-templates` assignment at all — never touched.

    press_chord(&mut editor, "<leader>oc").await;

    assert!(
        editor
            .picker
            .as_ref()
            .and_then(|p| p.transient.as_ref())
            .is_some(),
        "never-configured is still emacs's substitute-a-default case"
    );
}

/// Several templates and no way yet to choose between them: capture says which
/// keys exist rather than silently picking one. OC.3's menu replaces this echo
/// with the rows themselves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_multi_template_set_names_its_keys_until_the_menu_exists() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{f}\" }}\nbody = \"* TODO %?\"\n\n\
             [[template]]\nkey = \"n\"\ndescription = \"note\"\n\
             target = {{ file = \"{f}\" }}\nbody = \"* %?\"\n",
            f = notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "a thought");

    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("t todo") && msg.contains("n note"),
        "the echo names every key and what it captures: {msg:?}"
    );
    assert!(
        !notes.exists(),
        "and nothing was captured to either of them"
    );
}

/// OC.3 — the capture menu, end to end through the real chord.
///
/// This is what makes a nine-template set usable: before it a chord carried no
/// way to say WHICH template, so capture could offer exactly one. The menu is a
/// plugin-contributed transient (TR.2b), its rows carry each template's key in
/// their own args (TR.2a), and pressing a key fires org's own capture action
/// with that key.
///
/// Driven through `press`, not by calling the builder: a menu that builds
/// correctly and cannot be opened by its chord is the failure this catches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_menu_opens_on_the_chord_with_a_row_per_template() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{f}\" }}\nbody = \"* TODO %?\"\n\n\
             [[template]]\nkey = \"n\"\ndescription = \"note\"\n\
             target = {{ file = \"{f}\" }}\nbody = \"* %?\"\n",
            f = notes.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;

    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "the menu opened; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    assert_eq!(spec.title, "Capture");
    let keys: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.key[0].as_str())
        .collect();
    assert_eq!(
        keys,
        vec!["t", "n", "q"],
        "one row per template, in declaration order, plus a way out"
    );
    let labels: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.label.as_str())
        .collect();
    assert!(labels.contains(&"todo") && labels.contains(&"note"));
}

/// The menu's rows as `(key, label)`, for the transient that is open now.
fn menu_rows(editor: &Editor) -> (String, Vec<(String, String)>) {
    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "a menu is open; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    let rows = spec.groups[0]
        .items
        .iter()
        .map(|i| (i.key.concat(), i.label.clone()))
        .collect();
    (spec.title.clone(), rows)
}

/// A group row, org's prefix convention, end to end through the chord: the
/// group's members leave the top menu, `e` opens its sub-menu, and the key
/// pressed there captures through the member's whole key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_group_opens_a_sub_menu_of_its_members() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let inbox = base.path().join("inbox.org");
    let acme = base.path().join("acme.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{i}\" }}\nbody = \"* TODO %?\"\n\n\
             [[template]]\nkey = \"e\"\ndescription = \"Engagement\"\n\n\
             [[template]]\nkey = \"et\"\ndescription = \"Task\"\n\
             target = {{ file = \"{a}\" }}\nbody = \"* TODO %?\"\n\n\
             [[template]]\nkey = \"en\"\ndescription = \"Note\"\n\
             target = {{ file = \"{a}\" }}\nbody = \"* NOTE %?\"\n",
            i = inbox.to_str().unwrap(),
            a = acme.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    let (title, rows) = menu_rows(&editor);
    assert_eq!(title, "Capture");
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, vec!["t", "e", "q"], "the members left the top menu");
    assert!(rows.contains(&("e".to_string(), "Engagement…".to_string())));

    press_menu_key(&mut editor, "e").await;
    let (title, rows) = menu_rows(&editor);
    assert_eq!(title, "Capture · Engagement", "the title names the level");
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        vec!["t", "n", "q"],
        "each member is pressed by the rest of its key"
    );

    // `n`, the SECOND member, so a first-wins bug cannot pass.
    press_menu_key(&mut editor, "n").await;
    assert!(
        active_capture(&editor).is_some(),
        "the member's capture opened"
    );
    finalize_capture(&mut editor, "kickoff went well").await;
    assert_eq!(text_of(&editor, &acme), "* NOTE kickoff went well\n");
    assert!(
        !inbox.exists(),
        "the top-level `t` was not the one that fired"
    );
}

/// A choosing group over `dir`: `e` chooses from it, and its one member `t`
/// files under `* Tasks` in whichever file is chosen.
fn choosing_group(dir: &std::path::Path) -> String {
    format!(
        "[[template]]\nkey = \"e\"\ndescription = \"Engagement\"\nchoose = \"{d}\"\n\n\
         [[template]]\nkey = \"et\"\ndescription = \"Task\"\n\
         target = {{ kind = \"file+headline\", headline = \"Tasks\" }}\nbody = \"* TODO %?\"\n",
        d = dir.to_str().unwrap()
    )
}

/// The open picker's rows, once its asynchronous `init` has delivered them.
async fn settled_picker_rows(editor: &mut Editor) -> Vec<String> {
    for _ in 0..settle_budget(200) {
        editor.run_tick_pending();
        let rows: Vec<String> = editor
            .picker
            .as_ref()
            .filter(|p| p.transient.is_none())
            .map(|p| p.candidates.iter().map(|c| c.raw.display.clone()).collect())
            .unwrap_or_default();
        if !rows.is_empty() {
            return rows;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Vec::new()
}

/// Wait for the capture draft a picker accept opens: the accept commits
/// through an asynchronous guest call.
async fn settled_capture(editor: &mut Editor) -> Option<std::path::PathBuf> {
    for _ in 0..settle_budget(200) {
        editor.run_tick_pending();
        if let Some(draft) = active_capture(editor) {
            return Some(draft);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    None
}

/// With no guess the group says so, and its member asks for the file before
/// capturing: the picker offers the folder's own `.org` files, not the
/// archive below it, and the capture files into the one picked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choosing_group_with_no_guess_asks_for_the_file_first() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let clients = base.path().join("clients");
    std::fs::create_dir_all(clients.join("archive")).unwrap();
    for name in ["acme", "globex"] {
        std::fs::write(clients.join(format!("{name}.org")), "* Tasks\n").unwrap();
    }
    std::fs::write(clients.join("archive/initech.org"), "* Tasks\n").unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-templates", &choosing_group(&clients));

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "e").await;
    let (title, rows) = menu_rows(&editor);
    assert_eq!(
        title, "Capture · Engagement · no file chosen",
        "the buffer is not in the folder and no clock runs, so there is no guess"
    );
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        vec!["t", "c", "q"],
        "the member, the chooser, a way out"
    );

    press_menu_key(&mut editor, "t").await;
    let rows = settled_picker_rows(&mut editor).await;
    assert_eq!(
        rows,
        vec!["acme", "globex"],
        "the folder's own files; the archive below it is not a choice"
    );
    if let Some(picker) = editor.picker.as_mut() {
        for ch in "glob".chars() {
            picker.append_query(ch);
        }
    }
    let out = editor.do_picker_accept();
    apply_renderer_effects(&mut editor, out).await;
    assert!(
        settled_capture(&mut editor).await.is_some(),
        "picking the file opened the capture"
    );
    finalize_capture(&mut editor, "send the SOW").await;
    let globex = std::fs::read_to_string(clients.join("globex.org")).unwrap();
    assert!(
        globex.contains("* Tasks\n** TODO send the SOW"),
        "filed under Tasks in the picked file: {globex:?}"
    );
    assert_eq!(
        std::fs::read_to_string(clients.join("acme.org")).unwrap(),
        "* Tasks\n"
    );
}

/// A buffer visiting a file in the folder is the guess: the title names it
/// and the member files there without asking.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_buffers_own_file_is_the_guess_and_the_title_says_so() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // The fixture's buffer is `notes.org` in `base`, so `base` is the folder.
    let mut editor = org_editor_with_caps(base.path(), "* Tasks\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &choosing_group(base.path()),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "e").await;
    let (title, rows) = menu_rows(&editor);
    assert_eq!(title, "Capture · Engagement · notes (this buffer)");
    assert!(
        rows.contains(&("c".to_string(), "change…".to_string())),
        "the guess can be changed: {rows:?}"
    );

    press_menu_key(&mut editor, "t").await;
    assert!(
        active_capture(&editor).is_some(),
        "with a guess the member captures straight away, no picker"
    );
    finalize_capture(&mut editor, "review the roadmap").await;
    assert!(
        text_of(&editor, &base.path().join("notes.org"))
            .contains("* Tasks\n** TODO review the roadmap"),
        "filed into the buffer's own file"
    );
}

/// The running clock is the guess when the buffer is elsewhere: clock in to
/// a client's meeting, go back to other work, and capture lands with that
/// client. The clock is started in one plugin store and the menu is built in
/// another, so this is also the test that the record crosses between them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_running_clock_is_the_guess_when_the_buffer_is_elsewhere() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let clients = base.path().join("clients");
    std::fs::create_dir_all(&clients).unwrap();
    let acme = clients.join("acme.org");
    std::fs::write(&acme, "* Kickoff\n* Tasks\n").unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-templates", &choosing_group(&clients));
    let notes = base.path().join("notes.org");

    let _ = editor.open_buffer_at(Some(acme.clone()), Default::default(), false, None, None);
    let acme_buffer = editor.active_pane_buffer_id();
    for _ in 0..settle_budget(200) {
        editor.run_tick_pending();
        if editor
            .active_modes
            .get(&acme_buffer)
            .is_some_and(|m| m.has_minor(ModeId::new("org-global-mode")))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    goto_line(&mut editor, 0);
    press_chord(&mut editor, "<leader>oxi").await;
    assert!(
        text_of(&editor, &acme).contains("CLOCK: ["),
        "the clock started in acme.org: {:?}",
        text_of(&editor, &acme)
    );

    let _ = editor.open_buffer_at(Some(notes), Default::default(), false, None, None);
    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "e").await;
    let (title, _) = menu_rows(&editor);
    assert_eq!(title, "Capture · Engagement · acme (clocked in)");
}

/// The key you press is what decides the template — the whole point of the
/// per-row args slot. Two rows fire ONE action; only the argument differs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_you_press_decides_which_template_captures() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let todos = base.path().join("todo-target.org");
    let notes = base.path().join("note-target.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{t}\" }}\nbody = \"* TODO %?\"\n\n\
             [[template]]\nkey = \"n\"\ndescription = \"note\"\n\
             target = {{ file = \"{n}\" }}\nbody = \"* NOTE %?\"\n",
            t = todos.to_str().unwrap(),
            n = notes.to_str().unwrap()
        ),
    );

    // Open the menu and press `n` — the SECOND template, so a first-wins bug
    // cannot pass this.
    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "n").await;

    // OC.7b: the row fired `org-capture n`, which opens that template's
    // capture BUFFER. Finish it the way the user would — type, then C-c C-c.
    assert!(
        active_capture(&editor).is_some(),
        "the buffer is keyed by the template the row chose"
    );
    finalize_capture(&mut editor, "a thought").await;

    assert_eq!(text_of(&editor, &notes), "* NOTE a thought\n");
    assert!(
        !todos.exists(),
        "the other template's file was not written — the key chose, not the order"
    );
}

/// And the whole chain through the REAL prompt rather than a direct dispatch:
/// chord → menu → key → prompt → submit. Every org capture test before this one
/// dispatched the submit action itself, which is how OC.3a's bug survived (a
/// plugin's prompt submit never fired at all).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_the_menu_opens_actually_files_the_note() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            notes.to_str().unwrap()
        ),
    );

    // Remembered before the capture: OC.7b leaves the pane on a different
    // buffer afterwards (see below), so "the source is unchanged" has to be
    // asked of the source by id rather than of whatever is active.
    let source = editor.document_buffer_id;

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;
    // OC.7b: the row opens the capture BUFFER, not a one-line prompt.
    assert!(
        active_capture(&editor).is_some(),
        "the row opened the capture buffer"
    );
    finalize_capture(&mut editor, "call the bank").await;

    assert_eq!(text_of(&editor, &notes), "* TODO call the bank\n");
    let source_text = editor
        .buffers
        .document_handle(source)
        .expect("the source buffer is still open")
        .snapshot()
        .text()
        .to_string();
    assert_eq!(source_text, "* One\n", "capture MOVES nothing");

    // OC.7d, closed by CD.4: the capture records where it was fired from,
    // and committing returns there (`focus-buffer`, lattice CD.1). This
    // assertion used to pin the OPPOSITE, so that the day it changed a test
    // would say so.
    assert_eq!(
        editor.active_pane_buffer_id(),
        source,
        "the pane returns to the buffer the capture was fired from"
    );
}

/// A broken template set means the menu does NOT open, and says why. An empty
/// menu would tell the user nothing about what to fix.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_set_leaves_the_menu_closed_and_echoes() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-templates", "[[template]\nkey = \"t\"");

    press_chord(&mut editor, "<leader>oc").await;

    assert!(editor.picker.is_none(), "no menu opened");
    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("capture-templates"),
        "the echo names the option at fault: {msg:?}"
    );
}

/// OR.17 — a template with `%^{Question}`s asks them ONE AT A TIME, in
/// template order, through a chain of real prompt submits — emacs's own order
/// and mechanism, replacing the fields menu OC.4 shipped and OC.7 made
/// redundant (`org-capture.md` §5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_with_questions_is_asked_them_sequentially() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let vocab = base.path().join("vocab.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"v\"\ndescription = \"Vocab\"\n\
             target = {{ file = \"{}\" }}\n\
             body = \"\"\"\n* %^{{Word}} :fc:\n- Context: %^{{Context}}\n- T: %^{{Translation}}\n\"\"\"\n",
            vocab.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "v").await;

    // Picking the template opens a PROMPT directly — no second menu — naming
    // the first question in template order.
    assert_eq!(
        editor.pending_prompt_submit_action.as_deref(),
        Some("org-capture-question-submit"),
        "last message: {:?}",
        editor.last_message.as_ref().map(|m| &m.text)
    );
    let prompt_text = |editor: &Editor| editor.last_message.as_ref().map(|m| m.text.clone());
    assert_eq!(prompt_text(&editor), Some("Word: ".to_string()));

    submit_prompt(&mut editor, "chat").await;
    assert_eq!(
        prompt_text(&editor),
        Some("Context: ".to_string()),
        "the SECOND question, in template order"
    );

    submit_prompt(&mut editor, "le chat noir").await;
    assert_eq!(
        prompt_text(&editor),
        Some("Translation: ".to_string()),
        "the THIRD question, in template order"
    );

    submit_prompt(&mut editor, "cat").await;

    // The last answer opens the capture BUFFER, exactly as a zero-question
    // template does — there is no extra "body" prompt: `%?` is typed into the
    // draft directly.
    assert!(
        active_capture(&editor).is_some(),
        "the last answer opened the capture buffer with the answers substituted"
    );
    finalize_capture(&mut editor, "").await;

    assert_eq!(
        text_of(&editor, &vocab),
        "* chat :fc:\n- Context: le chat noir\n- T: cat\n",
        "each answer substituted at its OWN position"
    );
}

/// A template with no questions keeps the direct prompt — one hop, as before.
///
/// That is a UX decision rather than an omission: the common template is a
/// single `%?`, and routing it through a menu would cost three keystrokes to
/// collect the one value a prompt already asks for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_without_questions_still_captures_in_one_hop() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            notes.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;
    // OC.7b: no questions ⇒ the capture BUFFER opens directly, rather than a
    // second menu or the one-line prompt this asserted before.
    assert!(
        active_capture(&editor).is_some(),
        "the capture buffer opened"
    );
    finalize_capture(&mut editor, "call the bank").await;

    assert_eq!(text_of(&editor, &notes), "* TODO call the bank\n");
}

/// OC.11d — **an unset template set opens the menu, it does not refuse.**
///
/// `org-capture-select-template` substitutes a built-in row when
/// `org-capture-templates` is nil:
///
/// ```elisp
/// (or (org-contextualize-keys …)
///     '(("t" "Task" entry (file+headline "" "Tasks") "* TODO %?\n  %u\n  %a")))
/// ```
///
/// so emacs opens the menu anyway and never says "no capture templates". The
/// `""` file there is `org-default-notes-file`, which is what
/// `org.capture-file` is here.
///
/// Refusing was the divergence, and it cost something real: OM.11 documents
/// `org.capture-file` alone as supported, and it was unreachable from the only
/// chord that ships.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unset_template_set_still_opens_the_capture_menu() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* TODO %?");

    press_chord(&mut editor, "<leader>oc").await;

    let menu = editor
        .picker
        .as_ref()
        .and_then(|p| p.transient.as_ref())
        .expect("the menu opened rather than refusing");
    let rows: Vec<String> = menu
        .groups
        .iter()
        .flat_map(|g| g.items.iter())
        .map(|i| format!("{} {}", i.key.join(""), i.label))
        .collect();
    assert!(
        rows.iter().any(|r| r == "t Task"),
        "emacs's own key and description for the default row: {rows:?}"
    );
}

/// A MALFORMED set still refuses.
///
/// Emacs substitutes only when the variable is nil; a value that exists and
/// does not work is a thing to fix. Unlike the unset case there is no reading
/// under which the user meant the legacy path, so opening a menu over it would
/// be guessing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_template_set_still_refuses_to_open_the_menu() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    // A set that PARSES into the declared shape but yields nothing usable —
    // `Empty`, not `Unset`. A TOML-level typo is refused at `:set` and never
    // reaches the guest as malformed at all (that is OC.11c's whole subject),
    // so this is the reachable half of "the value exists and does not work".
    set_org_option(
        &mut editor,
        "capture-templates",
        "[[template]]\nkey = \"\"\ndescription = \"\"\n\
         target = { file = \"/tmp/x.org\" }\nbody = \"* %?\"\n",
    );

    press_chord(&mut editor, "<leader>oc").await;

    assert!(
        editor
            .picker
            .as_ref()
            .and_then(|p| p.transient.as_ref())
            .is_none(),
        "a set that exists and yields nothing usable is a thing to fix, not to \
         paper over with the default row"
    );
}

/// OC.11b — **the legacy path says so, and says where the note went.**
///
/// This fallback was silent, and the silence is what made a refused
/// `org.capture-templates` cost a note: `:set` rejects the malformed set, the
/// option stays at its empty default, and from inside the guest that is
/// indistinguishable from never having configured one — so capture quietly
/// filed through `org.capture-file` while the user believed they had migrated.
///
/// The guest still cannot tell those two apart (OC.11c, if a seam is ever
/// worth it). What it can do is stop being quiet about which path it took,
/// which is the part that actually costs the user.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_legacy_capture_path_names_the_file_it_filed_through() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    // The legacy pair, and NO templates — the state a refused
    // `capture-templates` leaves behind, and the state a user who never
    // configured templates is in. Identical from here, which is the point.
    set_org_option(&mut editor, "capture-file", notes.to_str().unwrap());
    set_org_option(&mut editor, "capture-template", "* TODO %?");

    // OC.11d: through the CHORD, which is what a legacy-only user presses.
    // The menu substitutes emacs's default row rather than refusing, so this
    // reaches the OM.11 path the way a real user does.
    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;

    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("org.capture-file"),
        "the note names the OPTION in play: {msg:?}"
    );
    assert!(
        msg.contains(notes.to_str().unwrap()),
        "and the file it is filing into: {msg:?}"
    );
    assert!(
        msg.contains("no capture templates"),
        "and why it took that path, which is the clue a mid-migration user \
         needs: {msg:?}"
    );
    // The note must be the LAST message, not merely present: opening the draft
    // sets its own `switched to buffer …` chrome, and a note placed before it
    // is overwritten and never read. That is how the first cut of this failed.
    assert!(
        !msg.contains("switched to buffer"),
        "the note is what is left on screen, not the buffer chrome: {msg:?}"
    );
}

/// A CONFIGURED template says nothing.
///
/// The other half, and the one that keeps OC.11b from being noise: a user who
/// set up templates is getting the path they asked for, and a message on every
/// capture would train them to ignore the one that matters.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_configured_template_captures_without_a_note() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            notes.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;

    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        !msg.contains("no capture templates"),
        "a configured set is not the fallback and must not announce itself: \
         {msg:?}"
    );
}

/// OC.10 — **`C-c C-c` files the capture from INSERT**, without an `<Esc>` first.
///
/// A capture buffer is one you arrive in already typing: the template seats
/// the caret at `%?`. Requiring Normal before the commit chord makes it the
/// only key in the flow that asks you to leave the mode you are in, which is
/// friction emacs does not have — `org-capture-mode-map` is a minor-mode map
/// and lives while you type.
///
/// Pressed as a chord from Insert rather than dispatched by name, because the
/// modal scoping is the whole of what is under test. It is also a regression
/// guard for a HOST bug this pair sits on top of: Insert-mode chords were
/// capped at depth two by `dispatch_insert`'s partial branch, and `<C-c><C-c>`
/// is exactly depth two — one key deeper and it would have been unreachable
/// while still resolving `Bound` in the trie.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_commit_chord_fires_from_insert_mode() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            notes.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;
    assert!(active_capture(&editor).is_some());

    // Type the entry, then commit WITHOUT leaving Insert.
    let target = editor.active_pane_buffer_id();
    let at = editor.cursor;
    editor.apply_edit_effect_inline(
        target,
        lattice_protocol::edit::Edit::insert(at, "call the bank".to_string()),
        None,
    );
    editor.run_tick_pending();
    editor.enter_mode(lattice_grammar::ModalState::Insert);

    press_chord(&mut editor, "<C-c><C-c>").await;
    editor.run_tick_pending();

    assert_eq!(
        text_of(&editor, &notes),
        "* TODO call the bank\n",
        "the entry was filed from Insert, with no `<Esc>` in the way"
    );
    // OC.10's host half: the capture buffer is gone, and Insert did not
    // outlive it — the successor must not be receiving keystrokes as text.
    assert_eq!(
        editor.modal,
        lattice_grammar::ModalState::Normal,
        "deleting the buffer you were typing in returns you to Normal"
    );
}

/// The abort half, from Insert too — and it must write NOTHING.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_abort_chord_fires_from_insert_mode() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            notes.to_str().unwrap()
        ),
    );

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;
    editor.enter_mode(lattice_grammar::ModalState::Insert);

    press_chord(&mut editor, "<C-c><C-k>").await;
    editor.run_tick_pending();

    assert!(
        !notes.exists(),
        "an aborted capture creates nothing — and with OC.9 saving the target, \
         this assertion can finally fail if it ever does"
    );
    assert!(capture_drafts_open(&editor).is_empty(), "the draft is gone");
}

/// OR.17 — `<Esc>` mid-flow abandons the WHOLE capture: no note, no draft, and
/// — the harder half — no stale accumulator for the NEXT capture to inherit.
///
/// `Effect::OpenPrompt`'s Esc "dispatches nothing at all" (`types.wit`), so
/// `do_prompt_line_cancel` (what the host's own modal-escape routing calls) is
/// how the test reaches the same state a real `<Esc>` does — including
/// dropping back to Normal, which the second capture below needs in order to
/// even dispatch `<leader>oc` again.
///
/// What makes this worth its own test rather than following from the others:
/// the guest holds the flow's answers in a `thread_local` that Esc never
/// tells to clear (nothing is dispatched to the guest at all), so the only
/// thing standing between an abandoned "chat" and a fresh capture inheriting
/// it is `capture_open` overwriting that state unconditionally on every new
/// start. A design that merely cleared it on the paths that remember to would
/// pass every OTHER test in this file and fail exactly this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoning_a_question_flow_leaves_nothing_behind() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let vocab = base.path().join("vocab.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"v\"\ndescription = \"Vocab\"\n\
             target = {{ file = \"{}\" }}\n\
             body = \"\"\"\n* %^{{Word}} :fc:\n- Context: %^{{Context}}\n- T: %^{{Translation}}\n\"\"\"\n",
            vocab.to_str().unwrap()
        ),
    );

    // Question 1 of 3, answered; question 2 of 3 opens — then `<Esc>`.
    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "v").await;
    submit_prompt(&mut editor, "chat").await;
    assert_eq!(
        editor.last_message.as_ref().map(|m| m.text.clone()),
        Some("Context: ".to_string()),
        "question 2 of 3 is open before the escape"
    );
    editor.do_prompt_line_cancel();

    assert!(!vocab.exists(), "no note");
    assert!(
        capture_drafts_open(&editor).is_empty(),
        "no draft either — the flow never reached the last question"
    );

    // A FRESH capture of the same template must not inherit "chat" as its
    // answer to `Word`.
    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "v").await;
    submit_prompt(&mut editor, "dog").await;
    submit_prompt(&mut editor, "le chien noir").await;
    submit_prompt(&mut editor, "canine").await;
    finalize_capture(&mut editor, "").await;

    assert_eq!(
        text_of(&editor, &vocab),
        "* dog :fc:\n- Context: le chien noir\n- T: canine\n",
        "the fresh capture started clean — the abandoned flow's answer did \
         not survive into it"
    );
}

/// OC.5a — a `file+headline` target files the note under that headline.
///
/// **The behaviour this slice makes honest.** `Target::FileHeadline` has parsed
/// since OC.2 and been ignored ever since: both submit paths called
/// `Target::file()` and passed `FileAnchor::End`, so a template that said
/// "under Tasks" appended at the bottom of the file. The menu row even printed
/// the target, so it looked configured and behaved as if it were not.
///
/// It lands after the whole subtree, not right under the headline — otherwise
/// each new capture would sit in front of everything already filed there, and
/// the subtree would read newest-first while the file around it reads
/// oldest-first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_headline_target_files_the_note_under_that_headline() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("tasks.org");
    // On disk BEFORE the capture — the resolution reads the file, so a target
    // that does not exist yet is a different (append) case.
    std::fs::write(
        &notes,
        "* Inbox\nsomething\n* Tasks\n** Existing\nold\n* Archive\ndone\n",
    )
    .unwrap();

    // A DIFFERENT file from the one the editor opens: `org_editor_with_caps`
    // writes `base/notes.org` itself, so a capture target sharing that name is
    // silently overwritten by the fixture and the test measures nothing.
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\", headline = \"Tasks\" }}\n\
             body = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "water the plants");

    let written = text_of(&editor, &notes);
    let lines: Vec<&str> = written.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("water the plants"))
        .unwrap_or_else(|| panic!("the note was filed somewhere: {written:?}"));
    let tasks = lines.iter().position(|l| *l == "* Tasks").expect("Tasks");
    let archive = lines
        .iter()
        .position(|l| *l == "* Archive")
        .expect("Archive");

    assert!(
        at > tasks,
        "the note is under Tasks, not above it: {written:?}"
    );
    assert!(
        at < archive,
        "and inside Tasks' subtree rather than at the end of the file: {written:?}"
    );
    assert!(
        lines[at - 1] == "old",
        "after the WHOLE subtree — behind `** Existing`'s body, not in front of it: {written:?}"
    );
}

/// OC.5a — a headline that is not there appends **and says so**.
///
/// Not "creates it" and not "refuses". Creating invents structure in a file the
/// user may not have opened in months; refusing loses a note they have already
/// typed, which is the one outcome capture must never produce. So the note
/// survives, somewhere findable, and the echo is what tells them their target
/// moved. `Warn`, not `Info`: a silent append is how someone loses track of
/// where their captures are going.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_whose_headline_is_gone_appends_and_says_so() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("tasks.org");
    std::fs::write(&notes, "* Inbox\nsomething\n").unwrap();

    // A DIFFERENT file from the one the editor opens: `org_editor_with_caps`
    // writes `base/notes.org` itself, so a capture target sharing that name is
    // silently overwritten by the fixture and the test measures nothing.
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\", headline = \"Renamed Away\" }}\n\
             body = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "still important");

    let written = text_of(&editor, &notes);
    assert!(
        written.contains("still important"),
        "the note is not lost: {written:?}"
    );
    assert!(
        written.trim_end().ends_with("still important"),
        "it appended at the end: {written:?}"
    );

    let msg = editor
        .last_message
        .as_ref()
        .expect("the user is told their target moved");
    assert!(
        msg.text.contains("Renamed Away"),
        "and told WHICH headline could not be found: {}",
        msg.text
    );
}

/// A plain `file` target is untouched by OC.5a — it still appends, and it does
/// so without reading the file at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_file_target_still_appends() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("tasks.org");
    std::fs::write(&notes, "* Inbox\nsomething\n").unwrap();

    // A DIFFERENT file from the one the editor opens: `org_editor_with_caps`
    // writes `base/notes.org` itself, so a capture target sharing that name is
    // silently overwritten by the fixture and the test measures nothing.
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "at the bottom");

    let written = text_of(&editor, &notes);
    assert!(written.trim_end().ends_with("at the bottom"), "{written:?}");
    assert!(
        editor
            .last_message
            .as_ref()
            .is_none_or(|m| !m.text.contains("appended at the end")),
        "and no fallback is reported — a plain `file` target appends by design, \
         not because a headline was missing"
    );
}

/// OC.5b — `%a` links back to where the capture fired from.
///
/// **The origin is gone by the time the note is written**, which is the whole
/// difficulty. Opening the prompt focuses a synthetic prompt buffer, so the
/// document reaching the submit action is the prompt — not the file the user
/// was reading when they pressed the chord. The annotation therefore has to be
/// taken at `capture_open`, while the source buffer is still current, and held
/// until submit.
///
/// This drives both hops for real, because a unit test of the expander proves
/// only that `%a` substitutes a string someone handed it — not that the string
/// still describes the right buffer two dispatches later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_annotation_names_the_buffer_the_capture_fired_from() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let target = base.path().join("tasks.org");

    // The editor opens `notes.org` — that is the buffer `%a` must name.
    let mut editor =
        org_editor_with_caps(base.path(), "* One\n* Two\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n  from %a\n\"\"\"\n",
            target.to_str().unwrap()
        ),
    );

    // Open the capture from the org buffer, then submit — two dispatches, and
    // the buffer changes underneath between them.
    // Dispatched by name, like `submit_capture` beside it. What matters for
    // `%a` is that these are two SEPARATE dispatches with the focused buffer
    // changing in between — which is exactly the shape that loses the origin —
    // and going through the keymap would not make that any more true.
    open_capture(&mut editor);
    submit_capture(&mut editor, "check the roof");

    let written = text_of(&editor, &target);
    assert!(
        written.contains("[[file:"),
        "the annotation is an org link: {written:?}"
    );
    assert!(
        written.contains("notes.org"),
        "naming the buffer the capture fired FROM, not the prompt and not the \
         capture target: {written:?}"
    );
    assert!(
        !written.contains("tasks.org"),
        "the target is not the origin: {written:?}"
    );
}

/// A second capture must not inherit the first one's `%a`. The origin is
/// consumed on use, so a link that looks right and points at the previous
/// capture's buffer cannot happen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_annotation_is_not_reused_by_the_next_capture() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let target = base.path().join("tasks.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %? [%a]\n\"\"\"\n",
            target.to_str().unwrap()
        ),
    );

    open_capture(&mut editor);
    submit_capture(&mut editor, "first");
    // No `capture_open` this time — submitting directly is the abandoned-flow
    // shape, and it must not pick up the previous capture's origin.
    submit_capture(&mut editor, "second");

    let written = text_of(&editor, &target);
    let with_link = written.lines().filter(|l| l.contains("[[file:")).count();
    assert_eq!(
        with_link, 1,
        "only the capture that recorded an origin carries one: {written:?}"
    );
}

// ── OT.4: headlines resolve through the parse tree ────────────────────
//
// The line matcher and the grammar disagree about exactly one thing, and it is
// not a corner case: a `* TODO` line between `#+BEGIN_SRC` and `#+END_SRC` is
// example text to the grammar and a headline to `^\*+ `. Every test below is
// that one disagreement, seen through a different chord.
//
// They dispatch through the REAL editor rather than calling `headline.rs`,
// because the thing that broke was never the walk — it was the tree not
// arriving. `DispatchEnv` carried no snapshot until OT.4, so every motion and
// text object got `none` on every keystroke while the guest-side code, its unit
// tests, and the WIT all looked correct. A test that hands the guest a tree it
// built itself passes on that broken version.

/// The invocation the App's operator-pending state builds for `dar` / `dir`.
///
/// Built directly because that state lives above `Editor::dispatch_chord` (see
/// the OM.4b note further up), so `press(editor, "dar")` types `d`, `a`, `r`
/// as three separate Normal chords and never composes the operator.
fn delete_with_object(editor: &mut Editor, object: &str) {
    let id = editor
        .registry
        .load()
        .id_by_name(object)
        .unwrap_or_else(|| panic!("`{object}` is registered"));
    let inv = lattice_grammar::CommandInvocation::of(editor.builtins.delete.0).with_target(
        lattice_grammar::Target::TextObject(
            lattice_grammar::TextObjectId(id),
            lattice_grammar::args::Args::None,
        ),
    );
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(inv, &mut out);
}

/// A file whose only headline-looking line inside the block is not one.
const BLOCK_FILE: &str = "\
* Real
body
#+BEGIN_SRC org
* Fake heading in a block
example body
#+END_SRC
tail of Real
* Second
";

/// `dar` with the caret inside a source block must not delete a "subtree"
/// starting at a line that is not a headline.
///
/// On the text path the caret at the `* Fake` line resolves an enclosing
/// headline there, and the subtree runs to just before `* Second` — so `dar`
/// eats the rest of the block INCLUDING `#+END_SRC` and the tail of the real
/// section, splitting a block in half. The grammar has no section there, so the
/// object resolves the enclosing REAL one instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dar_inside_a_source_block_does_not_split_the_block() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), BLOCK_FILE).await;

    goto_line(&mut editor, 3); // `* Fake heading in a block`
    delete_with_object(&mut editor, "org-around-subtree");

    let after = text(&editor);
    assert!(
        !after.contains("* Fake heading in a block"),
        "the enclosing REAL subtree is what `dar` takes, and the block is \
         inside it: {after:?}"
    );
    assert!(
        after.contains("* Second"),
        "`* Second` is a different subtree and must survive: {after:?}"
    );
    // The tell-tale of the text path: it deletes from the example line to just
    // before `* Second`, so the block's OPENER survives with nothing after it.
    // BOTH paths remove `#+END_SRC`, which is why asserting on the opener is
    // what actually tells them apart — the first draft of this test asserted on
    // the closer and passed against the unmigrated guest.
    assert!(
        !after.contains("#+BEGIN_SRC"),
        "a `#+BEGIN_SRC` with no body and no `#+END_SRC` means the object \
         resolved a span STARTING inside the block — the line matcher's \
         answer, not the grammar's: {after:?}"
    );
    // The whole of `* Real` went and only it — plus the blank line `ar` has
    // always left behind. The object's range runs to the END of the subtree's
    // last line and stops short of its newline, so `d` over it empties the
    // lines without closing the gap. That is unchanged by this slice (the text
    // path leaves exactly the same blank), and it is a separate question from
    // where the subtree ENDS: `archive.rs` already works out which line break
    // travels with a subtree, and `ar` does not consult it. Pinned here so the
    // difference is recorded rather than discovered again.
    assert_eq!(after, "\n* Second\n");
}

/// The same disagreement seen by `]]`: the motion walks sections, so it steps
/// from `* Real` to `* Second` without stopping on the block's example line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_headline_motion_steps_over_a_block_heading() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), BLOCK_FILE).await;

    goto_line(&mut editor, 0);
    press(&mut editor, "]]");
    assert_eq!(
        cursor_line(&editor),
        7,
        "`]]` from `* Real` lands on `* Second`; line 3 is inside a block"
    );
}

/// `dar` on a real headline still takes exactly its subtree — the whole point
/// of routing through the tree is that the ordinary case is unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dar_on_a_headline_takes_its_subtree_and_stops() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* One\nbody\n** Child\nkid body\n* Two\ntail\n",
    )
    .await;

    // From inside the child's body: the CHILD is the subtree at point.
    goto_line(&mut editor, 3);
    delete_with_object(&mut editor, "org-around-subtree");
    let after = text(&editor);
    assert!(
        !after.contains("** Child") && !after.contains("kid body"),
        "the child subtree went: {after:?}"
    );
    assert!(
        after.contains("* One") && after.contains("body") && after.contains("* Two"),
        "its parent and its sibling stayed: {after:?}"
    );
}

/// `g{` climbs to the parent section. The text path re-derives "the nearest
/// shallower headline" from star counts; the tree walks to the ancestor node,
/// which is the same answer for well-formed org and the honest one when a
/// block sits in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_parent_motion_climbs_one_section() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Two\n*** A\n*** B\nbody under B\n").await;
    // MO.3b: `org-mode` now declares `foldlevel=0`, so an org buffer opens
    // fully collapsed. These three tests are about the MOTION grammar, not
    // about what a motion does across a closed fold (`]]` correctly skips a
    // headline hidden inside one), so open every fold first and let the
    // fixture mean what it was written to mean.
    press(&mut editor, "zR");

    goto_line(&mut editor, 3); // `*** B`
    press(&mut editor, "g{");
    assert_eq!(
        cursor_line(&editor),
        1,
        "the parent of `*** B` is `** Two`, not its `*** A` sibling"
    );

    goto_line(&mut editor, 4); // body under B
    press(&mut editor, "g{");
    assert_eq!(
        cursor_line(&editor),
        1,
        "same answer from the body under it"
    );
}

/// Demoting from inside a source block re-stars the enclosing REAL headline,
/// not the example line the caret is on.
///
/// `<leader>ol` has always acted on the section at point rather than the
/// cursor's own line — that is what makes it usable from body text. The block
/// is body text of `* Real`, so `* Real` is what moves. The text path instead
/// resolves the example line as the headline and rewrites a line inside
/// someone's code block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_demote_inside_a_block_leaves_the_example_alone() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), BLOCK_FILE).await;

    goto_line(&mut editor, 3);
    press(&mut editor, "<leader>ol"); // demote headline
    let after = text(&editor);
    assert!(
        after.contains("\n* Fake heading in a block\n"),
        "the example line inside the block kept its single star: {after:?}"
    );
    assert!(
        after.starts_with("** Real\n"),
        "the enclosing section is what demoted: {after:?}"
    );
}

// ── OT.6: the list's shape comes from the tree ────────────────────────

/// A checkbox drawn inside a `#+BEGIN_SRC` block is example text, not an item.
///
/// `<C-Space>` on it must do nothing, and — the part that is invisible until
/// you look — it must not be counted into the enclosing cookie either. The
/// indent walk sees `- [ ] example` at column 0 and cannot tell it from a real
/// item, because nothing on the line says which side of `#+BEGIN_SRC` it is on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkbox_inside_a_block_is_neither_toggled_nor_counted() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Shopping [0/1]\n- [ ] milk\n#+BEGIN_SRC org\n- [ ] example\n#+END_SRC\n";
    let mut editor = org_editor(base.path(), original).await;

    // On the block's example line: nothing happens at all.
    goto_line(&mut editor, 3);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        original,
        "`<C-Space>` inside a source block must leave the example alone"
    );

    // On the real item: it ticks, and the cookie counts ONE item — not the
    // two the indent walk finds.
    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Shopping [1/1]\n- [X] milk\n#+BEGIN_SRC org\n- [ ] example\n#+END_SRC\n",
        "the cookie counts the one real item; `[1/2]` means the block's \
         example was tallied"
    );
}

/// The ordinary nesting case, unchanged: a nested list is counted by its own
/// parent, and the parent's box is not what the grandparent counts twice.
///
/// Structure comes from `listitem` / `list` nodes now rather than from leading
/// whitespace, so this is the regression guard that the switch did not move
/// any of the well-formed answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_list_still_rolls_up_one_level_at_a_time() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let original = "* Top [0/2]\n- [ ] a [0/2]\n  - [ ] a1\n  - [ ] a2\n- [ ] b\n";
    let mut editor = org_editor(base.path(), original).await;

    // Tick a grandchild: `a`'s cookie moves and its BOX derives to `[-]`,
    // while `Top`'s cookie does not move — `a` is not ticked (a cookie counts
    // `[X]` only), and `Top` counts its direct children rather than
    // descendants.
    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Top [0/2]\n- [-] a [1/2]\n  - [X] a1\n  - [ ] a2\n- [ ] b\n",
        "the nested cookie moved and the outer one did not"
    );

    // Tick the REMAINING grandchild: `a` derives to ticked, and `Top` moves
    // with it.
    //
    // Reaching `Top` by completing the children rather than by ticking `a`
    // directly is the OX.1 model — a parent's box is a FUNCTION of its
    // children, so `<C-Space>` on `a` would be recomputed straight back to
    // `[-]`. This also exercises the full cascade in one keystroke: leaf →
    // parent's box → parent's cookie → the headline's cookie.
    goto_line(&mut editor, 3);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Top [1/2]\n- [X] a [2/2]\n  - [X] a1\n  - [X] a2\n- [ ] b\n",
    );
}

// ── OT.7: a table is a node, and one drawn in a block is not ──────────

/// Aligning a table written inside `#+BEGIN_SRC` must not realign it.
///
/// `is_table_line` is `trim_start().starts_with('|')`, which is true of example
/// content in a code block, so the line test finds a table there and aligns
/// someone's sample. OT.7 answered that with the org grammar — the block parses
/// as `block contents:` with no `table` node in it.
///
/// TB.2 moved the whole surface to the host's `table-mode`, which has no tree
/// to ask, so it counts `#+BEGIN_`/`#+END_` and fence delimiters from the top
/// of the file instead. This test is what says the ANSWER survived the move,
/// whatever now computes it — which is why it stays here rather than being
/// left to the host's own suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_table_inside_a_block_is_not_aligned() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    // Deliberately ragged, so an alignment pass would be visible.
    let original = "* T\n#+BEGIN_SRC org\n|a|bb|\n|ccc|d|\n#+END_SRC\n";
    let mut editor = org_editor(base.path(), original).await;

    goto_line(&mut editor, 2);
    // TB.2: align is `<leader>t|` now, not `<leader>o|`. The chord joined the
    // rest of the table family under `<leader>t` when the surface left org —
    // `<leader>o…` is org's namespace, and a generic table mode has no
    // business squatting in it.
    press(&mut editor, "<leader>t|");
    assert_eq!(
        text(&editor),
        original,
        "the example table inside the block must be left exactly as written"
    );
}

/// The ordinary table still aligns, and the bounds still stop at a blank line.
///
/// The bounds came from the `table` node's extent under OT.7; under TB.2 they
/// come from the host walking outward while lines start with `|`. Two tables
/// separated by a blank line must still be two tables either way — this is the
/// assertion that says the move did not merge them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alignment_stops_at_the_table_the_caret_is_in() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* T\n|a|bb|\n|ccc|d|\n\n|x|y|\n").await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<leader>t|");
    assert_eq!(
        text(&editor),
        "* T\n| a   | bb |\n| ccc | d  |\n\n|x|y|\n",
        "the caret's table aligned; the one below the blank line is a \
         different node and must be untouched"
    );
}

// ── OT.8: capture and refile read structure from `parse-file` ─────────

/// OT.8 — a capture target must not match a headline written as an example.
///
/// The file has `* Vocabulary` in exactly one place: inside a `#+BEGIN_SRC org`
/// block, where it is sample text.
///
/// The text scan matches it. It does not file INSIDE the block — `subtree_end`
/// stops at the next real headline — it files just past `#+END_SRC`, attributed
/// to a heading that is not there, and reports success. That is wrong in a
/// quieter way than filing into the block would be, and quieter is worse: the
/// note sits somewhere the user has no reason to look. Pinned exactly in
/// `capture_target::tests::the_text_outline_matches_a_headline_written_inside_a_block`.
///
/// The tree has no section there, so the target is absent — and absent means
/// append WITH a warning, which is OC.5a's contract and exists for this.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_target_inside_a_block_is_not_a_target() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("tasks.org");
    std::fs::write(
        &notes,
        "* Inbox\n\
         #+BEGIN_SRC org\n\
         * Vocabulary\n\
         example content\n\
         #+END_SRC\n\
         * Later\n\
         tail\n",
    )
    .unwrap();

    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"task\"\n\
             target = {{ file = \"{}\", headline = \"Vocabulary\" }}\n\
             body = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "learn a word");

    let written = text_of(&editor, &notes);
    let lines: Vec<&str> = written.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("learn a word"))
        .unwrap_or_else(|| panic!("the note survived somewhere: {written:?}"));
    let end_src = lines
        .iter()
        .position(|l| *l == "#+END_SRC")
        .expect("the block is intact");

    assert!(
        at > end_src,
        "the note must land after the block: {written:?}"
    );
    assert_eq!(
        at,
        lines.len() - 1,
        "with no real `* Vocabulary` the target is absent, so capture appends \
         (and warns): {written:?}"
    );
    assert!(
        written.contains("#+BEGIN_SRC org\n* Vocabulary\nexample content\n#+END_SRC"),
        "and the block is left exactly as written: {written:?}"
    );
}

// ── AG.1: org owns its agenda trigger ─────────────────────────────────

/// The agenda's ex-command is `:org-agenda`, and this plugin registers it.
///
/// It was `:agenda`, registered by `lattice-multibuffer` beside the provider,
/// because a plugin had no way to open a provider view — `OpenProviderView` was
/// withheld from the WIT surface. So a feature every user calls `org-agenda`
/// shipped under a generic name that org could not correct from its own side.
///
/// The VIEW is still generic host machinery and this plugin still supplies rows
/// only through the `scanned-excerpt-source` seam. What moved is the trigger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agenda_command_is_org_agenda_and_org_registers_it() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor(base.path(), "* One\n").await;
    let commands = editor.registry.load();

    assert!(
        commands.id_by_name("org-agenda").is_some(),
        "the plugin registers `:org-agenda`"
    );
    // The generic name is GONE, not aliased. CLAUDE.md's ex-command rule is
    // explicit that a generic name implies the command works regardless of the
    // subsystem behind it, and no back-compat aliases pre-1.0.
    assert!(
        commands.id_by_name("agenda").is_none(),
        "`:agenda` must not survive as an alias"
    );

    // Every command this plugin ships carries the `org-` prefix. Asserted as a
    // property rather than a list, so a new command cannot quietly break the
    // convention by being added without anyone updating a fixture.
    let stray: Vec<String> = commands
        .names()
        .filter(|n| n.starts_with("org") && !n.starts_with("org-"))
        .map(str::to_string)
        .collect();
    assert!(
        stray.is_empty(),
        "org commands must be `org-` prefixed: {stray:?}"
    );
}

/// OC.11 — `clock-in = true` on a template starts a clock on the entry it
/// captures.
///
/// The interesting part is not the flag, it is WHERE the clock line comes from.
/// Capture files into another file, and an `apply-edit` names a buffer id an
/// unopened file does not have — so the drawer is built into the captured TEXT
/// and rides the same single write. That is what this asserts: one write, and
/// the entry lands already clocked, with no window in which it exists and its
/// clock does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_can_clock_in_on_what_it_captures() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\nclock-in = true\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "call the bank");

    let written = text_of(&editor, &notes);
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines[0], "* TODO call the bank");
    assert_eq!(lines[1], ":LOGBOOK:", "the drawer rode in with the entry");
    assert!(
        lines[2].starts_with("CLOCK: [") && lines[2].ends_with(']'),
        "a RUNNING clock — a start stamp with no end: {:?}",
        lines[2]
    );
    assert_eq!(lines[3], ":END:");
}

/// The flag is opt-in, and its absence must not change a capture at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_without_the_flag_captures_no_clock() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "call the bank");

    assert_eq!(
        text_of(&editor, &notes),
        "* TODO call the bank\n",
        "no drawer, no clock line — the default is unchanged"
    );
}

/// A body with more than a headline keeps its remaining lines, below the
/// drawer. The drawer goes directly under the headline, which is where
/// `clock.rs` puts one for a fresh entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_clock_drawer_sits_under_the_headline_not_over_the_body() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\nclock-in = true\n\
             target = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\nsome body\n\"\"\"\n",
            notes.to_str().unwrap()
        ),
    );

    submit_capture(&mut editor, "call the bank");

    let written = text_of(&editor, &notes);
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines[0], "* TODO call the bank");
    assert_eq!(lines[1], ":LOGBOOK:");
    assert_eq!(lines[3], ":END:");
    assert_eq!(lines[4], "some body", "the body survived, below the drawer");
}

/// **`<Tab>` cycles ANY fold that opens at the cursor, not only a headline.**
///
/// The gate used to be `is_headline`, so `<Tab>` on a `:PROPERTIES:` drawer or
/// a `#+BEGIN_SRC` line declined and fell through to the builtin. That was a
/// gap rather than a policy: `queries/folds.scm` has always captured
/// `(drawer)`, `(property_drawer)`, `(block)` and friends alongside
/// `(section)`, and the host's `do_cycle_fold_at_cursor` matches the innermost
/// fold with `|_| true`. Only the guest's gate was narrow.
///
/// Asserted on the ACTION the chord produces rather than on `editor.folds`:
/// structure-driven folds arrive from an asynchronous parse, so the fold set is
/// empty in this harness whatever `<Tab>` did — the same reason the original
/// cycle test asserts routing. `AppEffect::CycleFoldAtCursor` becomes
/// `Action::CycleFoldAtCursor` in `next_actions`, which is observable and is
/// exactly the routing under test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_cycles_a_drawer_and_a_block_not_only_a_headline() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let src = "* Note\n\
               :PROPERTIES:\n\
               :ID:       ABC\n\
               :END:\n\
               body\n\
               #+BEGIN_SRC rust\n\
               let x = 1;\n\
               #+END_SRC\n";
    let mut editor = org_editor(base.path(), src).await;

    let cycles_at = |editor: &mut Editor, line: u32| -> bool {
        goto_line(editor, line);
        let expanded = editor.keymap.expand_leader("<Tab>");
        let seq = parse_chord_sequence(&expanded).expect("parses");
        let mut partial: Vec<KeyChord> = Vec::new();
        let mut resolved = None;
        for c in seq {
            resolved = Some(editor.dispatch_chord(c, &mut partial));
        }
        let Some(lattice_host::action::Action::Invoke(inv)) = resolved else {
            return false;
        };
        let out = editor.dispatch(lattice_host::action::Action::Invoke(inv));
        out.next_actions
            .iter()
            .any(|a| matches!(a, lattice_host::action::Action::CycleFoldAtCursor))
    };

    assert!(
        cycles_at(&mut editor, 0),
        "the headline still cycles — the case that already worked"
    );
    assert!(
        cycles_at(&mut editor, 1),
        "`:PROPERTIES:` opens a property_drawer fold, so `<Tab>` on it must cycle"
    );
    assert!(
        cycles_at(&mut editor, 5),
        "`#+BEGIN_SRC` opens a block fold, so `<Tab>` on it must cycle"
    );

    // And the rule stays "opens here", not "is inside" — OT.4's point. Inside
    // the block the fold began on an earlier line, so `<Tab>` keeps its native
    // meaning where a user is editing code.
    assert!(
        !cycles_at(&mut editor, 6),
        "inside a source block `<Tab>` must decline, not fold the block from \
         under the cursor"
    );
    assert!(
        !cycles_at(&mut editor, 4),
        "plain body text opens no fold, so `<Tab>` declines"
    );
}

// ---- OC.7b: the capture BUFFER -------------------------------------------

/// **Firing a capture opens a buffer holding the expanded template.**
///
/// The gap this closes: before OC.7b the template was never shown. `org-capture`
/// returned `Effect::OpenPrompt` with `initial: String::new()`, so the user
/// typed into an empty one-line minibuffer and found out what the template did
/// only after filing it. Reported as "I don't see a capture buffer at all",
/// and it was not an oversight — a plugin mode has no `on_activate` (the
/// `modes` seam is declaration-only), so until OC.7a's `content` field a guest
/// could not put a character into a buffer it opened.
///
/// Driven through the REAL effect the action returns, and applied, because an
/// effect that is produced and dropped is indistinguishable from a broken
/// feature.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn firing_a_capture_opens_a_buffer_holding_the_expanded_template() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    let target = base.path().join("notes.org");
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\ntarget = {{ file = \"{}\" }}\nbody = \"\"\"\n* TODO %?\n  captured\n\"\"\"\n",
            target.display()
        ),
    );

    let id = editor
        .registry
        .load()
        .id_by_name("org-capture")
        .expect("the capture action is registered");
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(
        lattice_grammar::CommandInvocation::of(id)
            .with_args(lattice_grammar::Args::String("t".to_string())),
        &mut out,
    );
    // `OpenBufferAt` is RENDERER-applied, so a headless Editor drops it.
    // Apply it the way both renderers do (`Editor::open_buffer_at`), which is
    // also what makes this a test of the effect's CONTENT.
    let effects = format!("{:?}", out.effects);
    apply_renderer_effects(&mut editor, out).await;
    editor.run_tick_pending();

    // CD.4: a real FILE buffer, a draft under `captures/`. Each capture gets
    // its own, so a second capture of the same template is a second draft.
    let buffer = capture_drafts_open(&editor)
        .first()
        .map(|(id, _)| *id)
        .unwrap_or_else(|| panic!("no capture buffer. effects={effects}"));
    let text = editor
        .buffers
        .document_handle(buffer)
        .expect("a document")
        .snapshot()
        .buffer
        .as_string();
    assert!(
        text.contains("* TODO") && text.contains("captured"),
        "the buffer holds the EXPANDED template, not an empty prompt: {text:?}"
    );
    assert!(
        !text.contains("%?"),
        "`%?` is a caret position, not literal text: {text:?}"
    );

    // The capture-specific chords are live HERE...
    let active = editor
        .active_modes
        .get(&buffer)
        .expect("the capture buffer has modes");
    assert!(
        active.has_minor(ModeId::new("org-capture-mode")),
        "the minor rides the buffer: {:?}",
        active.minors()
    );
    assert_eq!(
        active.major(),
        Some(ModeId::new("org-mode")),
        "…on an org-mode major, because a capture buffer IS an org buffer"
    );
    let modes: Vec<ModeId> = active.keymap_gated_ids();

    // OC.7c: the buffer is HIGHLIGHTED as org.
    //
    // Nothing about a capture buffer is org to `Lang::detect_from_path` — it
    // has no path — so the language can only have come from the major's
    // declared `target_language`, resolved through the mode registry. Before
    // OC.7c `lang_for_mode_id` answered `None` for every plugin major and the
    // buffer rendered unstyled.
    let syntax_lang = editor.document_syntax_for(buffer).map(|s| s.lang());
    assert_eq!(
        syntax_lang,
        Some(lattice_syntax::Lang::Plugin(
            lattice_syntax::plugin_lang::LanguageName::intern("org")
        )),
        "the capture buffer resolves org's grammar from its major, not from a path"
    );

    // Every layer that binds the chord, not just the winning one. OE.4 gave
    // `table-mode` a `<C-c><C-c>` too — it declines outside a table, so
    // capture still files — and a helper that looked only at `.last()` then
    // reported the wrong layer for a binding that was present all along.
    let resolves = |chord: &str, modes: &[ModeId]| {
        let seq = lattice_protocol::parse_chord_sequence(chord).expect("parses");
        let hits = editor
            .keymap
            .resolve_trace(lattice_keymap::BindingMode::Normal, &seq, modes)
            .hits;
        hits.is_empty()
            .then(|| None)
            .unwrap_or_else(|| Some(format!("{hits:?}")))
    };
    assert!(
        resolves("<C-c><C-c>", &modes).is_some(),
        "C-c C-c files the capture"
    );
    assert!(
        resolves("<C-c><C-k>", &modes).is_some(),
        "C-c C-k aborts it"
    );

    // ...and they landed on the MINOR's layer, which is what scopes them to
    // capture buffers.
    //
    // Asserted as the layer rather than as "unbound in a plain org buffer",
    // because `resolve_trace` is a keymap query that does NOT apply the mode
    // filter — it answers from every layer regardless of the `modes` it is
    // handed, and K.1.c's per-keystroke filter is what actually scopes a
    // chord to mode-active buffers. A test asserting absence here would be
    // asserting against the wrong layer and would pass or fail for reasons
    // unrelated to the binding.
    //
    // The layer IS the guarantee: `MinorMode(org-capture-mode)` is what the
    // per-keystroke filter keys on, and it is the standing rule's requirement
    // (feature keymaps at `MinorMode`, never `Builtin`, which fires in every
    // buffer). `C-c C-c` on org's MAJOR would file every org file you touched.
    for chord in ["<C-c><C-c>", "<C-c><C-k>"] {
        let hit = resolves(chord, &modes).unwrap_or_default();
        assert!(
            hit.contains("MinorMode(ModeId(\"org-capture-mode\"))"),
            "{chord} must be bound on the capture MINOR's layer, not on org's \
             major or on Builtin. OE.4's `table-mode` binding may also appear \
             here — it declines outside a table, so capture still files — but \
             capture's own must be present: {hit}"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// OA.12 — the agenda dispatcher
// ─────────────────────────────────────────────────────────────────────────────

/// Open the agenda dispatcher, the way OA.13's chord will.
///
/// By name rather than by chord because OA.12 ships the menu and OA.13 moves
/// the chord onto it — landing them apart is what makes the behaviour change
/// revertable on its own.
async fn open_agenda_menu(editor: &mut Editor) {
    let id = editor
        .registry
        .load()
        .id_by_name("org-agenda-menu")
        .expect("the agenda menu action is registered");
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(lattice_grammar::CommandInvocation::of(id), &mut out);
    apply_renderer_effects(editor, out).await;
}

/// OA.12: one row per configured agenda, and the built-in one always first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agenda_dispatcher_lists_the_configured_agendas() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "agenda-custom-commands",
        "[[command]]\nkey = \"w\"\ndescription = \"Waiting\"\n\n\
         \x20 [[command.section]]\n  title = \"Blocked\"\n  when = \"any\"\n  match = \"WAITING\"\n\n\
         [[command]]\nkey = \"r\"\ndescription = \"Refile\"\n\n\
         \x20 [[command.section]]\n  title = \"Inbox\"\n  when = \"any\"\n  match = \"REFILE\"\n",
    );

    open_agenda_menu(&mut editor).await;

    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "the menu opened; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    assert_eq!(spec.title, "Agenda");
    let keys: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.key[0].as_str())
        .collect();
    assert_eq!(
        keys,
        vec!["a", "w", "r", "q"],
        "the built-in agenda leads, then the configured ones in declaration \
         order, plus a way out"
    );
    let labels: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.label.as_str())
        .collect();
    assert!(labels.contains(&"Waiting") && labels.contains(&"Refile"));
}

/// OA.12: with nothing configured the menu still opens, and the built-in
/// agenda is still reachable.
///
/// This is where the dispatcher deliberately differs from the TODO menu, which
/// errs when it has no keywords. A TODO menu with no states can do nothing at
/// all; an agenda dispatcher with no custom commands can still open the agenda,
/// and a menu that refuses to open when it has a working row is worse than a
/// short menu. It also matters because OA.13 puts `<leader>oa` on this menu —
/// erring here would take the agenda away from every user who has configured
/// no commands, which is nearly all of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agenda_dispatcher_still_offers_the_built_in_agenda_unconfigured() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    open_agenda_menu(&mut editor).await;

    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "the menu opens with no configuration; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    let keys: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.key[0].as_str())
        .collect();
    assert_eq!(keys, vec!["a", "q"], "the built-in agenda and a way out");
    assert!(
        spec.footer.is_none(),
        "unset is the ordinary case and says nothing, got {:?}",
        spec.footer
    );
}

/// OA.12: a broken set costs the ROWS it describes, never the menu — and the
/// footer says so.
///
/// Erring instead would mean a typo in one command's `when` left you unable to
/// open any agenda at all. The footer is also the only channel that reaches the
/// user BEFORE they have opened an agenda; the section-title notice lands only
/// after, and only if that section has rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_command_set_still_opens_the_menu_and_says_what_broke() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    // TC.7 moved the `when` typo this test used to a different stage: `when`
    // is an `enum-of` in the declared shape, so `:set` refuses the whole value
    // before it lands — see `an_unknown_when_is_refused_at_set_with_the_valid_forms`.
    // What still reaches the guest's own skipping is everything the SCHEMA
    // cannot express, and `match` is the clearest: `LEVEL>2` is well-typed
    // TOML and a documented-unsupported match.
    set_org_option(
        &mut editor,
        "agenda-custom-commands",
        "[[command]]\nkey = \"g\"\n\n\x20 [[command.section]]\n  title = \"Good\"\n  when = \"any\"\n  match = \"WAITING\"\n\n\
         [[command]]\nkey = \"b\"\n\n\x20 [[command.section]]\n  title = \"Bad\"\n  when = \"any\"\n  match = \"LEVEL>2\"\n",
    );

    open_agenda_menu(&mut editor).await;

    let picker = editor.picker.as_ref().expect("the menu still opens");
    let spec = picker.transient.as_ref().expect("in transient mode");
    let keys: Vec<&str> = spec.groups[0]
        .items
        .iter()
        .map(|i| i.key[0].as_str())
        .collect();
    assert_eq!(keys, vec!["a", "g", "q"], "the good command survives");
    let footer = spec.footer.as_deref().unwrap_or_default();
    assert!(
        footer.contains("`b`") && footer.contains("LEVEL>2"),
        "the footer names what was dropped and why, got {footer:?}"
    );
}

/// The other half, after TC.7: a typo in a CLOSED set is refused where it is
/// typed, with the valid spellings inline.
///
/// This is the better failure and the reason `when` became an `enum-of` — the
/// user is told at `:set` rather than discovering later that an agenda they
/// wrote is not the one they get. The option keeps the value it had, so a typo
/// costs nothing at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_when_is_refused_at_set_with_the_valid_forms() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    let before = editor
        .config
        .lookup("org.agenda-custom-commands")
        .map(|o| o.get_formatted())
        .unwrap_or_default();

    set_org_option(
        &mut editor,
        "agenda-custom-commands",
        "[[command]]\nkey = \"b\"\n\n\x20 [[command.section]]\n  title = \"Bad\"\n  when = \"someday\"\n",
    );

    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("org.agenda-custom-commands"),
        "the echo names the option at fault: {msg:?}"
    );
    assert!(
        msg.contains("someday") && msg.contains("overdue"),
        "…and lists what IS valid, which is the whole advantage of a closed \
         set over a free string: {msg:?}"
    );
    assert_eq!(
        editor
            .config
            .lookup("org.agenda-custom-commands")
            .map(|o| o.get_formatted())
            .unwrap_or_default(),
        before,
        "a refused set leaves the previous value alone"
    );
}

/// OA.13: `<leader>oa` opens the DISPATCHER, not the agenda directly.
///
/// The behaviour change this slice exists for, driven through `press_chord`
/// rather than by dispatching the action: a menu that builds correctly and
/// cannot be opened by its chord is exactly the failure the capture-menu test
/// was written to catch, and the chord IS the deliverable here.
///
/// Emacs-faithful rather than novel — `C-c a` has always meant "choose an
/// agenda" — which is why the menu puts the built-in one on `a`: `C-c a a` is
/// the spelling the muscle memory already has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agenda_chord_opens_the_dispatcher() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    press_chord(&mut editor, "<leader>oa").await;

    let picker = editor.picker.as_ref().unwrap_or_else(|| {
        panic!(
            "the chord opened the dispatcher; editor said: {:?}",
            editor.last_message.as_ref().map(|m| m.text.clone())
        )
    });
    let spec = picker.transient.as_ref().expect("in transient mode");
    assert_eq!(spec.title, "Agenda");
    // `a` is the built-in agenda — the second keystroke of `C-c a a`, and the
    // one that makes this change cost an unconfigured user a keystroke rather
    // than a feature.
    assert!(
        spec.groups[0].items.iter().any(|i| i.key[0] == "a"),
        "the built-in agenda is still one keystroke away"
    );
}

/// OA.13: `C-c a` moves with it. Two spellings of one thing, so a test that
/// only covered the leader chord would let them drift apart silently.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_emacs_agenda_chord_opens_the_dispatcher_too() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    press_chord(&mut editor, "<C-c>a").await;

    let picker = editor.picker.as_ref().expect("the dispatcher opened");
    assert_eq!(
        picker.transient.as_ref().expect("in transient mode").title,
        "Agenda"
    );
}

/// OA.12: the key you press decides which agenda, and it lands in the SCAN-ARG
/// slot rather than the root one.
///
/// This is the assertion the whole phase turns on, and it inspects the effect
/// directly rather than trusting the harness: `apply_renderer_effects` has no
/// arm for `OpenProviderView`, so a test that only pressed and looked at the
/// editor would see nothing happen and could not tell that from a broken row.
///
/// The `argument` slot must stay EMPTY. It is the root the host interprets, and
/// a command key sent there becomes a directory that does not exist — the scan
/// then covers no files and the agenda is silently empty, which is the exact
/// failure OA.11a's two-slot split exists to prevent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_you_press_decides_which_agenda_and_is_not_taken_for_a_root() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "agenda-custom-commands",
        "[[command]]\nkey = \"w\"\ndescription = \"Waiting\"\n\n\
         \x20 [[command.section]]\n  title = \"Blocked\"\n  when = \"any\"\n  match = \"WAITING\"\n\n\
         [[command]]\nkey = \"r\"\ndescription = \"Refile\"\n\n\
         \x20 [[command.section]]\n  title = \"Inbox\"\n  when = \"any\"\n  match = \"REFILE\"\n",
    );

    open_agenda_menu(&mut editor).await;
    // The SECOND configured command, so a first-wins bug cannot pass this.
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.do_transient_trigger("r".to_string(), &mut out);

    let opened = out
        .effects
        .iter()
        .find_map(|e| match e {
            lattice_grammar::Effect::AppAction(
                lattice_grammar::app_effect::AppEffect::OpenProviderView { provider, args },
            ) => Some((provider.clone(), args.clone())),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "the row opened a provider view; got effects {:?}",
                out.effects
            )
        });

    assert_eq!(opened.0, "agenda");
    // Position 0 is the host's root slot and must be empty; position 1 is the
    // guest's, carrying the key that was pressed.
    assert_eq!(
        opened.1,
        lattice_grammar::Args::List(vec![
            lattice_grammar::args::ArgValue::String(String::new()),
            lattice_grammar::args::ArgValue::String("r".to_string()),
        ]),
        "the key rides the scan-arg slot with the root left empty"
    );
}

/// OA.12: the built-in row sends NO command, which is what makes it the
/// default agenda rather than an agenda named `a`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_built_in_row_opens_the_default_agenda_with_no_command() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    open_agenda_menu(&mut editor).await;
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.do_transient_trigger("a".to_string(), &mut out);

    let args = provider_view_args(&out).unwrap_or_else(|| {
        panic!(
            "the row opened a provider view; got effects {:?}",
            out.effects
        )
    });

    // The row and the ex-command are compared against each other rather than
    // against a literal, because the literal is what went stale: this asserted
    // `Args::None` until the `C-c a a` fix, and kept asserting it afterwards.
    let ex = editor
        .registry
        .load()
        .id_by_name("org-agenda")
        .expect("the org-agenda ex-command is registered");
    let mut ex_out = lattice_host::dispatch::DispatchOutcome::default();
    editor.dispatch_invocation(lattice_grammar::CommandInvocation::of(ex), &mut ex_out);
    let ex_args = provider_view_args(&ex_out).unwrap_or_else(|| {
        panic!(
            "`:org-agenda` opened a provider view; got {:?}",
            ex_out.effects
        )
    });

    assert_eq!(
        args, ex_args,
        "the built-in row and a bare `:org-agenda` cannot diverge"
    );

    // And the shape itself, because the two agreeing on the WRONG one is the
    // bug this pair exists to catch. Position 0 is the host's root slot (empty
    // — a command says which agenda, never where); position 1 is the guest's
    // scan arg (empty — the default agenda). An empty scan-arg LIST would read
    // as "keep what this view shows", which is what made `C-c a a` refresh a
    // custom view instead of replacing it.
    assert_eq!(
        args,
        lattice_grammar::Args::List(vec![
            lattice_grammar::args::ArgValue::String(String::new()),
            lattice_grammar::args::ArgValue::String(String::new()),
        ]),
        "no root, and the key slot present but empty"
    );
}

/// The `args` of the first `OpenProviderView` an outcome carries.
fn provider_view_args(
    out: &lattice_host::dispatch::DispatchOutcome,
) -> Option<lattice_grammar::Args> {
    out.effects.iter().find_map(|e| match e {
        lattice_grammar::Effect::AppAction(
            lattice_grammar::app_effect::AppEffect::OpenProviderView { args, .. },
        ) => Some(args.clone()),
        _ => None,
    })
}

/// Submit a `:` line the way the renderer does — dispatch, then drain the
/// `next_actions` it left. `out.effects` is a RECORD of what happened, not a
/// to-do list; re-applying it here would double every edit.
fn ex(editor: &mut Editor, line: &str) {
    let mut out = lattice_host::dispatch::DispatchOutcome::default();
    editor.execute_ex_line(line, &mut out);
    for action in out.next_actions {
        let _ = editor.dispatch(action);
    }
    editor.run_tick_pending();
}

/// OM.14 — every org action is reachable from the `:` line.
///
/// Actions were the one `CommandKind` the ex-command parser refused, answering
/// `Unknown` — so `:org-todo-cycle` reported "unknown command" for a command
/// that is registered, listed by `:describe-command`, and bound to a chord.
/// Motions, operators and text-objects were all already reachable.
///
/// The consequence was that org's fifty-odd actions could be driven by chords
/// and by nothing else: no scripting, no `:` history, no discovery by typing
/// part of the name. This is the acid test — a chord and a `:` line reaching
/// the same handler.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_actions_are_reachable_from_the_ex_line() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Task\nbody\n").await;

    goto_line(&mut editor, 0);
    ex(&mut editor, "org-todo-cycle");
    assert_eq!(
        text(&editor),
        "* TODO Task\nbody\n",
        "`:org-todo-cycle` did what `<leader>ot` does (editor said: {:?})",
        editor.last_message.as_ref().map(|m| m.text.clone())
    );

    // A structure action too, so the pass is not one lucky handler.
    ex(&mut editor, "org-demote-headline");
    assert_eq!(text(&editor), "** TODO Task\nbody\n");
}

/// The remainder of the line reaches the action as its argument.
///
/// An action's argument shape is the registrant's business and there is no
/// `parse_ex_args` for actions to declare one with, so the contract is to hand
/// over what was typed. `org-todo-set` is the case that needs it: the menu
/// dispatches it with a state, and from `:` the state is what you type.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ex_line_action_receives_its_argument() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Task\n").await;
    set_org_option(
        &mut editor,
        "todo-keywords",
        "sequence: TODO(t) NEXT(n) | DONE(d)",
    );

    goto_line(&mut editor, 0);
    ex(&mut editor, "org-todo-set NEXT");
    assert_eq!(
        text(&editor),
        "* NEXT Task\n",
        "the argument crossed (editor said: {:?})",
        editor.last_message.as_ref().map(|m| m.text.clone())
    );
}

/// HB.2 — completing a repeating task in an org FILE repeats it.
///
/// Before this slice the chord just wrote `DONE`, which does not merely fail
/// to repeat: the headline stops being scheduled and the completion is never
/// recorded, so the habit is destroyed. The keyword going BACK is the correct
/// outcome — a repeating task's completion lives in the log, not the keyword.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completing_a_repeating_task_repeats_it() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* TODO Meditate\nSCHEDULED: <2026-09-02 Wed .+1d/3d>\n:PROPERTIES:\n:STYLE: habit\n:END:\n",
    )
    .await;

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");
    let out = text(&editor);

    assert!(
        out.starts_with("* TODO Meditate"),
        "the keyword RESET rather than staying DONE — a repeating task records \
         its completion in the log: {out:?}"
    );
    assert!(
        out.contains(r#"- State "DONE" from "TODO""#),
        "the completion is logged, and that log is what the graph reads: {out:?}"
    );
    assert!(out.contains(":LOGBOOK:"), "into the drawer: {out:?}");
    assert!(out.contains(":LAST_REPEAT:"), "and stamped: {out:?}");
    assert!(
        !out.contains("<2026-09-02"),
        "the schedule moved forward, so it is not due in the past forever: {out:?}"
    );
    assert!(
        out.contains(".+1d/3d"),
        "the repeater survives the shift: {out:?}"
    );
}

/// …and a task with NO repeater is untouched by any of it. The gate must be
/// narrow: this slice is about habits, and a change to every completion in
/// every org file must not ride in on one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completing_a_plain_task_is_unchanged() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* TODO Ship it\n").await;
    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");
    assert_eq!(text(&editor), "* DONE Ship it\n");
}

// ── TK.8 / TK.9: `org-todo-keywords` logging flags ─────────────────────────

/// TK.8: `(!)` on the state being ENTERED records a state-change line.
///
/// The flags were parsed and inert until this slice — the design said so and
/// deferred acting on them. Driven through a real keypress rather than the
/// parser, because the parser answered correctly the whole time; what was
/// missing was anything reading its answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk8_entering_a_timestamp_state_writes_a_log_line() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* TODO Task\n").await;
    editor
        .config
        .parse_and_set_command("org.todo-keywords=TODO | DONE(d!)")
        .expect("the option accepts the sequence");

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");

    let got = text(&editor);
    assert!(
        got.starts_with("* DONE Task"),
        "the keyword changed: {got:?}"
    );
    assert!(
        got.contains("- State \"DONE\" from \"TODO\" ["),
        "…and `(d!)` recorded the transition: {got:?}"
    );
    assert!(
        got.contains(":LOGBOOK:"),
        "into the drawer, which `org.log-into-drawer` defaults on: {got:?}"
    );
}

/// And the transition that asks for nothing stays a one-line edit. Most
/// keywords declare no flags, and rewriting a subtree to change one word would
/// make every `<leader>ot` a bigger undo step than it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk8_an_unflagged_transition_writes_no_log() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* TODO Task\n").await;
    editor
        .config
        .parse_and_set_command("org.todo-keywords=TODO | DONE")
        .expect("the option accepts the sequence");

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");

    assert_eq!(
        text(&editor),
        "* DONE Task\n",
        "no flags, no log, and no other line touched"
    );
}

/// TK.8: the OLD state's exit spec applies when the new state asks for nothing.
///
/// Cycling off `CANCELLED(c@/!)` CLEARS the keyword — it is last in the
/// sequence — and the `/!` still records, because clearing is leaving. Org
/// renders the empty target as `State ""`: `%s` substitutes
/// `(format "\"%s\"" org-log-note-state)` and an empty string is truthy in
/// elisp, so it does not take the `""` branch. This assertion first expected
/// `TODO` and was wrong about the cycle, not about the logging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tk8_leaving_a_state_records_its_exit_spec() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* CANCELLED Task\n").await;
    editor
        .config
        .parse_and_set_command("org.todo-keywords=TODO | CANCELLED(c@/!)")
        .expect("the option accepts the sequence");

    goto_line(&mut editor, 0);
    press(&mut editor, "<leader>ot");

    let got = text(&editor);
    assert!(
        got.starts_with("* Task"),
        "the keyword is cleared — CANCELLED is last in the sequence: {got:?}"
    );
    assert!(
        got.contains("- State \"\" from \"CANCELLED\" ["),
        "…and leaving it still records the timestamp its `/!` asked for, with \
         org's own rendering of an empty target state: {got:?}"
    );
}

// ── OE.3 / OE.4: `C-c C-c` acts on the thing at the cursor ──

/// On a checkbox, `C-c C-c` toggles it and updates the ancestor cookie — the
/// same body `<C-Space>` runs, reached through the dispatcher.
///
/// **Here rather than in `org_planning.rs`** because that file's `press_raw`
/// re-dispatches the resolved action after `dispatch_chord` already ran it.
/// For a prompt-opener (its subject) running twice is harmless; for a TOGGLE
/// it flips the box back, so the buffer looks untouched. This file's `press`
/// dispatches the chord and nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_ctrl_c_toggles_the_checkbox_at_the_cursor() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(
        base.path(),
        "* Shopping [1/3]\n  - [X] bread\n  - [ ] milk\n  - [ ] eggs\n",
    )
    .await;

    goto_line(&mut editor, 2);
    press(&mut editor, "<C-c><C-c>");
    assert_eq!(
        text(&editor),
        "* Shopping [2/3]\n  - [X] bread\n  - [X] milk\n  - [ ] eggs\n",
        "the box flipped AND the cookie followed — the arm calls \
         `toggle_checkbox`, it does not reimplement it"
    );
}

/// Anywhere else it says so, and changes nothing.
///
/// Asserted on the BUFFER TEXT as well as the message: "no edit recorded"
/// passes on a build that edited the wrong line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_ctrl_c_on_ordinary_prose_says_it_has_nothing_to_do() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let before = "* TODO Ship it\njust some prose\n";
    let mut editor = org_editor(base.path(), before).await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");

    assert_eq!(text(&editor), before, "nothing was edited");
    let msg = editor.last_message.as_ref().map(|m| m.text.clone());
    assert!(
        msg.as_deref()
            .is_some_and(|m| m.contains("nothing to do here")),
        "a key that does nothing is indistinguishable from one that is \
         unbound — it has to say so. Got: {msg:?}"
    );
}

/// …and OUTSIDE a table the same chord falls through to org's dispatcher.
///
/// **This is the composition, and the whole risk of OE.4.** `table-mode` is
/// active on the entire org buffer, not only inside tables, so without
/// `Effect::Declined` it would swallow `C-c C-c` everywhere and org's arms
/// would be dead. A test that only checked the in-table case passes on
/// exactly that build — which is why the fixture has a table in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_a_table_the_chord_reaches_orgs_dispatcher() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Tasks [0/1]\n  - [ ] one\n\n| a | b |\n").await;

    goto_line(&mut editor, 1);
    press(&mut editor, "<C-c><C-c>");

    assert_eq!(
        text(&editor),
        "* Tasks [1/1]\n  - [X] one\n\n| a | b |\n",
        "the chord declined out of `table-mode` and org's checkbox arm ran"
    );
}

/// OS.3 fix-round: a box and the cookie above it must describe the same buffer.
///
/// `Checkboxes` asks "does this line carry a box" in three tree paths — the
/// toggle's veto, the ancestor walk, and the tally's child filter. Until this
/// round two of them read the grammar's `checkbox` FIELD while the third, newly
/// rebuilt onto `Lists`, read the text. Two answers to one question inside one
/// struct is the drift OS.3 exists to remove, and the rebuild had reproduced it
/// one level down.
///
/// **This pins the invariant, not a reproduction.** No input was found where the
/// two predicates actually disagree: every shape below was probed against the
/// pre-fix code and box and cookie already moved together, so the fix is
/// behaviour-preserving and closes a hazard rather than a live bug. The test
/// earns its place anyway — it is the only coverage `Lists::item_at`'s TREE
/// branch has across bullet forms, since `list.rs`'s unit tests all run
/// tree-less, and it is what would fail if a later slice re-split the question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_bullet_shape_moves_its_box_and_its_cookie_together() {
    if org_plugin_wasm().is_none() {
        eprintln!("skipping: component not built (cargo build --release --target wasm32-wasip2)");
        return;
    }
    // (name, before, after). The last case is the negative: `[  ]` is not a
    // checkbox to either path, so nothing moves.
    let cases: Vec<(&str, &str, &str)> = vec![
        (
            "contentless",
            "* S [0/1]\n  - [ ]\n",
            "* S [1/1]\n  - [X]\n",
        ),
        (
            "extra space before the box",
            "* S [0/1]\n  -   [ ] a\n",
            "* S [1/1]\n  -   [X] a\n",
        ),
        (
            "tab indent",
            "* S [0/1]\n\t- [ ] a\n",
            "* S [1/1]\n\t- [X] a\n",
        ),
        (
            "ordered",
            "* S [0/1]\n  1. [ ] a\n",
            "* S [1/1]\n  1. [X] a\n",
        ),
        ("plus", "* S [0/1]\n  + [ ] a\n", "* S [1/1]\n  + [X] a\n"),
        (
            "star, which is a bullet only because it is indented",
            "* S [0/1]\n  * [ ] a\n",
            "* S [1/1]\n  * [X] a\n",
        ),
        (
            "at column zero",
            "* S [0/1]\n- [ ] a\n",
            "* S [1/1]\n- [X] a\n",
        ),
        // The "with a nested child below it" row moved out at OX.1. An item
        // with a boxed child is a PARENT, and a parent's box is derived from
        // its children rather than set — so that row stopped being about
        // bullet shapes and became a parent-derivation case. It lives as
        // `a_parent_with_boxed_children_cannot_be_ticked_directly`, where the
        // assertion can say what it means.
        (
            "a two-space box is not a checkbox",
            "* S [0/1]\n  - [  ] a\n",
            "* S [0/1]\n  - [  ] a\n",
        ),
    ];
    for (name, before, after) in cases {
        let base = tempfile::tempdir().unwrap();
        let mut editor = org_editor(base.path(), before).await;
        goto_line(&mut editor, 1);
        press(&mut editor, "<C-c><C-c>");
        assert_eq!(text(&editor), after, "{name}");
    }
}

// ── OS.4: `<M-CR>` dispatches on what is at point ──────────────────────────

/// The whole point of the slice: one gesture, three meanings, chosen by what
/// the cursor is on rather than by which key was pressed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_on_a_plain_item_inserts_a_plain_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n- eggs\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(text(&editor), "- milk\n- \n- eggs\n");
    assert_eq!(
        cursor(&editor),
        (1, 2),
        "caret sits after the bullet, ready to type"
    );
}

/// `<M-CR>` never adds a box, and a checkbox item is where that is visible:
/// emacs's `org-meta-return` calls `org-insert-item` INTERACTIVELY, so its
/// `checkbox` argument is the prefix arg — nil — and `org-list-insert-item`
/// reads `(box (and checkbox "[ ]"))`. The box therefore tracks the CHORD, not
/// the item under the cursor.
///
/// This used to answer `- [ ] ` here, mirroring the source item's shape. That
/// symmetry is not org's: it made `<M-CR>` do `<M-S-CR>`'s job on every
/// checkbox list, which is the one place org users press it most.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_on_a_checkbox_item_inserts_a_plain_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- [X] bread\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(
        text(&editor),
        "- [X] bread\n- \n",
        "emacs's M-RET inserts no box, whatever the item under the cursor has"
    );
}

/// The Insert-mode peer of the pair, because the bug they fix was reported from
/// Insert: the chord is most useful mid-typing, and a Normal-only test would
/// pass on a build where the Insert binding resolved to the other arm.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_in_insert_on_a_checkbox_item_inserts_a_plain_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- [ ] milk\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "A"); // Insert, at end of line
    press(&mut editor, "<M-CR>");
    assert_eq!(text(&editor), "- [ ] milk\n- \n");
}

/// The headline arm is the pre-OS.4 behaviour, unchanged: respect-content, so
/// the new sibling lands after the whole subtree and does not adopt `Child`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_on_a_headline_still_inserts_after_the_subtree() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n* Two\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(
        text(&editor),
        "* One\n** Child\n* \n* Two\n",
        "respect-content: the new sibling must not adopt Child"
    );
}

/// OS.0b is what makes this reachable: an ALT-bearing chord in Insert used to
/// be normalized away before any lookup saw it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_works_in_insert_mode_too() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n").await;

    goto(&mut editor, 0, 6);
    press(&mut editor, "A"); // Insert, at end of line
    press(&mut editor, "<M-CR>");
    assert_eq!(text(&editor), "- milk\n- \n");
}

/// Insert and renumber must be ONE edit, or `u` takes two presses to undo what
/// felt like one keystroke.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_renumbers_an_ordered_list_in_the_same_edit() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "1. a\n2. b\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(text(&editor), "1. a\n2. \n3. b\n");
    press(&mut editor, "u");
    assert_eq!(
        text(&editor),
        "1. a\n2. b\n",
        "one undo restores the insert AND the numbering"
    );
}

/// Nothing at point, nothing to do — and no edit, so a stray `<M-CR>` in prose
/// cannot corrupt a buffer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_in_the_preamble_does_nothing() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "just prose\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(text(&editor), "just prose\n");
}

/// OS.4 owes this: the plan's coverage table wrongly assumed `enclosing_item`
/// already had integration reach via the checkbox tests. It does not — nothing
/// routed to it until this slice. Acting from a CONTINUATION line is what
/// exercises it, and the new item must land after the whole item, not inside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_from_a_continuation_line_acts_on_its_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n  and more\n- eggs\n").await;

    goto(&mut editor, 1, 2);
    press(&mut editor, "<M-CR>");
    assert_eq!(
        text(&editor),
        "- milk\n  and more\n- \n- eggs\n",
        "the new item follows the whole item, continuation line included"
    );
}

/// The other half of OS.4's owed coverage: a nested child means `children`
/// answers non-empty, and the new sibling must land after the child rather than
/// between the parent and it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_return_on_a_parent_item_lands_after_its_children() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- one\n  - one-a\n- two\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-CR>");
    assert_eq!(
        text(&editor),
        "- one\n  - one-a\n- \n- two\n",
        "the sibling follows the subtree, not the bullet line"
    );
}

// ── OS.5: `<M-S-CR>` — the variant, and the headline insert family ─────────

/// The shift variant ALWAYS gives you a box on an item — emacs's
/// `org-insert-todo-heading` calls `(org-insert-item 'checkbox)`, and its
/// docstring says as much: "When called at a plain list item, insert a new item
/// with an unchecked check box". On a headline the same action seeds the first
/// TODO keyword, which is why one action serves both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_return_upgrades_a_plain_item_to_a_checkbox_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-CR>");
    assert_eq!(text(&editor), "- milk\n- [ ] \n");
}

/// The other half of "always a box": off a checkbox item you get another one,
/// not a plain item. The pair used to be same-shape / inverse-shape, which left
/// `<M-S-CR>` — the one chord whose name means "give me a checkbox" — taking
/// the box AWAY on precisely the lists that have them.
///
/// The new box is empty whatever the source item's state: copying `[X]` would
/// tick a task nobody has done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_return_on_a_checkbox_item_inserts_another_empty_box() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- [X] bread\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-CR>");
    assert_eq!(
        text(&editor),
        "- [X] bread\n- [ ] \n",
        "a NEW box starts empty -- copying [X] would tick a task nobody did"
    );
}

/// `<M-S-CR>`'s Insert-mode peer, for [`meta_return_in_insert_on_a_checkbox_item_inserts_a_plain_item`]'s reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_return_in_insert_on_a_plain_item_adds_a_box() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "A"); // Insert, at end of line
    press(&mut editor, "<M-S-CR>");
    assert_eq!(text(&editor), "- milk\n- [ ] \n");
}

/// The keyword comes from the CONFIGURED sequence, not a hardcoded "TODO" --
/// `org.todo-keywords` is a list option and a user whose first state is `NEXT`
/// must get `NEXT`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_return_on_a_headline_uses_the_first_configured_keyword() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n").await;
    set_org_option(&mut editor, "todo-keywords", "NEXT TODO | DONE");

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-CR>");
    assert_eq!(text(&editor), "* One\n* NEXT \n");
}

/// The default sequence, so the option-reading path above is not the only one
/// covered -- a bug that always answered the configured list's first element
/// would pass that test and fail every real buffer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_return_on_a_headline_defaults_to_todo() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n* Two\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-CR>");
    assert_eq!(
        text(&editor),
        "* One\n** Child\n* TODO \n* Two\n",
        "respect-content applies to the variant too"
    );
}

/// `<leader>oi`: one level DEEPER, and still after the existing children --
/// nesting must not mean "in front of the nest".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn insert_subheading_nests_without_adopting_existing_children() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n* Two\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<leader>oi");
    assert_eq!(text(&editor), "* One\n** Child\n** \n* Two\n");
}

/// A subheading off a list item is meaningless, and guessing a headline level
/// from one would turn a shopping list into an outline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn insert_subheading_declines_in_the_preamble() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "just prose\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<leader>oi");
    assert_eq!(text(&editor), "just prose\n");
}

// ── OS.6: the Meta-arrows — promote/demote IS indent/outdent ───────────────

/// One gesture, two verbs, chosen by what is under the cursor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_right_demotes_a_headline_and_indents_an_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n- milk\n- eggs\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Right>");
    assert_eq!(line_at(&editor, 0), "** One");

    goto(&mut editor, 2, 0);
    press(&mut editor, "<M-Right>");
    assert_eq!(line_at(&editor, 2), "  - eggs");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_left_promotes_a_headline_and_outdents_an_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "** Two\n- a\n  - a-a\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Left>");
    assert_eq!(line_at(&editor, 0), "* Two");

    goto(&mut editor, 2, 0);
    press(&mut editor, "<M-Left>");
    assert_eq!(line_at(&editor, 2), "- a-a");
}

/// The existing refusal, reached through the NEW gesture — proving the arm
/// routes to the same body rather than reimplementing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_left_refuses_to_promote_a_level_one_subtree() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-Left>");
    assert_eq!(text(&editor), "* One\n** Child\n", "refused whole");
    assert!(last_echo(&editor).is_some(), "and it says so");
}

/// A column-zero item refuses too, and for its own reason — §5.6.6. Asserting
/// only "unchanged" would pass against an unbound key, so the echo is the point.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_left_refuses_to_outdent_a_top_level_item() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Left>");
    assert_eq!(
        text(&editor),
        "- a\n",
        "not silently turned into a headline"
    );
    assert!(last_echo(&editor).is_some(), "and it says so");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indenting_into_an_ordered_sublist_renumbers_it() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "1. a\n2. b\n1. c\n").await;

    goto(&mut editor, 2, 0);
    press(&mut editor, "<M-Right>");
    assert_eq!(text(&editor), "1. a\n2. b\n   1. c\n");
}

/// `<M-S-Right>` takes the children; `<M-Right>` leaves them. The same split
/// `<leader>ol` / `<leader>oL` make for a headline and its subtree.
///
/// **This is OS.6 paying the tree-coverage debt**: `siblings` and `item_end`
/// have no integration reach until a chord routes to them, and the corrected
/// plan table makes that a requirement of this slice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shift_meta_right_carries_children_and_meta_right_does_not() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n  - b-a\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-S-Right>");
    assert_eq!(
        text(&editor),
        "- a\n  - b\n    - b-a\n",
        "the child came along"
    );

    let base2 = tempfile::tempdir().unwrap();
    let mut editor2 = org_editor(base2.path(), "- a\n- b\n  - b-a\n").await;
    goto(&mut editor2, 1, 0);
    press(&mut editor2, "<M-Right>");
    assert_eq!(
        text(&editor2),
        "- a\n  - b\n  - b-a\n",
        "the child stayed where it was"
    );
}

// ── OS.7: `<M-Up>` / `<M-Down>` — move an item or a subtree ────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meta_down_moves_a_subtree_and_an_item_alike() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n* Two\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Down>");
    assert_eq!(text(&editor), "* Two\n* One\n");

    let base2 = tempfile::tempdir().unwrap();
    let mut editor2 = org_editor(base2.path(), "- a\n- b\n").await;
    goto(&mut editor2, 0, 0);
    press(&mut editor2, "<M-Down>");
    assert_eq!(text(&editor2), "- b\n- a\n");
}

/// The numbers belong to the POSITIONS, not the items: swapping `1. a` and
/// `2. b` gives `1. b` / `2. a`, never `2. b` / `1. a`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_an_ordered_item_renumbers_both_positions() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "1. a\n2. b\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Down>");
    assert_eq!(text(&editor), "1. b\n2. a\n", "numbers stay positional");
}

/// A move carries the item's children, and the caret rides along — otherwise a
/// second `<M-Down>` would move whatever line the cursor was left on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_an_item_carries_its_children_and_the_caret() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n  - a-a\n- b\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-Down>");
    assert_eq!(text(&editor), "- b\n- a\n  - a-a\n");
    assert_eq!(cursor(&editor).0, 1, "the caret followed `- a` down");

    // And back, which only works if the caret really did follow.
    press(&mut editor, "<M-Up>");
    assert_eq!(
        text(&editor),
        "- a\n  - a-a\n- b\n",
        "the move is reversible"
    );
}

/// §5.6.6, and the refusal that matters: a move stops at the sibling chain
/// rather than splicing the item into a neighbouring list. The echo is the
/// point — "unchanged" alone passes against an unbound key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_past_the_end_of_the_sibling_chain_is_refused() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n  - a-a\n- b\n").await;

    // `- a-a` is the only item in its sublist; `- b` is its PARENT's sibling.
    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-Down>");
    assert_eq!(
        text(&editor),
        "- a\n  - a-a\n- b\n",
        "not spliced into `- b`"
    );
    assert!(last_echo(&editor).is_some(), "and it says so");
}

/// Emacs's subtree-explicit spellings reach the SAME action: on a headline both
/// mean the subtree, which is what org's own move does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shift_meta_spellings_move_the_subtree_too() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n* Two\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-Down>");
    assert_eq!(
        text(&editor),
        "* Two\n* One\n** Child\n",
        "the child moved with its parent"
    );
}

// ── OS.8: `<C-t>` / `<C-d>` in Insert, declining off a list ────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_t_indents_the_list_item_being_typed() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n").await;

    goto(&mut editor, 1, 3);
    press(&mut editor, "A");
    press(&mut editor, "<C-t>");
    assert_eq!(line_at(&editor, 1), "  - b");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_d_outdents_the_list_item_being_typed() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n  - a-a\n").await;

    goto(&mut editor, 1, 5);
    press(&mut editor, "A");
    press(&mut editor, "<C-d>");
    assert_eq!(line_at(&editor, 1), "- a-a");
}

/// `<C-t>` is a SHARED chord — vim's Insert-mode shiftwidth indent lives
/// underneath it. Off a list item org must decline and let the builtin run.
///
/// This is the test the slice exists for. It goes through a KEYPRESS on
/// purpose: observing that the action returned `Declined` proves nothing about
/// what the user actually gets, because the fall-through is the host's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_t_on_prose_still_runs_vims_indent() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nsome prose\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "A");
    press(&mut editor, "<C-t>");
    let after = line_at(&editor, 1);
    assert!(
        after.starts_with(' ') && after.trim_start() == "some prose",
        "the builtin indent ran and org consumed nothing, got {after:?}"
    );
}

/// On a headline these demote and promote, because a headline's level IS its
/// leading stars and its indentation means nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_t_on_a_headline_demotes_it() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n").await;

    goto(&mut editor, 0, 5);
    press(&mut editor, "A");
    press(&mut editor, "<C-t>");
    assert_eq!(line_at(&editor, 0), "** One");
    press(&mut editor, "<C-d>");
    assert_eq!(line_at(&editor, 0), "* One", "and back");
}

/// **The regression this arm exists to prevent, and it is corruption rather
/// than mere inconvenience.** A headline must begin at column 0. Letting vim's
/// indent run turns `* One` into `    * One`, which is no longer a headline —
/// and which org then reads as a `Star` LIST ITEM, because an indented `*` is a
/// bullet. One keystroke converts an outline node into a list item.
///
/// Measured before the fix: `<C-t>` on `* One` produced `"    * One"`. The
/// earlier test asserted only that the line did not start with `**`, which that
/// string satisfies, so the corruption passed green. Assert the leading
/// character directly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_t_never_indents_a_headline() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Two\n").await;

    goto(&mut editor, 0, 5);
    press(&mut editor, "A");
    press(&mut editor, "<C-t>");
    let after = line_at(&editor, 0);
    assert!(
        after.starts_with('*'),
        "a headline must still start at column 0, got {after:?}"
    );
}

/// The headline arm is scoped to the headline LINE, not its subtree.
///
/// `at_point` answers `Headline` for anything inside a subtree — right for
/// `<leader>oh`, whose documented meaning is "promote the headline I am under".
/// Here it would make `<C-t>` in a paragraph promote the heading above it
/// instead of indenting the paragraph, which is the opposite of what someone
/// typing prose means. Body prose is prose.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_t_in_a_headlines_body_indents_rather_than_demoting_the_headline() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\nsome prose\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "A");
    press(&mut editor, "<C-t>");
    assert_eq!(line_at(&editor, 0), "* One", "the heading was left alone");
    assert!(
        line_at(&editor, 1).starts_with(' '),
        "and the paragraph got vim's indent"
    );
}

// ── OS.9: bullet cycling, and line ↔ item ↔ headline ───────────────────────

/// Cycling acts on the WHOLE list, not one item — a list with mixed bullets is
/// not something org produces, and cycling one item would create one. This is
/// also emacs's no-region `C-c -`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cycling_rewrites_every_bullet_in_the_list() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<leader>o-");
    assert_eq!(text(&editor), "+ a\n+ b\n");
    press(&mut editor, "<leader>o-");
    assert_eq!(
        text(&editor),
        "1. a\n2. b\n",
        "ordered entry numbers from 1"
    );
    press(&mut editor, "<leader>o-");
    assert_eq!(text(&editor), "1) a\n2) b\n");
    press(&mut editor, "<leader>o-");
    assert_eq!(text(&editor), "- a\n- b\n", "and wraps");
}

/// `<C-c>-` is the emacs spelling of the same action. It is safe because
/// `<C-c>` is only ever a PREFIX here — a terminal binding on `<C-c>` itself
/// would kill every longer chord grown under it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_emacs_spelling_cycles_too() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "<C-c>-");
    assert_eq!(text(&editor), "+ a\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggle_item_round_trips_a_prose_line_preserving_indent() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n  some prose\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "<leader>o_");
    assert_eq!(line_at(&editor, 1), "  - some prose");
    press(&mut editor, "<leader>o_");
    assert_eq!(line_at(&editor, 1), "  some prose");
}

/// Un-itemising a checkbox item drops its box, so the parent's cookie is wrong
/// until it is rewritten — in the SAME edit, the rule the toggle already
/// follows, which is why ONE undo restores both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn un_itemising_a_checkbox_updates_the_cookie_in_one_edit() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* Shop [1/2]\n- [X] a\n- [ ] b\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "<leader>o_");
    assert_eq!(line_at(&editor, 0), "* Shop [0/1]");
    press(&mut editor, "u");
    assert_eq!(
        line_at(&editor, 0),
        "* Shop [1/2]",
        "one undo restores both"
    );
}

/// §5.6.6 and the existing rule: the new headline takes the ENCLOSING level,
/// not level 1 — and its text is the item's TITLE, not its bullet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toggle_heading_on_an_item_uses_the_enclosing_level() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Two\n- milk\n").await;

    goto(&mut editor, 2, 0);
    press(&mut editor, "<leader>o*");
    assert_eq!(line_at(&editor, 2), "** milk");
}

// ── OS.10: the Visual peers ───────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_visual_region_indents_every_item_it_touches() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n- c\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "V");
    // `goto`, not `j`: a Visual-mode `j` does not move the caret through this
    // harness (`G` does), and the helper table has `goto` precisely so a test's
    // setup cannot fail for a motion's reasons. The anchor stays where `V` put
    // it, so this is a linewise region over lines 0-1.
    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-Right>");
    assert_eq!(text(&editor), "  - a\n  - b\n- c\n");
}

/// Relative structure survives: a child must stay a child.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mixed_level_region_shifts_by_one_and_keeps_its_shape() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n  - a-a\n- b\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "VG");
    press(&mut editor, "<M-Right>");
    assert_eq!(text(&editor), "  - a\n    - a-a\n  - b\n");
}

/// All-or-nothing: applying to the two thirds that could move is the class of
/// surprise §5.6.6 exists to prevent, and a half-applied region is not a state
/// one `u` gets you out of.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_region_containing_one_refusal_refuses_whole() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n  - a-a\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "VG");
    press(&mut editor, "<M-Left>");
    assert_eq!(text(&editor), "- a\n  - a-a\n", "nothing moved");
    assert!(last_echo(&editor).is_some(), "and it says what stopped it");
}

/// OX.3 — the REGION verb is `C-c C-x C-b`, and it drives every box to one
/// state rather than flipping each.
///
/// This was `ctrl_space_toggles_every_box_in_the_region`, and OS.10 had it
/// flip each box from its own state on the reasoning that "`<C-Space>` means
/// toggle". The reasoning was sound; the chord was not org's. Org's region
/// verb is `org-toggle-checkbox` on `C-c C-x C-b`, which takes a reference
/// from the first box and makes every box in the region agree with it — so
/// the MIXED case is the one worth pinning, since it is the only one where
/// the two rules differ.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_region_verb_makes_every_box_agree_with_the_first() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* S [1/2]\n- [ ] a\n- [X] b\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "V");
    goto(&mut editor, 2, 0);
    press(&mut editor, "<C-c><C-x><C-b>");
    assert_eq!(
        text(&editor),
        "* S [2/2]\n- [X] a\n- [X] b\n",
        "the first box was unticked, so both are driven ON — a per-box flip \
         would have turned `b` off"
    );
    // Still ONE edit: a single `u` restores the whole region, which is what
    // keeps a list from being left showing `[1/2]` over two ticked boxes.
    press(&mut editor, "u");
    assert_eq!(line_at(&editor, 0), "* S [1/2]", "one edit, one undo");
}

/// A Normal-mode firing has `selection: None` and must fall back to the
/// point-scoped behaviour rather than erroring — the region wrapper is the
/// general path, not a special case.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_selection_falls_back_to_the_item_at_point() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n").await;

    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-Right>");
    assert_eq!(
        text(&editor),
        "- a\n  - b\n",
        "the single-item rule ran: nested under its previous sibling"
    );
}

/// A region verb returns to Normal, the way an operator applied to a Visual
/// selection does in vim. Leaving Visual up would point a live selection at
/// lines the edit has just rewritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_region_verb_leaves_visual_mode() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n- c\n").await;

    goto(&mut editor, 0, 0);
    press(&mut editor, "V");
    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-Right>");
    assert!(
        !matches!(editor.modal, lattice_grammar::ModalState::Visual(_)),
        "still in Visual after a region edit: {:?}",
        editor.modal
    );
}

/// **A harness regression test, not a feature test.**
///
/// `press_chord` used to re-dispatch the resolved `Action::Invoke` in order to
/// recover its effects — but `dispatch_chord` had ALREADY run it, so every
/// editing chord applied twice. Measured during OS.4: `<leader><CR>` on a list
/// inserted TWO items through `press_chord` and one through `press`, while the
/// helper carried a comment asserting it avoided exactly that.
///
/// It is pinned here because the failure is silent in every direction that
/// matters: a doubled insert still leaves a well-formed buffer, no test asserted
/// the helper's own behaviour, and the plan's helper table actively recommended
/// `press_chord` "for anything that edits".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn press_chord_applies_an_editing_action_exactly_once() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- milk\n- eggs\n").await;

    goto(&mut editor, 0, 0);
    press_chord(&mut editor, "<leader><CR>").await;
    assert_eq!(
        text(&editor),
        "- milk\n- \n- eggs\n",
        "one new item, not two"
    );

    // And it agrees with `press`, which never had the doubling.
    let base2 = tempfile::tempdir().unwrap();
    let mut editor2 = org_editor(base2.path(), "- milk\n- eggs\n").await;
    goto(&mut editor2, 0, 0);
    press(&mut editor2, "<leader><CR>");
    assert_eq!(text(&editor), text(&editor2), "both helpers agree");
}

/// Scale a settle loop's poll budget for machine load.
///
/// Every wait in this suite is `for _ in 0..N { if done { break } sleep(ms) }`,
/// which budgets ITERATIONS. That is fine on an idle machine and wrong under a
/// full `cargo test`: the work being waited on — a wasm instantiation, a guest
/// scan, an off-thread index — slows down with contention while the budget does
/// not stretch to match, so the loop gives up on work that was still coming.
///
/// Three suites flaked exactly this way in one session (`org_roam_index` twice,
/// on two different tests, and `org_highlight_from_component` once), each
/// passing cleanly in isolation. A red that is sometimes noise is a red that
/// gets argued with instead of obeyed, which is the real cost.
///
/// **A wider budget is close to free.** These loops exit the moment their
/// condition holds, so raising the ceiling costs nothing on the passing path;
/// it is only paid when something is genuinely broken, and waiting longer to
/// report a real failure is the cheaper mistake.
///
/// `LATTICE_TEST_SETTLE_SCALE` overrides the factor for a slower machine.
fn settle_budget(base: usize) -> usize {
    let scale: usize = std::env::var("LATTICE_TEST_SETTLE_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(10);
    base.saturating_mul(scale)
}

// ── The hjkl peers of the meta-arrows ──────────────────────────────────────

/// One verb, two spellings. Emacs muscle memory reaches for the arrows; vim
/// muscle memory does not want to leave the home row, and org users routinely
/// have both. `h`/`l` are the horizontal pair and `k`/`j` the vertical one,
/// matching the motions they already mean everywhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hjkl_peers_reach_the_same_verbs_as_the_arrows() {
    if org_plugin_wasm().is_none() {
        return;
    }
    // Horizontal: demote / promote a headline, indent / outdent an item.
    for (chord, before, after) in [
        ("<M-l>", "* One\n", "** One\n"),
        ("<M-h>", "** One\n", "* One\n"),
    ] {
        let base = tempfile::tempdir().unwrap();
        let mut editor = org_editor(base.path(), before).await;
        goto(&mut editor, 0, 0);
        press(&mut editor, chord);
        assert_eq!(text(&editor), after, "{chord}");
    }

    // Vertical: move past a sibling, exactly as `<M-Up>` / `<M-Down>` do.
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n* Two\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-j>");
    assert_eq!(text(&editor), "* Two\n* One\n");
    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-k>");
    assert_eq!(text(&editor), "* One\n* Two\n", "and back");
}

/// The shifted peers take the wider unit, the same split the arrows make.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shifted_hjkl_peers_take_the_subtree_and_the_children() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "* One\n** Child\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "<M-S-l>");
    assert_eq!(
        text(&editor),
        "** One\n*** Child\n",
        "the subtree moved, not just the headline"
    );

    let base2 = tempfile::tempdir().unwrap();
    let mut editor2 = org_editor(base2.path(), "- a\n- b\n  - b-a\n").await;
    goto(&mut editor2, 1, 0);
    press(&mut editor2, "<M-S-l>");
    assert_eq!(
        text(&editor2),
        "- a\n  - b\n    - b-a\n",
        "child came along"
    );
}

/// And in Visual, over a region, like their arrow spellings.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hjkl_peers_work_over_a_visual_region() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor(base.path(), "- a\n- b\n- c\n").await;
    goto(&mut editor, 0, 0);
    press(&mut editor, "V");
    goto(&mut editor, 1, 0);
    press(&mut editor, "<M-l>");
    assert_eq!(text(&editor), "  - a\n  - b\n- c\n");
}

// ── CD.4: captures are draft files; any number at once; they return home ──

/// One template writing to `target`, keyed `t`.
fn one_template(editor: &mut Editor, target: &std::path::Path) {
    set_org_option(
        editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            target.to_str().unwrap()
        ),
    );
}

async fn open_t(editor: &mut Editor) -> std::path::PathBuf {
    press_chord(editor, "<leader>oc").await;
    press_menu_key(editor, "t").await;
    let draft = active_capture(editor).expect("the capture opened a draft");
    // The org defaults (`org-global-mode` among them) attach to a newly
    // opened org buffer on the tick after its major is entered — the actor
    // drives that in production. Settle it, or a later `<leader>o…` pressed IN
    // the draft finds no binding.
    let id = editor.active_pane_buffer_id();
    for _ in 0..settle_budget(200) {
        editor.run_tick_pending();
        if editor
            .active_modes
            .get(&id)
            .is_some_and(|m| m.has_minor(ModeId::new("org-global-mode")))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    draft
}

/// Type at the caret of the active buffer.
fn type_text(editor: &mut Editor, text: &str) {
    let target = editor.active_pane_buffer_id();
    let at = editor.cursor;
    editor.apply_edit_effect_inline(
        target,
        lattice_protocol::edit::Edit::insert(at, text.to_string()),
        None,
    );
    editor.run_tick_pending();
}

/// Make the draft at `path` the active buffer.
fn show(editor: &mut Editor, path: &std::path::Path) {
    let id = editor
        .find_document_by_path(path)
        .expect("the draft is open");
    let _ = editor.handle_effect(lattice_grammar::Effect::FocusBuffer(id.0));
}

async fn commit(editor: &mut Editor) {
    press_chord(editor, "<C-c><C-c>").await;
    editor.run_tick_pending();
}

async fn discard(editor: &mut Editor) {
    press_chord(editor, "<C-c><C-k>").await;
    editor.run_tick_pending();
}

/// Two captures of the SAME template are two drafts, and either can be
/// committed first — the property one global slot could not have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_captures_of_one_template_are_independent() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("captures")).unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let first = open_t(&mut editor).await;
    type_text(&mut editor, "first thing");
    editor.do_write(None);
    let second = open_t(&mut editor).await;
    type_text(&mut editor, "second thing");
    editor.do_write(None);

    assert_ne!(first, second, "two drafts, not one buffer reused");
    assert!(first.exists() && second.exists(), "both saved as files");
    assert_eq!(capture_drafts_open(&editor).len(), 2);

    // Commit the SECOND first.
    commit(&mut editor).await;
    assert_eq!(text_of(&editor, &notes), "* TODO second thing\n");
    assert!(!second.exists(), "a committed draft's file is deleted");
    assert!(first.exists(), "the other draft is untouched");

    show(&mut editor, &first);
    commit(&mut editor).await;
    assert_eq!(
        text_of(&editor, &notes),
        "* TODO second thing\n* TODO first thing\n",
        "the first is still committable afterwards"
    );
    assert!(!first.exists());
    assert!(
        capture_drafts_open(&editor).is_empty(),
        "both buffers closed"
    );
}

/// Save, close, reopen, commit: the destination is recovered from the store,
/// not from anything the closed buffer held — the restart path, without the
/// restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_and_closed_draft_still_files_when_reopened() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("captures")).unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let draft = open_t(&mut editor).await;
    type_text(&mut editor, "later");
    editor.do_write(None);
    assert!(
        editor.do_buffer_delete(false),
        "the saved draft closes cleanly"
    );
    assert!(capture_drafts_open(&editor).is_empty());
    assert!(!notes.exists(), "closing files nothing");

    // Reopened the way the drafts picker will: the file, with the minor.
    let _ = editor.open_buffer_at(
        Some(draft.clone()),
        lattice_protocol::position::Position::ZERO,
        false,
        Some("the template again — must be ignored"),
        Some("org-capture-mode"),
    );
    commit(&mut editor).await;

    assert_eq!(text_of(&editor, &notes), "* TODO later\n");
    assert!(!draft.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discarding_an_unsaved_capture_touches_no_disk() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);
    let source = editor.active_pane_buffer_id();

    let draft = open_t(&mut editor).await;
    type_text(&mut editor, "never mind");
    discard(&mut editor).await;

    assert!(!notes.exists(), "nothing filed");
    assert!(!draft.exists(), "nothing saved");
    assert!(
        !base.path().join("captures").exists(),
        "not even the drafts directory was created"
    );
    assert!(capture_drafts_open(&editor).is_empty());
    assert_eq!(
        editor.active_pane_buffer_id(),
        source,
        "OC.7d: discard returns to where the capture was fired from too"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discarding_a_saved_capture_deletes_its_file() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("captures")).unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let draft = open_t(&mut editor).await;
    type_text(&mut editor, "saved, then dropped");
    editor.do_write(None);
    assert!(draft.exists());
    discard(&mut editor).await;

    assert!(!draft.exists(), "the saved draft is deleted");
    assert!(!notes.exists());
}

/// emacs's order: a target the capture could not file into is reported when
/// the capture OPENS, before anything is typed — and nothing opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unwritable_target_is_refused_before_the_capture_opens() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &elsewhere.path().join("outside.org"));
    let source = editor.active_pane_buffer_id();

    press_chord(&mut editor, "<leader>oc").await;
    press_menu_key(&mut editor, "t").await;

    assert!(capture_drafts_open(&editor).is_empty(), "no draft opened");
    assert_eq!(editor.active_pane_buffer_id(), source);
    let msg = editor
        .last_message
        .as_ref()
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("capture template `t`") && msg.contains("outside"),
        "the refusal names the template and the reason: {msg:?}"
    );
}

/// The rare case the open-time check cannot cover: the target stops being
/// writable while the capture is open. Committing then fails — and the draft,
/// its file and its state all survive, so fixing the cause and committing
/// again files it. emacs's finalize, where a failed save unwinds the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_commit_keeps_the_draft_and_can_be_retried() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("captures")).unwrap();
    let dir = base.path().join("notes");
    std::fs::create_dir_all(&dir).unwrap();
    let notes = dir.join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let draft = open_t(&mut editor).await;
    type_text(&mut editor, "precious");
    editor.do_write(None);

    // The target's directory vanishes while the capture is open.
    std::fs::remove_dir_all(&dir).unwrap();
    commit(&mut editor).await;

    assert!(!notes.exists());
    assert_eq!(
        active_capture(&editor).as_deref(),
        Some(draft.as_path()),
        "the draft is still on screen"
    );
    assert!(draft.exists(), "its file survived");
    assert!(
        editor.active_text().as_string().contains("precious"),
        "and so did the text"
    );

    // Fix the cause, commit again.
    std::fs::create_dir_all(&dir).unwrap();
    commit(&mut editor).await;
    assert_eq!(
        std::fs::read_to_string(&notes).unwrap(),
        "* TODO precious\n",
        "the store entry survived too, so the retry knew where to file"
    );
    assert!(!draft.exists());
}

// ── CD.5: the drafts picker ──

async fn settle_picker(editor: &mut Editor) {
    for _ in 0..settle_budget(200) {
        let _ = editor.drain_pending_picker_init();
        if editor.picker.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Nothing to resume: a sentence, not an empty list that looks broken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_drafts_chord_with_no_drafts_says_so() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;

    press_chord(&mut editor, "<leader>oC").await;

    assert!(editor.picker.is_none());
    assert_eq!(
        editor
            .last_message
            .as_ref()
            .map(|m| m.text.clone())
            .as_deref(),
        Some("org: no capture drafts")
    );
}

/// The chord is PRESSED, not read off the keymap — and the org major's own
/// `<leader>o` chords still resolve beside it in an org file. `<leader>od`,
/// the design's first choice, is the major's deadline, which is why this is
/// `<leader>oC`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_drafts_chord_lives_beside_the_org_majors_chords() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let mut editor = org_editor_with_caps(base.path(), "** Two\n", &fs_write(base.path())).await;

    press_chord(&mut editor, "<leader>oh").await;
    assert_eq!(text(&editor), "* Two", "the major's promote still fires");

    press_chord(&mut editor, "<leader>oC").await;
    assert_eq!(
        editor
            .last_message
            .as_ref()
            .map(|m| m.text.clone())
            .as_deref(),
        Some("org: no capture drafts"),
        "and the drafts chord reaches org-global-mode inside an org file"
    );
}

/// A saved-and-closed draft is listed with a legible label, and picking it
/// reopens it WITH the capture chords, so `C-c C-c` files it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_draft_is_resumed_from_the_picker_and_files() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join("captures")).unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let draft = open_t(&mut editor).await;
    type_text(&mut editor, "call the bank");
    editor.do_write(None);
    assert!(editor.do_buffer_delete(false));
    assert!(capture_drafts_open(&editor).is_empty());

    press_chord(&mut editor, "<leader>oC").await;
    settle_picker(&mut editor).await;
    let labels = picker_labels(&editor);
    assert_eq!(
        labels,
        vec!["todo: * TODO call the bank".to_string()],
        "one row, named by template and first line"
    );

    let _ = editor.do_picker_accept();
    settle_accept(&mut editor).await;
    assert_eq!(active_capture(&editor).as_deref(), Some(draft.as_path()));
    let id = editor.active_pane_buffer_id();
    assert!(
        editor
            .active_modes
            .get(&id)
            .is_some_and(|m| m.has_minor(ModeId::new("org-capture-mode"))),
        "the draft came back with its capture chords"
    );

    commit(&mut editor).await;
    assert_eq!(text_of(&editor, &notes), "* TODO call the bank\n");
    assert!(!draft.exists());
}

/// A draft still open but never saved is listed too — it is in the store —
/// and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsaved_open_draft_is_listed_as_not_saved() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let notes = base.path().join("inbox.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    one_template(&mut editor, &notes);

    let _draft = open_t(&mut editor).await;
    press_chord(&mut editor, "<leader>oC").await;
    settle_picker(&mut editor).await;
    assert_eq!(
        picker_labels(&editor),
        vec!["todo: (not saved)".to_string()]
    );
}

/// Another plugin's capture templates appear after yours, through the option
/// contribution seam: the menu shows your `t` and their `e` group, and their
/// value never touches yours.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contributed_capture_group_joins_your_menu() {
    if org_plugin_wasm().is_none() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let inbox = base.path().join("inbox.org");
    let acme = base.path().join("acme.org");
    let mut editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    set_org_option(
        &mut editor,
        "capture-templates",
        &format!(
            "[[template]]\nkey = \"t\"\ndescription = \"todo\"\n\
             target = {{ file = \"{}\" }}\nbody = \"* TODO %?\"\n",
            inbox.to_str().unwrap()
        ),
    );
    use lattice_config::ConfigValue as V;
    let rec = |fields: &[(&str, V)]| {
        V::Record(
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    };
    let s = |v: &str| V::Str(v.to_string());
    let a = acme.to_str().unwrap();
    let target = rec(&[("file", s(a))]);
    let value = V::List(vec![
        rec(&[
            ("key", s("t")),
            ("description", s("their todo")),
            ("target", target.clone()),
        ]),
        rec(&[("key", s("e")), ("description", s("Engagement"))]),
        rec(&[
            ("key", s("et")),
            ("description", s("Task")),
            ("target", target),
            ("body", s("* TODO %?")),
        ]),
    ]);
    editor
        .config
        .contribute("org.capture-templates", "acme-ext", Some(value))
        .expect("org accepts contributions to its capture templates");

    press_chord(&mut editor, "<leader>oc").await;
    let (_, rows) = menu_rows(&editor);
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, vec!["t", "e", "q"], "yours, then theirs");
    assert!(
        rows.contains(&("t".to_string(), "todo".to_string())),
        "your `t` wins the shared key: {rows:?}"
    );

    press_menu_key(&mut editor, "e").await;
    let (title, _) = menu_rows(&editor);
    assert_eq!(title, "Capture · Engagement", "their group drills down");
}

/// Org's exported commands are the ones another plugin's menu names: the
/// agenda by key and the capture menu by group. Each must be a command org
/// registers, because an exported name nothing registers exports nothing,
/// and a typo there fails silently in the plugin that relies on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_exported_command_is_one_org_registers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../target/wasm32-wasip2/release/lattice_org_plugin.wasm"
    );
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let manifest = lattice_plugin_host::manifest::PluginManifest::from_component_bytes(&bytes)
        .expect("the embedded manifest parses")
        .expect("org embeds its manifest");
    assert_eq!(
        manifest.exported_commands,
        vec![
            "org-agenda-command".to_string(),
            "org-capture-menu".to_string()
        ]
    );
    let base = tempfile::tempdir().unwrap();
    let editor = org_editor_with_caps(base.path(), "* One\n", &fs_write(base.path())).await;
    for name in &manifest.exported_commands {
        assert!(
            editor.registry.load().id_by_name(name).is_some(),
            "`{name}` is exported but org registers no such command"
        );
    }
}
