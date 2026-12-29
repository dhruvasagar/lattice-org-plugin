//! The reference org language plugin.
//!
//! Implements the `language-plugin` world: imports `register-language`,
//! exports `register-languages`. The grammar is compiled to wasm by this
//! crate's build.rs and baked in with `include_bytes!`; the queries ship as
//! source and are compiled host-side at registration, so a malformed one
//! fails at load naming the file.
//!
//! OM.2 adds the third seam: `modes`, declaring `org-mode` as the MAJOR for
//! the language registered above. Until majors crossed the seam a `.org` file
//! opened in `text-mode` however good the grammar was, because
//! `major_mode_id_for_lang` is a hand-written match over the `Lang` enum and
//! has no arm for a language the host has never heard of.
//!
//! OM.3 adds the fourth: `grammar`, contributing the promote/demote actions
//! and binding them in `org-mode`'s own keymap layer. This is where the plugin
//! starts EDITING — the actions read the buffer through the `borrow<document>`
//! handle `apply-action` receives and return `Effect::ApplyEdit`.

// The manifest the editor reads before it loads this component, embedded as
// the `lattice-manifest` custom section — the `.wasm` is the whole plugin, and
// there is no `plugin.toml` to copy or keep in step. Written as the section
// directly rather than with `lattice_plugin_sdk::manifest!`, which arrives in
// plugin-API 0.3.1; switch once that is the floor.
//
// `provides` — every seam org contributes. Order is cosmetic except at one
// point: `config` comes BEFORE `theme` on purpose. Both drain at rank 0 and the
// sort is stable, so this order is what lets `register-theme-elements` read
// `org.todo-keywords` and `org.todo-keyword-styles` rather than silently
// falling back to the defaults (TK.3/TK.5). `signs` + `decorations` draw the
// agenda's bulk marks (OA.30); `completion-source` is org-roam nodes inside
// `[[…]]` (OR.7); `transient-source` the capture menu (OC.3); `events` the
// clock's session, minute wake and modeline segment (OC.6).
//
// `default_modes` publishes the enablement request for each mode named. A mode
// not listed registers and never activates — `auto_activatable_minors` filters
// on enablement BEFORE policy — which is how `org-table-mode` shipped dead
// until 2026-08-30. `org-agenda-mode` stays off: the agenda's major is
// `multibuffer-mode`, so the provider that builds the view activates it.
//
// `capabilities` — where org may write follows the user's own configuration
// (PMF.8): `org.directory` (default `~/org`, emacs's `org-directory`) and
// `org.roam-directory` (default `~/org-roam`, emacs's
// `org-roam-directory`). Archive, refile and capture write to files other than
// the one you are in, and the host checks each target against these grants.
// The defaults here must match the options' registered defaults below — the
// loader warns if they drift. `state:write` is the plugin store, where each
// capture records its target and caller (CD.4).
//
// `editor_capabilities` — the grammar seam is capability-gated: without
// `tree-sitter` every motion, text object and action gets a `none` tree handle
// and org silently falls back to matching `*` at line starts (OT.4).
//
// `min_lattice` — plugin API 0.12.0, the generation whose `display-buffer` says
// where with a `placement` and names its `source`, is 0.10.16; plugin API
// 0.11.0, whose `mode-declaration`
// carries `implies`, is 0.10.14; plugin API 0.10.0, whose `picker-source-spec`
// names the history a source lists, is 0.10.13; plugin API 0.9.0, whose
// `mode-declaration` carries the capture buffer's form, is 0.10.12; a prompt's completion list
// (`open-prompt-payload.completion`, plugin API 0.8.0), which the tags prompt
// completes from, is 0.10.10; option
// contributions (`accept-contributions`), which other plugins add agenda files
// and templates through, are 0.10.6; `llm-tools`, the
// seam the assistant's tools are offered through, is 0.10.1; `ui.notify`,
// which the roam scan reports through, 0.9.14.
// Embedded manifests and option-bound grants came earlier, in 0.9.11 (0.9.10
// was never released: the tree carried it, the release skipped it).
//
// Embedded with the SDK's `manifest!` (lattice-plugin-sdk 0.5.0), which writes
// the `lattice-manifest` custom section on wasm targets only — the hand-rolled
// `unsafe(link_section)` static it replaces was emitted on every target.
// `version` is the crate's own, so `:plugins` shows the release that is
// installed and a bump in Cargo.toml is the only place it changes.
lattice_plugin_sdk::manifest!(concat!(
    "version = \"",
    env!("CARGO_PKG_VERSION"),
    "\"\n",
    r#"
id = "org"
provides = [
    "language", "modes", "grammar", "media", "scanned-excerpt-source",
    "multibuffer-view-source", "picker-source", "signs", "decorations",
    "completion-source", "transient-source", "help", "config", "theme", "events",
    "llm-tools",
]
default_modes = [
    "org-todo-mode", "org-global-mode", "org-table-mode", "org-babel-mode", "org-export-mode",
]
capabilities = [
    "fs:write:{org.directory|~/org}",
    "fs:write:{org.roam-directory|~/org-roam}",
    "fs:write:{org.babel.tangle-directories}",
    "fs:write:{org.export.directories}",
    "proc:spawn:{org.babel.languages:command}",
    "proc:spawn:{org.export.latex-pdf-process:command}",
    "state:write",
]
editor_capabilities = ["tree-sitter"]
mode_gates = { "org-babel-mode" = "org.babel.enabled", "org-export-mode" = "org.export.enabled" }
exported_commands = ["org-agenda-command", "org-capture-menu"]
min_lattice = "0.10.16"
"#
));

// A plugin that provides TWO seams needs a world that imports both, and a
// component implements exactly one world. Bundled plugins get theirs written
// into lattice's own `wit/` (`auto-pair-plugin` imports six interfaces) — but
// an EXTERNAL plugin cannot add a world to someone else's package.
//
// It does not need to. WIT `include` composes worlds, and `wit-bindgen`
// resolves an `inline` package against the interfaces found at `path`, so the
// plugin declares its own world locally and gets ONE `Guest` trait carrying
// both exports. Nothing in lattice changes to allow it.
//
// Three details, each of which is a build error if missed:
//   * `include` needs the VERSION (`@0.12.0`) — the resolver knows
//     `lattice:plugin-host@0.12.0`, not `lattice:plugin-host`.
//   * `generate_all` — without it wit-bindgen demands a `with` mapping for
//     every interface reached through the include.
//   * the inline package needs its own name, distinct from lattice's.
wit_bindgen::generate!({
    inline: r#"
        package lattice:org-plugin@0.1.0;
        world org-plugin {
            include lattice:plugin-host/language-plugin@0.12.0;
            include lattice:plugin-host/help-plugin@0.12.0;
            include lattice:plugin-host/modes-plugin@0.12.0;
            include lattice:plugin-host/grammar-plugin@0.12.0;
            include lattice:plugin-host/config-plugin@0.12.0;
            include lattice:plugin-host/media-plugin@0.12.0;
            // OM.A1: the agenda seam. Its three exports (`extensions` /
            // `begin` / `scan`) sit at WORLD level, so they land on the same
            // `Guest` trait as `register-languages` rather than behind an
            // interface — which is why they read differently below.
            include lattice:plugin-host/scanned-excerpt-source-plugin@0.12.0;
            // OM.11: refile's target list. NOT `include
            // picker-source-plugin` — that world also imports `logging`, and
            // a component's imports must ALL be satisfiable on EVERY seam's
            // linker it is instantiated against, including the grammar seam's
            // SYNC one. `logging` is deliberately absent there, so that the
            // "no logging reachable from the grammar hot path" invariant is
            // structural rather than a matter of discipline. Declaring only
            // what the source actually uses keeps it that way.
            import lattice:plugin-host/host-services@0.12.0;
            // TK.3: one theme element per TODO state. NOT `include
            // theme-plugin` — that world imports `logging` too, and this
            // component is instantiated against the grammar seam's sync
            // linker where `logging` is absent. Same scar as the three
            // seams below; the export sits at world level, so it lands on
            // the same `Guest` trait as `register-languages`.
            import lattice:plugin-host/theme@0.12.0;
            export register-theme-elements: func();
            // OA.30: the agenda's bulk marks paint into the gutter. Two
            // seams, both exported BARE for the scar the comments above
            // record — `decorations-plugin` and `sign-plugin` each import
            // `logging`, and every import a component declares must be
            // satisfiable on EVERY linker it is instantiated against,
            // including the grammar seam's sync one where `logging` is
            // deliberately absent. `signs` declares what a mark looks like,
            // once; `decorations` says which lines carry one, on every
            // refresh.
            import lattice:plugin-host/signs@0.12.0;
            export register-signs: func();
            export lattice:plugin-host/decorations@0.12.0;
            // OR.5b: the registry a picker plugin declares its sources
            // through. NOT `include picker-source-plugin` — that world also
            // imports `logging`, and this component is instantiated against
            // the grammar seam's sync linker where `logging` is absent. Same
            // scar as the seams below.
            import lattice:plugin-host/picker-registry@0.12.0;
            export lattice:plugin-host/picker-source@0.12.0;
            export register-picker-sources: func();
            // MV.3: the agenda is org's view, so org declares it. NOT
            // `include multibuffer-view-plugin` — that world imports
            // `logging`, and every import a component declares must be
            // satisfiable on EVERY linker it is instantiated against,
            // including the grammar seam's sync one where `logging` is
            // deliberately absent. Same scar as the seams above: OC.2 added
            // one `logging::log` call and the WHOLE plugin stopped
            // instantiating.
            import lattice:plugin-host/multibuffer-view-registry@0.12.0;
            export lattice:plugin-host/multibuffer-view-source@0.12.0;
            export register-multibuffer-views: func();
            // OR.7: org-roam nodes inside an `[[…]]` link. NOT `include
            // completion-source-plugin` — that world imports `logging` too,
            // and every import a component declares must be satisfiable on
            // EVERY linker it is instantiated against, including the grammar
            // seam's sync one where `logging` is deliberately absent. Same
            // scar as `picker-source` and `transient-source` above.
            export lattice:plugin-host/completion-source@0.12.0;
            // OC.3: the capture menu. Exported bare for the SAME reason
            // `picker-source` is — `transient-source-plugin` imports
            // `logging` and `project`, and an import a component declares
            // must be satisfiable on EVERY linker it is instantiated
            // against, including the grammar seam's sync one where
            // `logging` is deliberately absent. That is not a theoretical
            // constraint: OC.2 added one `logging::log` call, the component
            // started importing `logging`, and the WHOLE plugin stopped
            // instantiating.
            export lattice:plugin-host/transient-source@0.12.0;
            // OC.6: the clock's async side. NOT `include events-plugin` — that
            // world also imports `logging` and `project`, and every import a
            // component declares must be satisfiable on EVERY linker it is
            // instantiated against, including the grammar seam's sync one where
            // `logging` is deliberately absent. Same reasoning, and the same
            // scar, as `picker-source` and `transient-source` above.
            //
            // `events` gives the clock `wake-every` (the minute tick) and
            // `subscribe`; `ui` gives it the modeline segment. Both are on the
            // sync grammar linker too, for the reason just stated — and both
            // REFUSE there, because the store the grammar seam runs in carries
            // neither a wake nor a modeline context. That is where "the clock's
            // session is off the keystroke path" (design D6) is actually
            // enforced.
            import lattice:plugin-host/events@0.12.0;
            import lattice:plugin-host/ui@0.12.0;
            use lattice:plugin-host/types@0.12.0.{event};
            use lattice:plugin-host/events@0.12.0.{wake-id};
            export register-events: func();
            export on-event: func(handler: u32, ev: event);
            export on-wake: func(id: wake-id);
            // AT.7: org's tools for the assistant. `host-services`, which a
            // call reads through, is imported above; the host makes this
            // seam's store read-only whatever the fs grant says, so a tool
            // proposes edits rather than writing them.
            export lattice:plugin-host/llm-tools@0.12.0;
        }
    "#,
    path: "wit",
    world: "org-plugin",
    generate_all,
});

mod agenda;
mod agenda_args;
mod agenda_custom_commands;
mod agenda_log;
mod agenda_marks;
mod agenda_match;
mod agenda_sections;
mod agenda_watch;
mod archive;
// OB.4: running source blocks — the whole of `org-babel-mode`.
mod babel;
// HTML, Markdown and LaTeX export: the whole of `org-export-mode`.
mod capture;
mod capture_drafts;
mod capture_flow;
mod capture_target;
mod capture_templates;
mod checkbox;
// The chooser: one `.org` file in a folder, guessed from the buffer and the
// running clock, for capture groups with `choose`.
mod chooser;
mod clock;
mod clock_scan;
mod config_shape;
mod datetree;
mod export;
mod habit_graph;
mod habit_row;
mod habit_stats;
mod headline;
mod history;
mod links;
mod llm_tools;
// OS.3: what a list item IS — bullet shape, nesting, extent, numbering. The
// model every list verb reads, and the one `checkbox.rs` now sits on.
mod list;
mod org_date;
// OA.25: the line below a headline, and the rules for writing one field of it
// without destroying the others.
mod allowed_values;
mod complete;
mod filetags;
mod planning;
mod tag_vocabulary;
// OE.1: an entry's `:PROPERTIES:` drawer — where it starts, and the edit that
// writes one key of it without disturbing the others.
mod properties;
mod refile;
mod repeat;
// OR.4: what makes a file's contents into roam nodes — the pure half.
mod roam;
// OR.4: the thin tree half — where the headlines and drawers are.
mod roam_backlinks;
// OR.11a: `${title}` / `${slug}` / `${id}`. Committed at OR.11a and never
// compiled — this `mod` line is the whole of the bug that left every
// template-made note carrying a literal `${title}`.
mod roam_capture;
mod roam_complete;
// OR.10: the journal — a date names exactly one file, and this is the
// arithmetic that turns one into the other.
mod roam_dailies;
mod roam_find;
// OR.11b: what a new roam note starts as.
mod roam_index;
mod roam_insert;
mod roam_scan;
mod roam_templates;
mod roam_tree;
mod template_body;
mod time_format;
mod timestamp;
mod todo;
mod tree;

use exports::lattice::plugin_host::grammar_callbacks::Guest as GrammarCallbacks;
use exports::lattice::plugin_host::media::Guest as MediaProducer;
use exports::lattice::plugin_host::picker_source::Guest as PickerSource;
use lattice::plugin_host::buffer::Document;
use lattice::plugin_host::config::{get_option, register_option, OptionType};
use lattice::plugin_host::theme::{
    register_element, set_element_override, ColorRef, ModifierSet, StyleSpec as ThemeStyleSpec,
};
// OC.6: the clock's async side — `events` for the minute wake, `ui` for the
// modeline segment. Both are also on the sync grammar linker (a component's
// imports must resolve on every linker it instantiates against) and both refuse
// there, which is where "off the keystroke path" is actually enforced.
use lattice::plugin_host::events;
use lattice::plugin_host::grammar::{register_action, register_motion, register_text_object};
use lattice::plugin_host::help::register_topic;
use lattice::plugin_host::host_services;
use lattice::plugin_host::language::{register_language, ConcealRule, LanguageSpec};
use lattice::plugin_host::modes::{
    register_mode, ActivationPolicy, BindingMode, FormKind, FormSpec, ModeCapabilities,
    ModeDeclaration, ModeKeymapBinding, ModeKind, ModeOptionOverride, OverridePriority,
};
use lattice::plugin_host::types::{
    ActionContext, ActionSpec, AppEffect, ArgDefault, ArgKind, ArgSpec, Args, DecorationContext,
    EchoLevel, EchoPayload, Edit, EditKind, Effect, EventFilter, EventKind, ExCommandContext,
    ExCommandSpec, FileAnchor, FormOutcome, LatencyClass, MediaBlock, MediaFit, MotionContext,
    MotionResult, MotionSpec, OpenProviderViewPayload, OperatorContext, Position, Range,
    SurfaceForm, TextObjectContext, TextObjectSpec, UiZone, WriteToFilePayload,
};
use lattice::plugin_host::ui;

/// Callback ids for `apply-action`. The guest chooses these; the host only
/// hands them back (§6 — a plugin cannot forge a `CommandId`).
const PROMOTE_HEADLINE: u32 = 1;
const DEMOTE_HEADLINE: u32 = 2;
const PROMOTE_SUBTREE: u32 = 3;
const DEMOTE_SUBTREE: u32 = 4;

/// Callback ids for `apply-motion` — a separate space from the action ids
/// above, since the host dispatches each export by its own callback number.
const NEXT_HEADLINE: u32 = 1;
const PREV_HEADLINE: u32 = 2;
const PARENT_HEADLINE: u32 = 3;

/// Callback ids for `apply-text-object`.
const INNER_HEADLINE: u32 = 1;
const AROUND_HEADLINE: u32 = 2;
const INNER_SUBTREE: u32 = 3;
const AROUND_SUBTREE: u32 = 4;

/// `<Tab>` / `<S-Tab>` (OM.5).
const CYCLE: u32 = 5;
const CYCLE_GLOBAL: u32 = 6;

/// Structural editing (OM.6).
const MOVE_SUBTREE_UP: u32 = 7;
const MOVE_SUBTREE_DOWN: u32 = 8;
const META_RETURN: u32 = 9;
const TOGGLE_HEADING: u32 = 10;

/// `org-todo-mode` (OM.7).
const TODO_CYCLE: u32 = 11;
const TODO_CYCLE_BACK: u32 = 12;
const PRIORITY_CYCLE: u32 = 13;
const SET_TAGS: u32 = 14;
/// The second half of `<leader>o:` — the host dispatches this with the
/// prompt's text once the user submits.
const SET_TAGS_SUBMIT: u32 = 15;

/// OA.26 — the two remaining consumers of OA.23's seam.
///
/// `org-agenda-goto` jumps from a row to the headline it came from;
/// `<` restricts the agenda to the file the row under the cursor lives in.
/// Both ask the seam the same question — "which file is this row from" — which
/// is why they land together.
const AGENDA_GOTO: u32 = 78;
/// OR.11b — the second hop of creating a note from a template: the menu row
/// dispatches this with the title and the chosen key.
const ROAM_CREATE_FROM_TEMPLATE: u32 = 80;
// OS.5: the `<M-S-CR>` variant, and its no-modifier peer.
//
// 90/91, not 81/82: action ids are hand-assigned and scattered through this
// file, and 81 was already `TODO_NOTE_SUBMIT` -- a collision the dispatch match
// reports only as an `unreachable pattern` warning, which is exactly how a new
// action silently never fires. Take the next values above the current maximum
// (`CAPTURE_QUESTION_SUBMIT` = 89) rather than the next visible gap.
const INSERT_TODO_HEADING: u32 = 90;
const INSERT_SUBHEADING: u32 = 91;
// OS.6: the meta-arrows. One gesture, two verbs, chosen by what is at point.
const META_LEFT: u32 = 92;
const META_RIGHT: u32 = 93;
const SHIFT_META_LEFT: u32 = 94;
const SHIFT_META_RIGHT: u32 = 95;
// OS.7: move an item or a subtree.
const META_UP: u32 = 96;
const META_DOWN: u32 = 97;
// OS.8: the Insert-mode peers. Separate ActionIds from META_LEFT/RIGHT because
// they DECLINE where those return `Effect::None` — see `insert_indent`.
const INSERT_INDENT: u32 = 98;
const INSERT_OUTDENT: u32 = 99;
// OS.9: bullet cycling, and the line <-> item axis.
const CYCLE_LIST_BULLET: u32 = 100;
const TOGGLE_ITEM: u32 = 101;

const AGENDA_FILTER_FILE: u32 = 79;

/// OA.25 — `<leader>os` / `<leader>od`, and their submit halves.
///
/// Four actions rather than two because collecting a date is asynchronous:
/// the chord returns `OpenPrompt` naming the submit action, the host runs the
/// minibuffer, and dispatches the submit with what was typed. The same
/// two-hop shape `org-set-tags` uses.
///
/// One pair per FIELD rather than one pair carrying a field argument, because
/// `on-submit-action` names an action and nothing else — there is nowhere to
/// carry "which field this prompt was for" across the hop.
const SCHEDULE: u32 = 74;
const SCHEDULE_SUBMIT: u32 = 75;
/// TK.9: the note a `(@)` state change asks for, submitted.
const TODO_NOTE_SUBMIT: u32 = 81;
const DEADLINE: u32 = 76;
const DEADLINE_SUBMIT: u32 = 77;

/// `<leader>oI` (IM.7).
const TOGGLE_INLINE_IMAGES: u32 = 16;

/// Toggle the box at point. Reached through `C-c C-c`'s context dispatcher —
/// org's own key for it — since OX.3 retired the `<C-Space>` binding this
/// used to carry.
const TOGGLE_CHECKBOX: u32 = 17;

/// `<C-a>` / `<C-x>` (OM.9).
const TIMESTAMP_UP: u32 = 18;
const TIMESTAMP_DOWN: u32 = 19;

/// `<leader>oo` (OM.10).
const OPEN_LINK: u32 = 20;

/// `<CR>` (OL.3) — the same body as [`OPEN_LINK`], different miss.
///
/// A second action rather than a flag on the first, because the two
/// chords need OPPOSITE answers when the cursor is not on a link and
/// the effect vocabulary has no way to say "it depends".
///
/// `<leader>oo` must answer `Effect::None`: it is a multi-key chord
/// behind a plugin-owned prefix, and `Declined` re-runs a chord's
/// TRAILING key alone — so declining would fire whatever bare `o`
/// means, which in Normal mode is "open a line below and enter
/// Insert". A miss would start editing the buffer.
///
/// `<CR>` must answer `Effect::Declined`: it is a single key, there is
/// no trailing key to re-run, and declining is what lets the builtin
/// first-non-blank-of-next-line motion still work everywhere a link
/// is not.
const FOLLOW_LINK: u32 = 47;

/// TK.6 — fast select. `TODO_SELECT` opens the menu; `TODO_SET` is what a
/// row runs, carrying the chosen state in its own args.
///
/// Two actions rather than one for the reason TR.2a's per-row args exist:
/// one registered command, N rows, and the key you pressed decides which
/// state. The alternative is one command per keyword, and keywords are an
/// option read at menu-build time rather than at load — so they could not
/// be registered as commands at all.
const TODO_SELECT: u32 = 48;
const TODO_SET: u32 = 49;

/// OR.10 — the second hop of `<leader>ondD`. The chord runs
/// `:org-roam-dailies-goto-date` with no date, which opens a prompt naming this
/// ACTION; the host runs the minibuffer and dispatches here with what was
/// typed. It is an action rather than an ex-command because `on-submit-action`
/// names one — the same two-hop shape `org-set-tags-submit` uses.
const ROAM_DAILIES_GOTO_DATE_SUBMIT: u32 = 50;

/// The `transient-source` id. One per guest, so org's menus share it and
/// branch on what the open was FOR.
const ORG_TRANSIENT_TODO: &str = "todo";

/// OR.11b — roam's template chooser, alongside `todo` and `agenda`. Carries
/// the node's TITLE beside the discriminator, because the menu is opened FOR a
/// node and each row has to hand that title on to the create action.
const ORG_TRANSIENT_ROAM: &str = "roam";

/// `:org-roam-capture`'s template menu: every roam template, chosen before
/// anything is asked. Unlike [`ORG_TRANSIENT_ROAM`] there is no node yet, so it
/// travels alone.
const ORG_TRANSIENT_ROAM_CAPTURE: &str = "roam-capture";

/// OA.12 — the agenda dispatcher's discriminator, alongside `todo`. Same
/// mechanism: one `transient-source::id()` per guest, so org's menus branch on
/// what the open was FOR rather than registering a source each.
const ORG_TRANSIENT_AGENDA: &str = "agenda";

/// OA.18 — the VIEW dispatch, which is a different menu from the one above and
/// so needs its own discriminator. `agenda` chooses WHICH agenda to open;
/// `agenda-view` changes how the agenda already open is being shown.
const ORG_TRANSIENT_AGENDA_VIEW: &str = "agenda-view";

/// OA.30 — `x`'s menu of bulk verbs, on the same one registered transient
/// source as every menu above it.
const ORG_TRANSIENT_AGENDA_BULK: &str = "agenda-bulk";

/// OA.30 — `x` then `t`, the keyword rows of the bulk TODO verb.
const ORG_TRANSIENT_AGENDA_BULK_TODO: &str = "agenda-bulk-todo";

/// A capture group's sub-menu, opened FOR the group's key, which travels
/// beside this discriminator as a list. `org-capture-menu e` opens it.
const ORG_TRANSIENT_CAPTURE_GROUP: &str = "capture-group";

// TB.2: 21..=31 were `org-table-mode`'s eleven generic table callbacks.
// They are the host's now — `table-mode` in `lattice-mode` owns pipe-table
// editing for markdown and org alike (see that mode's docs for why the host
// is the only owner that can serve both). The ids are left as a GAP rather
// than reused: a callback id is a wire value between this guest's
// registration and the host's dispatch, and shifting the ones above it to
// close a hole would silently re-point every action after it.

/// `<leader>o$` (OM.6b) — the first action in this plugin that writes to a
/// file other than the one it fired in.
const ARCHIVE_SUBTREE: u32 = 32;

/// `<leader>or` (OM.11) — the two halves of refile. The first opens the
/// target picker; the second is what the picker's accept invokes, with the
/// chosen target as its args.
const REFILE: u32 = 33;
const REFILE_TO: u32 = 34;

/// The picker source refile opens. Named once — the guest registers it under
/// this id and the action names it in `Effect::OpenPicker`, and a typo between
/// the two would be a chord that opens nothing.
const REFILE_PICKER: &str = "org-refile";
/// A property's allowed values, offered when `:org-set-property` asks for one.
const PROPERTY_VALUES_PICKER: &str = "org-property-values";
/// The same, for a set that admits others (`:ETC`): the picker's create row
/// takes a typed value. A separate source because the create row is declared
/// per source, and a restricted set must not offer a row it would refuse.
const PROPERTY_VALUES_ETC_PICKER: &str = "org-property-values-etc";

/// `org-refile-targets`' `:maxlevel`. Three is deep enough to reach the
/// headings people actually file under and shallow enough that the list stays
/// scannable; `:picker org-refile 5` overrides it per invocation.
const DEFAULT_REFILE_MAX_LEVEL: usize = 3;

/// `<leader>oc` (OM.11, moved at OC.1) — capture's two hops: the prompt, and what
/// the host dispatches with the submitted text.
const CAPTURE: u32 = 35;
const CAPTURE_SUBMIT: u32 = 36;

/// OC.3 — the chord's action now OPENS THE MENU rather than the prompt. It is
/// its own action rather than a mode of `org-capture` because the menu's rows
/// fire `org-capture` with a key, and one action that sometimes opens a menu
/// and sometimes captures would make the row's own args ambiguous.
const CAPTURE_MENU: u32 = 37;

/// `org-choose-file <dir> <command> <args…>`: pick an `.org` file directly in
/// `<dir>`, then run `<command>` with `<args…>` and the picked path. A capture
/// group's chooser opens it, and so does a member fired with no guess.
const CHOOSE_FILE: u32 = 330;

/// The picker source `org-choose-file` opens.
const CHOOSE_FILE_PICKER: &str = "org-choose-file";

/// The plugin-store key holding the running clock's file.
///
/// The clock's session lives in the events store and its jump target in the
/// grammar store, and neither is visible to the store a menu is built in. The
/// plugin store is shared by all of them, so clocking in writes the file here
/// and clocking out deletes it. The capture chooser reads it for its guess.
const CLOCK_RUNNING_FILE: &str = "clock/running-file";

/// AG.1 — `:org-agenda`, this plugin's first ex-command.
///
/// TWO ids because `register-ex-command` takes two callbacks: the `:` line's
/// rest is parsed by one and the effect produced by the other.
const AGENDA_PARSE: u32 = 39;
const AGENDA_APPLY: u32 = 40;

/// OC.6 — the clock's four chords. `<leader>oxi` / `oxo` / `oxq` / `oxj`, org's own
/// `C-c C-x C-i` / `C-o` / `C-q` / `C-j` spelled the way nvim-orgmode spells
/// them.
///
/// All four run in the GRAMMAR store, which is the only one that can edit a
/// buffer. The session, the minute wake and the modeline segment live in the
/// EVENTS store (design D6) and are reached from here by emitting a plugin
/// event — the two are separate `Store`s of this same component, with separate
/// linear memories, so the bus is the only bridge between them.
/// Shared parse callback: these four take no arguments, so one is enough.
const CLOCK_PARSE: u32 = 45;
/// OC.9 — `:org-clock-resume`, on the last-clocked entry.
const CLOCK_RESUME: u32 = 46;
const CLOCK_IN: u32 = 41;
const CLOCK_OUT: u32 = 42;
const CLOCK_CANCEL: u32 = 43;
const CLOCK_GOTO: u32 = 44;
/// OR.4 — `:org-roam-sync`, the escape hatch when the watcher missed something.
const ROAM_SYNC: u32 = 47;
/// OR.6 — `:org-roam-find-node`, and the create row's landing place.
const ROAM_FIND_NODE: u32 = 48;
const ROAM_CREATE_NODE: u32 = 49;
/// The create command takes the new note's title as its one argument, so it
/// needs its own parse callback rather than the clock's no-arg one.
const ROAM_CREATE_PARSE: u32 = 50;
/// OR.8 — `:org-roam-id-create`, making the headline at point a node.
const ROAM_ID_CREATE: u32 = 51;
/// OR.9 — `:org-roam-backlinks`, what points at the note you are in.
const ROAM_BACKLINKS: u32 = 52;
/// `:org-roam-capture [key]`: capture through a roam template.
const ROAM_CAPTURE: u32 = 331;
/// The title prompt a new-note template asks from `:org-roam-capture`.
const ROAM_CAPTURE_TITLE_SUBMIT: u32 = 332;
/// `:org-property-next-allowed-value [NAME]` / `-previous-`.
const PROPERTY_NEXT_ALLOWED: u32 = 333;
const PROPERTY_PREVIOUS_ALLOWED: u32 = 334;
/// `S-<right>` / `S-<left>`: step the property on the cursor's line, or
/// decline.
const SHIFT_RIGHT: u32 = 335;
const SHIFT_LEFT: u32 = 336;
/// OR.10 — the journal. Four commands and one date, so four callbacks rather
/// than one taking a keyword: each is separately bindable, separately
/// completable and separately documented, which is what makes `<leader>ondy`
/// possible at all.
const ROAM_DAILIES_TODAY: u32 = 53;
const ROAM_DAILIES_YESTERDAY: u32 = 54;
const ROAM_DAILIES_TOMORROW: u32 = 55;
const ROAM_DAILIES_GOTO_DATE: u32 = 56;
/// `-goto-date` is the only one that takes an argument, and it takes it
/// OPTIONALLY: with a date it goes, without one it prompts. So it cannot share
/// `CLOCK_PARSE` (which refuses arguments) or `ROAM_CREATE_PARSE` (which
/// requires one).
const ROAM_DAILIES_DATE_PARSE: u32 = 57;

/// OC.6 — the events handler ids. The guest picks these; the host hands them
/// back to `on-event`.
const ON_CLOCK_EVENT: u32 = 1;
/// OR.4: the watcher told us files under the roam directory changed.
const ON_ROAM_FILES_CHANGED: u32 = 2;
/// OR.4a: `org.roam-directory` was set or changed.
///
/// Without this, roam never indexes for the user who configures it the
/// DOCUMENTED way. `register-events` runs org's boot walk at plugin-load time;
/// an `init.rs` sets the option from a `plugin-loaded` handler, which fires
/// after. The walk therefore reads an unset directory, indexes nothing, and —
/// with nothing watching the option — never runs again. The symptom is `0/0` in
/// the find-node picker, which is indistinguishable from a corpus with no notes
/// in it.
const ON_ROAM_OPTION_CHANGED: u32 = 3;
/// OA.15b: `org-agenda-log-mode` went on or off on some buffer.
///
/// **This handler is the mode's body.** A native minor supplies one itself —
/// `scan-view-clockreport-mode` registers its provider in `on_activate` and
/// drops it on deactivation, which is what makes the mode the switch rather
/// than a label beside one. A plugin mode is DATA: the host builds it into a
/// `PluginMode` whose `on_activate` is a no-op, so without this the mode could
/// be toggled and change nothing.
///
/// The mode is therefore the single source of truth for whether log rows are
/// on, and the `log=` scan argument is DERIVED from it here — never written by
/// the chord. Two writers is exactly the disagreement the mode-as-switch shape
/// exists to prevent.
const ON_AGENDA_LOG_MODE: u32 = 4;
/// `document-saved` and `document-closed`, for the open agenda's refresh: a
/// save tells it which watcher reports are lattice's own, a close that the
/// agenda it was following is gone. See `agenda_watch`.
const ON_AGENDA_DOCUMENT_EVENT: u32 = 5;

/// The mode `l` toggles, named once. Spelled in four places — the declaration,
/// the toggle effect, the lifecycle filter and the tests — and three of them
/// fail SILENTLY on a typo: a `ToggleMode` naming nothing echoes an error the
/// user sees but no test does, and a lifecycle filter matching nothing simply
/// never fires.
const AGENDA_LOG_MODE_ID: &str = "org-agenda-log-mode";

/// OR.6: `YYYYMMDDHHMMSS` in LOCAL time, for a new note's filename.
///
/// Local rather than UTC, because the stamp is what the user sees in a
/// directory listing and a note filed under yesterday's date because they live
/// east of Greenwich is the midnight bug in a different costume. The offset
/// comes from `local-utc-offset-seconds` (OC.4) — `wasi:clocks` is UTC and the
/// guest has no `TZ`.
fn roam_file_stamp() -> String {
    let local = local_now_secs();
    let days = epoch_day_from_local_secs(local);
    let secs = local.rem_euclid(86_400);
    let (y, m, d) = agenda::civil_from_epoch_day(days);
    format!(
        "{y:04}{m:02}{d:02}{:02}{:02}{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// The plugin events the grammar store emits and the events store consumes.
/// Private to this plugin: both ends are org, so the payload is org's own
/// business and the host moves the bytes without reading them.
const EV_CLOCK_STARTED: &str = "org/clock-started";
const EV_CLOCK_STOPPED: &str = "org/clock-stopped";
/// OR.4: `:org-roam-sync`, rung from the grammar store so the EVENT store does
/// the walk.
///
/// The bridge is not ceremony. A cold pass reads 706 files and parses the ones
/// that moved; running that inside the ex-command would do it on the dispatch
/// thread and freeze the editor for the duration. Ringing the doorbell costs a
/// bus publish and puts the work where every other expensive org thing already
/// lives (design D6, and the OC.1 pattern the clock uses).
const EV_ROAM_SYNC: &str = "org/roam-sync";
/// OR.4b: one batch of a cold scan. The guest publishes this to ITSELF to
/// carry the scan across calls — a whole corpus in one call blows the seam's
/// ~1s epoch deadline, traps, and quarantines the plugin. The payload is the
/// scan's generation, so a chain left over from a previous root stops instead
/// of interleaving with the current one.
const EV_ROAM_SCAN_STEP: &str = "org/roam-scan-step";
/// One time-bounded step of re-indexing the paths the watcher reported. The
/// cold scan's batching, applied to a sync that lands many notes at once.
/// No payload is needed: the queue is the state, and a chain is in flight
/// exactly while it is non-empty (`roam_scan::enqueue`).
const EV_ROAM_REINDEX_STEP: &str = "org/roam-reindex-step";

/// OR.17 — one question of a sequential capture/roam-create flow, answered.
///
/// Shared by both surfaces rather than named per-flow: since OR.17 the two are
/// the identical mechanism (an `OpenPrompt` chain over guest-side state), and
/// giving them separate actions would be two spellings of one thing. What
/// distinguishes a capture from a roam-create is [`QuestionFlowKind`], read
/// out of [`PENDING_QUESTIONS`] rather than sniffed from `ctx.args` — the
/// prompt hop hands every submit the same shape, `[text]`.
const CAPTURE_QUESTION_SUBMIT: u32 = 89;

/// The capture form's submit (`C-c C-c`): file what is written there.
const CAPTURE_FINALIZE: u32 = 58;
/// The capture form's discard cleanup (`C-c C-k`): throw the capture away,
/// writing nothing.
///
/// Nothing is filed. Since CD.4 a capture is a draft FILE, so a draft that was
/// saved is deleted here; one never saved has nothing on disk to delete.
const CAPTURE_ABORT: u32 = 59;
/// CD.4 — the cleanup a commit runs AFTER its write lands: forget the capture's
/// state and delete its draft file. Fired only through
/// `effect.invoke-command`, placed after the write, so a write that does not
/// land never reaches it (the host stops a batch there).
const CAPTURE_CLEANUP: u32 = 111;
/// CD.5 — `:org-capture-drafts` / `<leader>oC`: the drafts picker, the only
/// door back into a draft that is no longer on screen.
const CAPTURE_DRAFTS: u32 = 112;
/// CD.5 — what a drafts-picker row runs: reopen the draft with its minor.
const CAPTURE_RESUME: u32 = 113;

/// OA.12 — the agenda dispatcher. `AGENDA_MENU` opens it; `AGENDA_COMMAND` is
/// what a row fires, carrying the command's key in its own args.
///
/// Two actions rather than one, for `TODO_SELECT` / `TODO_SET`'s reason: the
/// menu's rows fire the second with a key, and one action that sometimes opens
/// a menu and sometimes opens an agenda would make a row's own args ambiguous.
///
/// `AGENDA_COMMAND` is also NOT `:org-agenda` with the key as its argument,
/// and that is the OA.11a two-slot split showing up one layer higher: the
/// ex-command's argument is a ROOT, so passing `w` there would set the scan
/// root to a directory that does not exist and quietly scan nothing.
const AGENDA_MENU: u32 = 60;
const AGENDA_COMMAND: u32 = 61;

/// OA.20 — span walking. `f` / `b` move the view one span forward or back,
/// `.` returns it to today, and `gD d w m y` set the span itself.
///
/// Emacs' keys (`org-agenda-later` / `org-agenda-earlier` / `org-agenda-goto-today`
/// / `org-agenda-day-view` and friends), because this is muscle memory and the
/// UX-follows-convention rule applies to a surface people arrive at with habits.
///
/// **The span keys are `gD`-prefixed, not `v`-prefixed**, and the first attempt
/// shipped `vd` / `vw` / `vm` / `vy` — which could never fire. `v` is bound at
/// `KeymapLayer::Builtin` to enter Visual mode, and layers merge into ONE trie:
/// a node carrying both a terminal binding and children resolves to the
/// terminal, so `v` entered Visual and the second key was never read. Verified
/// against `KeymapTrie::lookup` directly, not inferred.
///
/// `gD` is where evil-org-agenda puts the same commands
/// (`org-agenda-view-mode-dispatch`), for exactly this reason — evil never
/// shadows `v` — so following it costs no muscle memory and gains the one that
/// org users already have. It is also where this repo's own plan put them
/// (OA.18). `g` is a Builtin PREFIX rather than a terminal, and `gD` is
/// terminal only in `lsp-mode`, which never activates on an agenda.
const AGENDA_LATER: u32 = 62;
const AGENDA_EARLIER: u32 = 63;
const AGENDA_TODAY: u32 = 64;
const AGENDA_SPAN_DAY: u32 = 65;
const AGENDA_SPAN_WEEK: u32 = 66;
const AGENDA_SPAN_MONTH: u32 = 67;
const AGENDA_SPAN_YEAR: u32 = 68;

/// OA.21 — filtering. `/` narrows by tag, `\` adds another term, `|` clears.
/// Emacs' keys again.
///
/// Emacs' `<` (restrict to the file at the cursor) is NOT here, and the reason
/// is a missing seam rather than a decision: the agenda is a multibuffer, so
/// `document.path()` answers for the VIEW, and which source file the excerpt
/// under the cursor came from is host-side knowledge with no guest-facing
/// seam. The `file:` filter term itself is live — it parses, it round-trips
/// and `scan` applies it — so `<` is one seam away rather than one feature
/// away. Registering a chord that silently did nothing was the alternative,
/// and it is the failure class this codebase keeps paying for.
const AGENDA_FILTER_TAG: u32 = 69;
const AGENDA_FILTER_TAG_ADD: u32 = 70;
const AGENDA_FILTER_TAG_SUBMIT: u32 = 71;
const AGENDA_FILTER_CLEAR: u32 = 73;

/// OA.29 — the rest of the filter set, under evil-org-agenda's `s` prefix.
///
/// **`/` went back to being search.** It was the tag filter (emacs' spelling in
/// the agenda), and taking vim's most-used key away inside one buffer is a
/// trade nobody asked for — `s` is where evil-org-agenda puts filtering
/// precisely so `/` does not have to move. `st` is the tag filter now; `/` is
/// the builtin forward search again.
///
/// The letters follow evil-org where evil-org has an opinion (`st` tag, `sc`
/// category, `sr` regexp, `S` remove-all) and fill free ones where it does not
/// (`sT` title, `sb` body, `sf` file). `sc` is CATEGORY rather than content for
/// that reason and it is worth naming: category is what the key means to
/// anyone arriving from emacs, and muscle memory is the dominant cost on a
/// surface like this one.
const AGENDA_FILTER_TITLE: u32 = 102;
const AGENDA_FILTER_BODY: u32 = 103;
const AGENDA_FILTER_CATEGORY: u32 = 104;
const AGENDA_FILTER_REGEXP: u32 = 105;
const AGENDA_FILTER_FILE_PROMPT: u32 = 106;

/// OR.7c — `C-c n i`. Three callbacks, because the flow has three steps that
/// run in different places: open the picker (no cursor available), insert the
/// link a row chose (grammar seam, where there IS one), and the create row's
/// mint-then-link.
///
/// `INSERT_LINK` is separate from `INSERT_NODE` rather than one action that
/// sometimes opens a picker and sometimes edits, for `TODO_SELECT` /
/// `TODO_SET`'s reason: a row fires the second with args of its own, and
/// collapsing them would make those args ambiguous.
const ROAM_INSERT_NODE: u32 = 107;
const ROAM_INSERT_LINK: u32 = 108;
const ROAM_CREATE_AND_INSERT: u32 = 109;
/// CD.6 — `C-c n i` over a Visual region: the picker opens on the selected
/// text, and the link a create commits REPLACES the region (org-roam's
/// `org-roam-node-insert` with an active region). An action rather than the
/// ex-command, because only an action is handed the selection.
const ROAM_INSERT_NODE_REGION: u32 = 114;

/// OX.2 — `C-c C-x C-b`, org's `org-toggle-checkbox`.
///
/// A SEPARATE verb from `C-c C-c`, which toggles the single box at point.
/// This drives every box it reaches to ONE value taken from the first, which
/// is what org does — and it is the only way to tick a whole list at once now
/// that a parent's box is derived (OX.1) and therefore not directly settable.
const TOGGLE_CHECKBOX_SUBTREE: u32 = 110;

/// OA.15 — `l`, emacs' `org-agenda-log-mode`. What you DID, beside what you
/// plan to do.
///
/// **An argument, not a mode**, which is the slice's whole shape and worth
/// having in front of whoever reads this next. A log row is an ordinary
/// excerpt over the headline the event happened to — so `<CR>` jumps to it and
/// `<leader>ot` acts on it — which means turning log mode on is "re-open this
/// view asking for more rows", exactly what `f` / `gDw` / `/` already are. The
/// design fragment originally filed log entries as host-side virtual rows
/// beside the clock report; that would have made them display-only, and the
/// use of seeing "you closed Ship it at 14:32" is being able to go there.
///
/// Bare `l`, as emacs binds it. Safe here for OA.20's reason and nowhere else:
/// the agenda is read-only, so `l` is not shadowing a motion anybody can use
/// on it, and this mode activates on agenda views alone.
const AGENDA_LOG_MODE: u32 = 83;

/// OE.2 — `org-set-property`, emacs' `C-c C-x p`.
///
/// Three callbacks for one command, because collecting two values takes two
/// prompts and the host dispatches each submit as its own action.
///
/// **The key rides `buffer-name` between the hops, not a guest-side stash.**
/// `open-prompt-payload` has no argument slot, but the host hands a plugin's
/// submit action `[typed-text, buffer-name]` (OC.3a) — which is exactly what
/// capture already smuggles its template key through. A `thread_local` would
/// be the obvious alternative and is the wrong one for capture's stated
/// reason: `<Esc>` on a prompt dispatches NOTHING, so nothing would ever clear
/// it and the next `org-set-property` would inherit the abandoned key.
const SET_PROPERTY: u32 = 85;
/// The first submit: the name was typed, now ask for the value.
const SET_PROPERTY_KEY: u32 = 86;
/// The second submit: both halves in hand, write the drawer.
const SET_PROPERTY_VALUE: u32 = 87;

/// OA.18 — `gD`, emacs' `org-agenda-view-mode-dispatch`. The view toggles in
/// one menu instead of four chords and two loose letters.
///
/// **`gD` could not be a chord while `gDd` was one, and that is why the four
/// span binds go.** `KeymapTrie::lookup` answers `Bound` the moment the walk
/// reaches a node carrying a binding and never looks at its children, so a
/// `gD` binding would make `gDd` / `gDw` / `gDm` / `gDy` unreachable — and
/// unreachable *silently*, since the trailing `d` would then fall through to
/// the grammar in a read-only view and do nothing anybody could see. Which is
/// exactly the failure this menu exists to stop shipping.
///
/// **The keystrokes do not change.** `gD` then `d` was day view before and is
/// day view now; what is new is that the letters are on screen while you
/// choose, which is what emacs' dispatch does too.
///
/// No time-grid row: that mode is not built, and OA.17 records why. A row for
/// it would be a menu entry that does nothing — the class this codebase keeps
/// paying for.
const AGENDA_VIEW_MENU: u32 = 84;

/// OA.30 — `m`, evil-org-agenda's spelling of `org-agenda-bulk-toggle`.
///
/// Marks the row under the cursor, or unmarks one already marked, and steps
/// down a line as org's own does — marking a run of rows is `mmm`, not
/// `mjmjm`.
const AGENDA_MARK: u32 = 115;

/// OA.30 — `M`, `org-agenda-bulk-unmark-all`.
const AGENDA_UNMARK_ALL: u32 = 116;

/// OA.30 — `~`, `org-agenda-bulk-toggle-all`. Every row's mark, inverted.
const AGENDA_TOGGLE_ALL_MARKS: u32 = 117;

/// OA.30 — `*`, `org-agenda-bulk-mark-all`.
const AGENDA_MARK_ALL: u32 = 118;

/// OA.30 — `x`, `org-agenda-bulk-action`: the menu of verbs to apply to the
/// marked set.
const AGENDA_BULK_MENU: u32 = 119;

/// OA.30 — the menu's `t` row, carrying the keyword as its argument: one TODO
/// state written into every marked entry.
const AGENDA_BULK_TODO: u32 = 120;

/// OA.30 — `x` then `t`: the keyword rows, as their own menu.
///
/// A second hop rather than putting the keywords straight on `x`, because the
/// keys on `x` are VERBS and the keys inside `t` are keywords the user
/// configured. Collapsing them would mean a new TODO state could silently take
/// the key of a bulk verb.
const AGENDA_BULK_TODO_MENU: u32 = 121;

/// AT.9 — the assistant's workflows as commands: `:org-plan-day`,
/// `:org-plan-week`, `:org-review`, `:org-report`. Each opens a chat on one of
/// org's profiles with its first prompt, through `invoke-command` and nothing
/// else (design §7), so lattice-ai knows nothing of org. See [`WORKFLOWS`].
const PLAN_DAY: u32 = 122;
const PLAN_WEEK: u32 = 123;
const REVIEW: u32 = 124;
const REPORT: u32 = 125;

/// `(action, command, what it does, profile, first prompt)`.
const WORKFLOWS: [(u32, &str, &str, &str, &str); 4] = [
    (
        PLAN_DAY,
        "org-plan-day",
        "Plan today with the assistant, from your agenda (an `:llm` chat on `org-plan`).",
        "org-plan",
        "Plan my day.",
    ),
    (
        PLAN_WEEK,
        "org-plan-week",
        "Plan this week with the assistant, from your agenda (an `:llm` chat on `org-plan`).",
        "org-plan",
        "Plan my week.",
    ),
    (
        REVIEW,
        "org-review",
        "Run a weekly review with the assistant: done, slipped, stuck, next (an `:llm` chat \
         on `org-review`).",
        "org-review",
        "Run my weekly review.",
    ),
    (
        REPORT,
        "org-report",
        "Report what you worked on this week, from the clock and the log (an `:llm` chat on \
         `org-report`).",
        "org-report",
        "Report what I worked on this week.",
    ),
];

/// OE.3 — `C-c C-c`, emacs' `org-ctrl-c-ctrl-c`. See [`ctrl_c_ctrl_c`].
const CTRL_C_CTRL_C: u32 = 88;

/// `org-default-notes-file`, with no default. A key that silently creates
/// `capture.org` in whichever directory the editor happened to start in would
/// scatter notes across the filesystem; being told to set it once is better
/// than finding them later.
const DEFAULT_CAPTURE_FILE: &str = "";

/// `org-capture-templates`, reduced to one. See `capture.rs` for the
/// placeholders. The single-template path OM.11 shipped; superseded by
/// `capture-templates` and kept as the fallback while OC.3–OC.5 build the
/// multi-template engine on top of it.
const DEFAULT_CAPTURE_TEMPLATE: &str = "* TODO %?\n  %U";

/// OC.2: the template SET. Empty by default and deliberately so — the same
/// reasoning as `DEFAULT_CAPTURE_FILE`. A default set would name files the
/// user never chose, and capture would scatter notes into them.
/// No templates by default, for `DEFAULT_CAPTURE_FILE`'s reason: a default
/// would name files the user never chose. An empty LIST rather than an empty
/// string now — the option's value is a list, and an empty one is a legal value
/// of `list<record>`, which is what lets it register before anyone configures
/// it (TC.5).
const DEFAULT_CAPTURE_TEMPLATES: [capture_templates::RawTemplate; 0] = [];

/// The default capture row as a template: emacs' `t Task`, filing to
/// `org.capture-file` with `org.capture-template`. `None` with no capture
/// file. A capture menu with no templates of the user's own shows it beside
/// what other plugins contributed.
fn default_capture_template() -> Option<capture_templates::RawTemplate> {
    let file = option_or("capture-file", DEFAULT_CAPTURE_FILE);
    let file = file.trim();
    (!file.is_empty()).then(|| capture_templates::RawTemplate {
        key: "t".to_string(),
        description: Some("Task".to_string()),
        target: Some(capture_templates::RawTarget {
            file: Some(file.to_string()),
            ..Default::default()
        }),
        body: Some(option_or("capture-template", DEFAULT_CAPTURE_TEMPLATE)),
        ..Default::default()
    })
}

/// AS.1: how many days past today the dated section spans. A string because it
/// reaches the option seam alongside its peers and `option_or` is the one
/// accessor; parsed with a fallback so a typo'd `:set org.agenda-span=soon`
/// gives the default rather than an empty agenda.
///
/// `7` is emacs's `org-agenda-span` default in day units — a week counting
/// today. `0` gives the daily agenda. There is deliberately no "everything"
/// value: the unbounded view is exactly what AS.1 replaced, and it is the one
/// that buries today under a year of someone's recurring reminders.
const DEFAULT_AGENDA_SPAN: &str = "7";
/// OA.15: which log items `l` admits, emacs' `org-agenda-log-mode-items`.
///
/// Emacs' own default, and for its reason: what you finished and what you
/// spent time on are the two questions a log answers, where a state change is
/// the noisiest of the three — a task walked through four keywords logs four
/// lines, and most of them say nothing you did not already know from the
/// closure. `state` is one word away for anyone who wants it.
const DEFAULT_LOG_MODE_ITEMS: &str = "closed,clock";
/// AS.2 / OA.11: `org.agenda-sections` and `org.agenda-custom-commands` are
/// STRUCTURED options (TC.6), so their defaults are empty LISTS rather than
/// empty strings — and an empty list is a legal value of `list<record>`, which
/// is what lets each register before anyone configures it. Both are declared
/// inline at their registration; there is no constant to keep in sync.

const GRAMMAR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grammar.wasm"));

struct Component;

/// Fallbacks for the two options, used when the config seam is not wired (the
/// manifest may not declare `config`) or the option was somehow not registered.
/// `get_option` returning `none` must degrade to working defaults rather than
/// disabling the keys.
/// TK.2: the compiled default, as the LIST the option now is (TC.7). One
/// sequence line, which is emacs' own default reduced to what org needs to
/// function before anyone configures anything.
const DEFAULT_TODO_KEYWORDS: [&str; 1] = ["TODO | DONE"];
const DEFAULT_HIGHEST_PRIORITY: &str = "C";

/// IM.7: images are OFF by default.
///
/// Two reasons, and neither is timidity. A buffer that silently reads and
/// decodes every referenced file the moment it opens is a surprise — an org
/// file can reference anything. And the TUI cannot draw them, so on by default
/// would mean every terminal user paying reserved rows for boxes of alt text
/// they did not ask for.
const DEFAULT_INLINE_IMAGES: &str = "false";

/// Whether an open agenda re-scans itself when its files change on disk.
const DEFAULT_AGENDA_AUTO_REFRESH: &str = "true";

/// A watcher batch arrived: re-scan the open agenda if any path in it is one of
/// its files and was not lattice's own save. The view's current arguments ride
/// along, so the refresh asks the question the view is already open on, the
/// same as `gr`.
fn refresh_agenda_for(paths: &[String]) {
    let Some(buffer) = agenda_watch::open_buffer() else {
        return;
    };
    let enabled = get_option("agenda-auto-refresh")
        .unwrap_or_else(|| DEFAULT_AGENDA_AUTO_REFRESH.to_string())
        .eq_ignore_ascii_case("true");
    if !enabled {
        return;
    }
    let roots = agenda_roots(agenda_files_user(), agenda_files_contributed());
    if agenda_watch::should_refresh(paths, &roots) {
        lattice::plugin_host::multibuffer_view_registry::refresh_view(
            "agenda",
            &view_of(buffer).to_args(),
        );
    }
}

/// Whether inline images are enabled, read fresh so `:set` lands on the next
/// producer trigger.
fn inline_images_enabled() -> bool {
    get_option("inline-images")
        .unwrap_or_else(|| DEFAULT_INLINE_IMAGES.to_string())
        .eq_ignore_ascii_case("true")
}

/// The configured keyword sequence, read fresh on each use.
///
/// Read per keystroke rather than cached at load: `:set org.todo-keywords=…`
/// must take effect on the next press, and caching would need an
/// `OptionChanged` subscription to stay honest. The read is one host call
/// against an in-memory registry, which is far below the budget a chord has —
/// and cheaper than the buffer reads the same action already does.
/// An option's value, falling back to `default` when the config seam is
/// unwired or the option was never registered. `get_option` answering `none`
/// must degrade to something that works rather than to a dead key.
fn option_or(name: &str, default: &str) -> String {
    get_option(name).unwrap_or_else(|| default.to_string())
}

/// TC.7: a `list<string>` option's value, or an empty list.
///
/// The three line-format options are declared lists now, so "one per line,
/// blank lines and `#` comments dropped" is not a rule anyone has to implement
/// — a list has elements, and an element that is not there is not an element.
/// What is left is trimming, which a config file will always want.
fn string_list(name: &str) -> Vec<String> {
    match crate::config_shape::read_option::<Vec<String>>(name) {
        Some(Ok(list)) => list
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        // The host validated the write, so an `Err` here means the schema and
        // `from_value` disagree — a bug, not a user's typo. Degrade to empty
        // rather than trapping; every caller already handles "nothing set".
        _ => Vec::new(),
    }
}

/// AF.3: `org-agenda-files`, one path per element.
///
/// `~` expands, as it does for `org.directory`, `org.roam-directory` and a
/// capture template's `file`. This was the one path option that did not, so a
/// config portable enough to commit to a dotfiles repo — the whole reason to
/// write `~` — produced an agenda that scanned a directory literally named
/// `~` and found nothing, with no error to explain it.
///
/// The user's own entries; [`agenda_files_contributed`] are other plugins'.
fn agenda_files_user() -> Vec<String> {
    expand_each(string_list("agenda-files"))
}

/// The paths other plugins contributed to `org.agenda-files`, in the order
/// they were contributed.
fn agenda_files_contributed() -> Vec<String> {
    expand_each(
        crate::config_shape::contributions::<Vec<String>>("agenda-files")
            .into_iter()
            // The host checked each against the option's schema when it was
            // made, so a value that does not rebuild cannot happen in
            // practice; one that did would only cost that plugin its paths.
            .filter_map(|(_, value)| value.ok())
            .flatten()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
    )
}

/// What the agenda scans: the user's paths and the contributed ones. With no
/// user paths but some contributed, the empty entry keeps the project root,
/// which is what an unset `org.agenda-files` has always meant; a contribution
/// adds to that default rather than replacing it.
fn agenda_roots(user: Vec<String>, contributed: Vec<String>) -> Vec<String> {
    let mut roots = if user.is_empty() && !contributed.is_empty() {
        vec![String::new()]
    } else {
        user
    };
    roots.extend(contributed);
    roots
}

/// `~`-expand every path in a list. Split out from [`agenda_files_user`] so the
/// expansion is testable without a host to read the option from.
fn expand_each(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .map(|p| crate::roam_scan::expand_tilde(&p))
        .collect()
}

/// TK.2: `org.todo-keywords`, one SEQUENCE LINE per element.
///
/// The lines keep emacs' own grammar — `sequence: TODO(t) NEXT(n) | DONE(d)`,
/// with its fast-select keys and logging specs — because that grammar is org's
/// public spelling rather than an encoding worked around, and an emacs config
/// pasted into `lattice.toml` has to keep meaning what it meant. What TC.7
/// changed is the container: a list of lines instead of one newline-joined
/// string, so `:describe-option` says `list<string>` and a TOML array is what
/// a user writes.
pub(crate) fn todo_keyword_lines() -> Vec<String> {
    let lines = string_list("todo-keywords");
    if lines.is_empty() {
        DEFAULT_TODO_KEYWORDS
            .iter()
            .map(|l| l.to_string())
            .collect()
    } else {
        lines
    }
}

/// The first NOT-DONE keyword in the configured sequence — what a heading
/// inserted by `<M-S-CR>` starts as.
///
/// `split().0`, not `names()[0]`: `names()` includes the done states, so a
/// sequence written `| DONE` would hand a brand-new heading `DONE`.
fn first_todo_keyword() -> String {
    let configured = todo::parse_todo_keywords(&todo_keyword_lines().join("\n"))
        .split()
        .0
        .into_iter()
        .next();
    configured.unwrap_or_else(|| {
        // Same fallback shape as `todo_keywords()` beside it: a user who
        // configures nothing usable gets the default rather than a dead key.
        todo::parse_todo_keywords(&DEFAULT_TODO_KEYWORDS.join("\n"))
            .split()
            .0
            .into_iter()
            .next()
            .unwrap_or_else(|| "TODO".to_string())
    })
}

fn todo_keywords() -> Vec<String> {
    let parsed = todo::parse_keywords(&todo_keyword_lines().join("\n"));
    // A user who sets the option to nothing gets the default rather than a
    // dead key: an empty sequence would make `<leader>ot` cycle between one
    // state and itself.
    if parsed.is_empty() {
        todo::parse_keywords(&DEFAULT_TODO_KEYWORDS.join("\n"))
    } else {
        parsed
    }
}

/// The lowest priority letter in the cycle — `C` gives `A`/`B`/`C`.
fn highest_priority() -> char {
    get_option("highest-priority")
        .unwrap_or_else(|| DEFAULT_HIGHEST_PRIORITY.to_string())
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .unwrap_or('C')
}

/// OL.2 — what org hides when it renders.
///
/// Two rules and nothing else: the mechanism, the coordinate maths and
/// the mode scoping are all the host's (`conceal.md`). Org contributes
/// patterns; it does not learn how concealment works, and the host does
/// not learn what an org link is.
///
/// ## Why patterns and not the tree
///
/// Everything else in this plugin was migrated ONTO the tree in OT.x,
/// so this looks like a regression and is not. `tree-sitter-org` has no
/// `link` rule at all — `[[id:X][Title]]` is undifferentiated `expr`
/// tokens inside `item` or `paragraph`, so there is nothing to capture.
/// And the tree is absent during a reparse, so tree-driven conceal
/// would flicker between concealed and raw while the user types: a
/// pixel change to content they did not edit. `links.rs` already
/// recorded that second reason for its own text scanning.
///
/// This is "structure from the tree, characters from the text" applied
/// honestly rather than abandoned: a link has no structure in this
/// grammar, so there is none to read.
///
/// ## The bare rule keeps its target visible
///
/// `[[https://example.com]]` renders as `https://example.com`, not as
/// nothing. Emacs draws the same line, and the reason is not deference:
/// a link whose only text IS its target has nothing left to show once
/// the target is hidden, and an invisible activatable region is worse
/// than visible markup.
///
/// ## Declaration order does not matter
///
/// An earlier revision of the design said the described rule had to be
/// declared first or a described link would be matched as a bare one.
/// It was wrong twice: the host UNIONS every rule's hidden spans, so no
/// rule consumes text before another sees it; and independently the
/// bare pattern's `[^]]+` stops at the first `]`, so it never reaches a
/// described link's closing `]]` and cannot match it at all. The two
/// patterns are disjoint by construction — a property of how they are
/// written, which is why the host-side tests assert it.
/// org's declared conceal rules, flattened to the shape the host's compiler
/// takes: `(pattern, hide-groups, slot)`.
///
/// Exists so the conceal tests can live in the `integration` package without
/// naming a WIT-generated type across a crate boundary. They must run the
/// HOST's compiler rather than a re-implementation — a hand-rolled union here
/// could agree with itself forever while disagreeing with the thing that
/// renders the buffer — and the host crates are only available there.
#[doc(hidden)]
pub fn declared_conceal_rules() -> Vec<(String, Vec<u32>, Option<String>)> {
    conceal_rules()
        .into_iter()
        .map(|r| (r.pattern, r.hide, r.slot))
        .collect()
}

fn conceal_rules() -> Vec<ConcealRule> {
    vec![
        // `[[target][description]]` → `description`, STYLED.
        //
        // OL.1: concealing alone made links less visible rather than more.
        // The brackets and target disappear and what is left is prose, so
        // nothing says `<CR>` under the cursor would go anywhere.
        //
        // The grammar cannot supply this: the pinned tree-sitter-org has no
        // link node — links are undifferentiated `expr` tokens — and a
        // `highlights.scm` rule naming an absent node fails to compile and
        // takes the whole language registration with it. So the rule that
        // already knows where a link is carries the style too, which also
        // means the two cannot disagree about where one is.
        //
        // `text.reference` — "this stands for something else", which is what
        // a description is. A builtin capture name, so a colourscheme styles
        // it without org registering a theme element.
        ConcealRule {
            pattern: r"(\[\[[^]]+\]\[)[^]]+(\]\])".to_string(),
            hide: vec![1, 2],
            slot: Some("text.reference".to_string()),
        },
        // `[[target]]` → `target`, styled as the URL it is.
        ConcealRule {
            pattern: r"(\[\[)([^]]+)(\]\])".to_string(),
            hide: vec![1, 3],
            slot: Some("text.uri".to_string()),
        },
    ]
}

/// TK.3 — one theme element per TODO state.
///
/// `org-todo-keyword-faces` needs no new mechanism: an element override in the
/// theme scope IS that feature. What this function supplies is the *default*
/// each override sits on top of, and the inherit chain that keeps a keyword
/// the user adds later from rendering unstyled:
///
/// ```text
/// org.todo.<KEYWORD>  →  org.todo.active | org.todo.done  →  org.todo
/// ```
///
/// Every colour is a **palette key**, never a literal, so a colourscheme swap
/// recolours the whole set and a palette missing a key falls through the chain
/// rather than failing.
mod todo_theme {
    use super::*;

    /// `(fg, bold, italic, dim, done)` for org's conventional vocabulary.
    ///
    /// A keyword not listed here inherits `active` / `done` and is styled
    /// sensibly rather than not at all — which is what makes the load-time
    /// resolution of the keyword set tolerable instead of a cliff.
    fn conventional(name: &str) -> Option<(&'static str, bool, bool, bool)> {
        Some(match name {
            // Not done.
            "TODO" => ("red", true, false, false),
            "NEXT" => ("blue", true, false, false),
            "STARTED" | "IN-PROGRESS" | "READING" | "WATCHING" | "DOING" => {
                ("orange", false, false, false)
            }
            "WAITING" | "HOLD" | "BLOCKED" => ("yellow", false, true, false),
            "PROJECT" | "PROJ" => ("blue", false, false, false),
            "TO-READ" | "TO-WATCH" | "SOMEDAY" => ("yellow", false, false, false),
            // Done.
            "DONE" => ("green", true, false, false),
            // Abandoned, deliberately NOT `DONE`'s green. Emacs' own default
            // config paints both green; achieved versus abandoned is the
            // distinction someone scanning an agenda actually wants.
            "CANCELLED" | "CANCELED" | "KILL" | "ABANDONED" => ("overlay", false, false, true),
            _ => return None,
        })
    }

    /// Every modifier left unspecified, so the inherit chain decides.
    fn unset() -> ModifierSet {
        ModifierSet {
            bold: None,
            italic: None,
            underline: None,
            dim: None,
            reverse: None,
        }
    }

    fn spec(
        inherit: &str,
        fg: Option<&str>,
        bold: bool,
        italic: bool,
        dim: bool,
    ) -> ThemeStyleSpec {
        ThemeStyleSpec {
            inherit: Some(inherit.to_string()),
            fg: fg.map(|k| ColorRef::Palette(k.to_string())),
            bg: None,
            modifiers: ModifierSet {
                // `Some(false)` CLEARS an inherited modifier, which is why
                // `DONE` can be bold-and-not-dim under a dim parent.
                bold: Some(bold),
                italic: Some(italic),
                underline: None,
                dim: Some(dim),
                reverse: None,
            },
            scale: None,
        }
    }

    /// Register the base three plus one element per configured keyword.
    ///
    /// Names are auto-namespaced by the host (`todo.TODO` → `org.todo.TODO`),
    /// but `inherit` is NOT — it is resolved against the whole registry at
    /// theme-build time, so it names the full `org.todo.active`.
    pub fn register(kws: &crate::todo::Keywords) {
        let base = ThemeStyleSpec {
            inherit: None,
            fg: Some(ColorRef::Palette("text".to_string())),
            bg: None,
            modifiers: unset(),
            scale: None,
        };
        let _ = register_element("todo", "Base style for every TODO state.", &base);
        let _ = register_element(
            "todo.active",
            "Default for a not-done TODO state with no style of its own.",
            &spec("org.todo", Some("yellow"), true, false, false),
        );
        let _ = register_element(
            "todo.done",
            "Default for a done TODO state with no style of its own.",
            &spec("org.todo", Some("overlay"), false, false, true),
        );

        // OA.6: the other two things an agenda row says about itself. Both
        // are real org semantics that the org GRAMMAR does not carry — which
        // is why an agenda painted from the source file's tree-sitter parse
        // showed neither — so they get elements of their own to be styled and
        // overridden through, like the keywords above.
        let _ = register_element(
            "priority",
            "A headline's `[#A]` priority cookie.",
            &ThemeStyleSpec {
                inherit: None,
                fg: Some(ColorRef::Palette("red".to_string())),
                bg: None,
                modifiers: ModifierSet {
                    bold: Some(true),
                    ..unset()
                },
                scale: None,
            },
        );
        // OA.30: the bulk mark in the gutter. An element of its own so
        // `:colorscheme` and a user override can both reach it — a sign that
        // painted in a colour baked into this plugin would be the one gutter
        // glyph a theme could not touch.
        let _ = register_element(
            "agenda-mark",
            "The `>` on an agenda row marked for a bulk action.",
            &ThemeStyleSpec {
                inherit: None,
                fg: Some(ColorRef::Palette("yellow".to_string())),
                bg: None,
                modifiers: ModifierSet {
                    bold: Some(true),
                    ..unset()
                },
                scale: None,
            },
        );
        // OB.6: the sign on a running source block. Its own element for
        // agenda-mark's reason: a theme must be able to reach every glyph.
        let _ = register_element(
            babel::jobs::RUNNING_SIGN,
            "The sign on a source block's `#+begin_src` while it runs.",
            &ThemeStyleSpec {
                inherit: None,
                fg: Some(ColorRef::Palette("blue".to_string())),
                bg: None,
                modifiers: ModifierSet {
                    bold: Some(true),
                    ..unset()
                },
                scale: None,
            },
        );
        let _ = register_element(
            "tag",
            "A headline's trailing `:tag:` list.",
            &ThemeStyleSpec {
                inherit: None,
                fg: Some(ColorRef::Palette("overlay".to_string())),
                bg: None,
                modifiers: unset(),
                scale: None,
            },
        );

        // OA.15: the three words a log row's annotation leads with. Elements
        // rather than baked colours for the clock report's reason — a
        // hardcoded green survives `:colorscheme` and then sits in the
        // previous theme's palette — and separate from each other because
        // "finished", "spent time on" and "moved" are three different facts
        // and a reader scans the log for one of them.
        //
        // A state change's KEYWORDS are not styled here: they resolve through
        // `org.todo.<KEYWORD>`, registered above, so `WAITING` in a log row is
        // the yellow it is in every other view and a user's
        // `todo-keyword-styles` override reaches it with nothing added.
        for (name, doc, colour) in [
            (
                "log.closed",
                "The `Closed` label on an agenda log row.",
                "green",
            ),
            (
                "log.clocked",
                "The `Clocked` label on an agenda log row.",
                "blue",
            ),
            (
                "log.state",
                "The `State` label on an agenda log row.",
                "overlay",
            ),
        ] {
            let _ = register_element(
                name,
                doc,
                &ThemeStyleSpec {
                    inherit: None,
                    fg: Some(ColorRef::Palette(colour.to_string())),
                    bg: None,
                    modifiers: unset(),
                    scale: None,
                },
            );
        }

        for k in &kws.all {
            let parent = if k.done {
                "org.todo.done"
            } else {
                "org.todo.active"
            };
            let s = match conventional(&k.name) {
                Some((fg, bold, italic, dim)) => spec(parent, Some(fg), bold, italic, dim),
                // Not a conventional name: inherit and set nothing, so the
                // chain decides and a user override still has somewhere to
                // land.
                None => ThemeStyleSpec {
                    inherit: Some(parent.to_string()),
                    fg: None,
                    bg: None,
                    modifiers: unset(),
                    scale: None,
                },
            };
            // A failure costs that keyword its own colour and nothing
            // else: it still resolves through the chain. Deliberately not
            // logged — this component must not import `logging`, or it
            // stops instantiating against the grammar seam's sync linker
            // (see the world declaration).
            let _ = register_element(&format!("todo.{}", k.name), "A TODO state.", &s);
        }

        habit_elements();
    }

    /// HB.4 — the consistency graph's eight elements.
    ///
    /// Eight, not four: each of org's states has a solid and a muted variant,
    /// and the muted axis is what stops three weeks of ordinary kept days
    /// shouting as loudly as a miss. See `habit_graph`'s module doc.
    ///
    /// Colours follow org's faces — blue, green, yellow, red — resolved from
    /// the theme's palette rather than written as hex, so `:colorscheme` moves
    /// them. That is OA.16's lesson, which shipped hardcoded hex and had to be
    /// undone.
    ///
    /// Org fills the whole cell with a BACKGROUND colour. A terminal cell here
    /// carries a glyph the user reads, and a filled background behind it is a
    /// solid block, so the colour goes on the foreground instead. The muted
    /// variant dims rather than naming a second palette slot, which keeps the
    /// pair recognisably one colour under every theme.
    fn habit_elements() {
        use crate::habit_graph::DayState;
        for (state, slot, doc) in [
            (
                DayState::Clear,
                "blue",
                "A graph day before the habit is due again.",
            ),
            (
                DayState::Ready,
                "green",
                "A graph day the habit may be done on.",
            ),
            (DayState::Alert, "yellow", "The habit's deadline day."),
            (
                DayState::Overdue,
                "red",
                "A graph day the habit was missed on.",
            ),
        ] {
            for muted in [false, true] {
                let _ = register_element(
                    state.element(muted),
                    doc,
                    &ThemeStyleSpec {
                        inherit: None,
                        fg: Some(ColorRef::Palette(slot.to_string())),
                        bg: None,
                        modifiers: ModifierSet {
                            dim: Some(muted),
                            ..unset()
                        },
                        scale: None,
                    },
                );
            }
        }
    }

    /// TK.5 — the user's own per-keyword styles, as OVERRIDES.
    ///
    /// Deliberately not element defaults. A default sits BELOW the active
    /// theme in the resolution stack, so a theme that styled
    /// `org.todo.WAITING` would beat the user's configuration — backwards
    /// from what `org-todo-keyword-faces` means. An override sits above it.
    ///
    /// A style naming a keyword that is not configured is refused by the
    /// host (the element does not exist) and skipped here: the alternative
    /// is an override that lands nowhere and reads as the feature not
    /// working.
    pub fn apply_overrides(styles: &[(String, crate::todo::KeywordStyle)]) {
        for (name, st) in styles {
            let spec = ThemeStyleSpec {
                inherit: None,
                fg: st.fg.as_deref().map(colour),
                bg: st.bg.as_deref().map(colour),
                modifiers: ModifierSet {
                    bold: st.bold,
                    italic: st.italic,
                    underline: st.underline,
                    dim: st.dim,
                    reverse: None,
                },
                scale: None,
            };
            let _ = set_element_override(&format!("todo.{name}"), &spec);
        }
    }

    /// A palette key, or a literal `#rrggbb`.
    ///
    /// A palette key is the path that survives a colourscheme swap, so it is
    /// the default reading; `#rrggbb` is the escape hatch for a colour no
    /// key expresses. An unparseable `#…` falls back to being treated as a
    /// key, where an unknown key resolves through the inherit chain — the
    /// forgiving resolution the seam documents, so a typo is "looks
    /// inherited" rather than a crash.
    fn colour(v: &str) -> ColorRef {
        if let Some(hex) = v.strip_prefix('#') {
            if hex.len() == 6 {
                if let Ok(rgb) = u32::from_str_radix(hex, 16) {
                    return ColorRef::LiteralRgb(rgb);
                }
            }
        }
        ColorRef::Palette(v.to_string())
    }
}

/// TK.4 — the TODO-keyword highlight rules, generated from the option.
///
/// The static query cannot carry these: which words are keywords is
/// configuration, and a `#any-of?` list compiled into a file is a guess at it.
/// What the query CAN carry — and does — is the structure, which is the part
/// the grammar actually knows.
mod todo_query {
    use super::todo::Keywords;

    /// One rule per keyword, each capturing to that keyword's own element.
    ///
    /// ```scheme
    /// (headline (item . (expr) @org.todo.WAITING)
    ///   (#eq? @org.todo.WAITING "WAITING"))
    /// ```
    ///
    /// `.` anchors the expr to the start of the item, so a `TODO` in the
    /// middle of a title stays prose and a headline written inside a
    /// `#+BEGIN_SRC` block is not a headline — the case a regex over lines
    /// cannot get right, which is most of why this stayed on the tree.
    ///
    /// The capture name IS the element name, because that is exactly what
    /// TK.1 made resolvable: a capture the host does not recognise as a
    /// builtin category, but which names a registered theme element, becomes
    /// `Style::Element`.
    pub fn rules(kws: &Keywords) -> String {
        let mut out = String::new();
        for k in &kws.all {
            // `parse_keyword` refuses anything that is not letters, digits,
            // `_` or `-`, so nothing here needs escaping. That refusal is the
            // only thing standing between a config value and a query
            // compiler, which is why it is a hard error there rather than a
            // normalisation.
            debug_assert!(
                k.name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-'),
                "TK.2 must have refused this keyword"
            );
            out.push_str(&format!(
                "(headline (item . (expr) @org.todo.{kw})\n  (#eq? @org.todo.{kw} \"{kw}\"))\n",
                kw = k.name
            ));
        }
        out
    }
}

impl Guest for Component {
    /// OM.7's options. Auto-namespaced by the host to `org.*`, so these are
    /// `org.todo-keywords` and `org.highest-priority` to the user.
    /// TK.3: one theme element per TODO state, so `org-todo-keyword-faces`
    /// is an ordinary element override rather than a new mechanism.
    ///
    /// Runs before `register_languages` — the loader drains `theme` first —
    /// which is what lets TK.4's generated query name these elements.
    fn register_theme_elements() {
        todo_theme::register(&todo::parse_todo_keywords(&todo_keyword_lines().join("\n")));
        // TK.5: the user's own per-keyword styles, applied as overrides so
        // they sit ABOVE the theme. Applied here rather than anywhere else
        // because this is the one export where the `theme` import is live —
        // the seam's store is dropped when this returns.
        let (styles, _problems) = todo::styles_from_declared(
            crate::config_shape::read_option::<todo::DeclaredStyles>("todo-keyword-styles")
                .and_then(Result::ok)
                .unwrap_or_default(),
        );
        todo_theme::apply_overrides(&styles);
    }

    /// OA.30 — the one sign this plugin places: a marked agenda row.
    ///
    /// Declared once at load rather than carried on each placement, which is
    /// the split `signs.wit` argues for at length: the glyph and its theme
    /// element do not change while the editor runs, and re-crossing them for
    /// every marked line of every refresh would restate at 60Hz something that
    /// was settled at boot.
    fn register_signs() {
        babel::define_signs();
        // Priority 10 — vim's default, and the floor. A mark is a selection the
        // user just made and can undo with the next keystroke; a diagnostic is
        // a fact about their code. When both land on one row the diagnostic
        // wins, which is right: the mark is recoverable information and the
        // error is not.
        let _ = lattice::plugin_host::signs::define_sign(
            agenda_marks::MARK_SIGN,
            &lattice::plugin_host::signs::SignSpec {
                text: agenda_marks::MARK_GLYPH.to_string(),
                fallback: agenda_marks::MARK_GLYPH.to_string(),
                theme_element: agenda_marks::MARK_THEME_ELEMENT.to_string(),
                priority: 10,
                // The leftmost column, shared with diagnostics — this IS vim's
                // `signcolumn`, and a mark belongs there rather than in the
                // diff gutter it has nothing to do with.
                column: "mark".to_string(),
            },
        );
    }

    /// OR.5b: declare org's picker sources. One today (refile); roam's
    /// find-node and insert-node join it at OR.6/OR.7, which is the reason the
    /// seam had to stop being "one component IS one source".
    fn register_picker_sources() {
        lattice::plugin_host::picker_registry::register_picker_source(
            &lattice::plugin_host::types::PickerSourceSpec {
                history: None,
                id: REFILE_PICKER.to_string(),
                doc: "Org headlines a subtree can be refiled under".to_string(),
                args_schema: Vec::new(),
                args_hint: "[max-level]".to_string(),
                // Not live: the target set is the files on disk, and re-walking
                // them on every keystroke of the query would put a filesystem
                // walk on the typing path for a list that does not change while
                // the picker is open.
                live: false,
                // PP.2: NOT rooted. Refile targets come from the org-agenda
                // file set, not from the project — the same set whichever
                // project you are standing in — so the root a rooted prompt
                // would name has nothing to do with these rows.
                rooted: false,
                // PD.1: no delete verb. These rows are headlines inside
                // files; removing one is an edit to a document, not a list
                // being tidied, and `<C-d>` is neither the place nor the
                // affordance for it.
                delete_command: None,
                // OR.5: refile moves a subtree UNDER an existing headline, so
                // there is nothing here to create — a "create" row would have
                // to invent a parent, which is not what the user asked for.
                // Roam's own pickers are where the label earns its keep.
                create_label: None,
            },
        );
        // OR.6: roam's find-node. The SECOND source from this component, which
        // is what OR.5b existed to make possible.
        lattice::plugin_host::picker_registry::register_picker_source(&roam_find::spec());
        // OR.7c: a SECOND source over the same corpus. Distinct id, because
        // two sources sharing one would have the host resolve whichever it saw
        // last and silently drop the other.
        lattice::plugin_host::picker_registry::register_picker_source(&roam_insert::spec());
        // OR.9: what points at the note you are in. A picker rather than a
        // multibuffer because backlinks is navigation — you look at what links
        // here and go read it — and a picker is what navigation wants. The
        // read-in-place view is a separate question; see `roam_backlinks`.
        lattice::plugin_host::picker_registry::register_picker_source(&roam_backlinks::spec());
        // The chooser's files: `.org` files directly in one folder.
        lattice::plugin_host::picker_registry::register_picker_source(
            &lattice::plugin_host::types::PickerSourceSpec {
                history: None,
                id: CHOOSE_FILE_PICKER.to_string(),
                doc: "The .org files directly in a folder, to capture into or open an agenda for"
                    .to_string(),
                args_schema: Vec::new(),
                args_hint: "<folder> <command> [args…]".to_string(),
                // Not live: the folder does not change while the picker is
                // open, and a walk per keystroke would be on the typing path.
                live: false,
                // Not rooted: the folder is named by the caller, not by the
                // project the user is standing in.
                rooted: false,
                // No delete verb: removing a file is not tidying a list.
                delete_command: None,
                // Making a new file is the onboarding command's job, which
                // writes the file's skeleton; an empty file would not have one.
                create_label: None,
            },
        );
        // A property's allowed values, for `:org-set-property` to choose from:
        // restricted, and open (`:ETC`), which differ only in the create row.
        for (id, create_label) in [
            (PROPERTY_VALUES_PICKER, None),
            (PROPERTY_VALUES_ETC_PICKER, Some("Use: %s".to_string())),
        ] {
            lattice::plugin_host::picker_registry::register_picker_source(
                &lattice::plugin_host::types::PickerSourceSpec {
                    history: None,
                    id: id.to_string(),
                    doc: "A property's allowed values, to set it to".to_string(),
                    args_schema: Vec::new(),
                    args_hint: "<property> <value>…".to_string(),
                    // The values are the arguments: nothing changes while it
                    // is open.
                    live: false,
                    rooted: false,
                    delete_command: None,
                    create_label,
                },
            );
        }
        // CD.5: the capture drafts in the store.
        lattice::plugin_host::picker_registry::register_picker_source(
            &lattice::plugin_host::types::PickerSourceSpec {
                history: None,
                id: capture_drafts::DRAFTS_PICKER.to_string(),
                doc: "Capture drafts — saved or still open — to resume".to_string(),
                args_schema: Vec::new(),
                args_hint: String::new(),
                // Not live: the list is the store, which does not change while
                // the picker is open.
                live: false,
                // Not rooted: drafts are the same list in every project.
                rooted: false,
                // PD.1: no delete verb. Discarding a draft deletes its FILE, and
                // `<C-d>` must never touch disk; `C-c C-k` in the draft is the
                // verb for that.
                delete_command: None,
                create_label: None,
            },
        );
    }

    fn register_multibuffer_views() {
        lattice::plugin_host::multibuffer_view_registry::register_multibuffer_view(
            &lattice::plugin_host::types::MultibufferViewSpec {
                // The name `:org-agenda` already opens, unchanged — the trigger
                // does not move, only who declares what it opens.
                id: "agenda".to_string(),
                doc: "Every dated row an org file has, across your agenda files".to_string(),
                buffer_name: "*agenda*".to_string(),
                view_mode: None,
                // One agenda, re-scanned in place: a second `:org-agenda` must
                // not accumulate views.
                reuse: true,
                input: lattice::plugin_host::types::MultibufferViewInput::Scan,
            },
        );
    }

    fn register_options() {
        // OB.4: babel's `org.babel.*`, declared by its own module.
        babel::register_options();
        export::register_options();
        // TK.2 / TC.7: a LIST of sequence lines, not one newline-joined string.
        //
        // The lines keep emacs' own grammar — that grammar is org's public
        // spelling rather than an encoding worked around, and an emacs config
        // pasted here has to keep meaning what it meant. Decomposing it into a
        // record per keyword would have typed the parenthetical specs at the
        // cost of the one property this option was ported to have. What TC.7
        // changed is the container: `:describe-option` says `list<string>`, and
        // a TOML array is what a user writes.
        // Org's `org-global-properties`, each element in `#+PROPERTY:` syntax:
        // a pasted `#+PROPERTY:` line keeps its meaning, and `NAME_ALL` is how
        // org declares a vocabulary.
        let _ = crate::config_shape::register_option::<Vec<String>>(
            "global-properties",
            &Vec::new(),
            "Properties for every org file, one per element in `#+PROPERTY:` \
             syntax. `NAME_ALL` declares NAME's allowed values, which \
             `:org-set-property` offers and `S-<right>` / `S-<left>` step \
             through:\n\n\
             \x20 \"STATUS_ALL seed draft evergreen\"\n\n\
             An entry's, its ancestors', or its file's own `NAME_ALL` wins. \
             `:ETC` among the values allows others too.",
        );
        // Org's `org-tag-alist`, each element in `#+TAGS:` syntax, so a pasted
        // `#+TAGS:` line keeps its meaning.
        let _ = crate::config_shape::register_option::<Vec<String>>(
            "tag-alist",
            &Vec::new(),
            "Tags `:org-set-tags` offers for completion, in `#+TAGS:` \
             syntax, one line per element:\n\n\
             \x20 \"{ @home(h) @office(o) } health(e) work(w)\"\n\n\
             A file's own `#+TAGS:` lines replace these; an empty one turns \
             them off. The tags a file already uses are offered too. Group \
             markers and fast keys are accepted and read past.",
        );
        let _ = crate::config_shape::register_option::<allowed_values::DeclaredNotes>(
            "property-value-notes",
            &Vec::new(),
            "What a property's allowed values mean, shown beside each value \
             when `:org-set-property` offers them. One \
             `[[org.property-value-notes]]` per value, with `property`, \
             `value` and `note`. A note never changes what is allowed or \
             written.",
        );
        let _ = crate::config_shape::register_option::<Vec<String>>(
            "todo-keywords",
            &DEFAULT_TODO_KEYWORDS
                .iter()
                .map(|l| l.to_string())
                .collect(),
            "TODO keywords, one sequence per element, in emacs' \
             `org-todo-keywords` syntax:\n\n\
             \x20 \"sequence: TODO(t) NEXT(n) | DONE(d)\"\n\
             \x20 \"type: PROJECT TO-READ READING(!/!)\"\n\n\
             `|` separates not-done from done. `(t)` is a fast-select key. \
             `(@)` / `(!)` / `(@/!)` are logging specs \u{2014} parsed, not yet \
             acted on. A bare list with no `sequence:` / `type:` prefix is a \
             sequence, so the old flat spelling still means what it meant. \
             Cycling follows this option live; the per-keyword COLOURS resolve \
             at load, so a change needs a reload to recolour (emacs is the \
             same).",
        );
        // TK.5 / TC.7: per-keyword colours, a declared record list.
        //
        // The fit is exact rather than convenient: the modifiers were already
        // tri-state (`Some(true)` sets, `Some(false)` clears an inherited one,
        // `None` leaves it alone), which is precisely what an optional boolean
        // field in a schema means. `no-bold` — the spelling that existed only
        // because a line format has no way to write "false" — becomes
        // `bold = false`, which is what it always meant.
        let _ = crate::config_shape::register_option::<todo::DeclaredStyles>(
            "todo-keyword-styles",
            &Vec::new(),
            "Per-keyword colours \u{2014} the org-shaped spelling of \
             `org-todo-keyword-faces`. One `[[org.todo-keyword-styles]]` per \
             keyword with a `keyword` and any of `fg`, `bg`, `bold`, `italic`, \
             `underline`, `dim`.\n\n\
             `fg` / `bg` take a palette key (which follows a colourscheme swap) \
             or a literal `#rrggbb`. A modifier set to `false` CLEARS one \
             inherited from the state's default; omitted leaves it alone. These \
             are applied as theme OVERRIDES, so they beat the active \
             colourscheme \u{2014} but `:colorscheme` replaces the override set, \
             so a swap drops them until the next reload.",
        );
        let _ = register_option(
            "highest-priority",
            OptionType::String,
            DEFAULT_HIGHEST_PRIORITY,
            "The last priority letter `<leader>o,` cycles to. `C` gives A, B, C.",
        );
        // OC.2 / TC.5: the template SET, a STRUCTURED option — it declares its
        // schema and its value crosses as a tree.
        //
        // It used to be TOML inside a string, and that file's header said why:
        // an option was `boolean | integer | string`, a template is a record,
        // and an array-of-tables could not reach an option at all. It also said
        // what would happen if structured options ever landed — "the
        // declaration migrates and the template language does not change" —
        // and that is exactly this. The language is the same; what moved is who
        // parses it and who reports a bad field.
        let _ = crate::config_shape::register_option::<capture_templates::Declared>(
            "capture-templates",
            &DEFAULT_CAPTURE_TEMPLATES.to_vec(),
            "Your capture templates: one `[[org.capture-templates]]` per entry \
             with a `key`, a `description`, a `target` (`kind` = `file`, \
             `file+headline`, `file+olp` or `file+datetree`), and a `body` or \
             `body-file`. `type = \"table-line\"` inserts a table row. Unset \
             means `<leader>oc` files into `capture-file`. `:describe-option` \
             shows the full shape.",
        );
        // OR.11b / CT.8 — roam's own template set: the same type as
        // `capture-templates` in a second option, as emacs keeps
        // `org-roam-capture-templates` beside `org-capture-templates`.
        //
        // Default EMPTY, and that is the feature rather than an omission:
        // unset means creating a note writes the built-in stub and does not
        // prompt, so note creation works for every user who has never heard of
        // templates.
        let _ = crate::config_shape::register_option::<roam_templates::Declared>(
            "roam-capture-templates",
            &Vec::new(),
            "What a new org-roam note starts as: one \
             `[[org.roam-capture-templates]]` per entry, the same shape as \
             `capture-templates` with a required `target`. Its `file` is \
             relative to `roam-directory`, and `file+head` writes `head` only \
             into a new file. `${title}` / `${slug}` / `${id}` expand beside \
             the `%` placeholders. Unset means a new note is the built-in stub \
             and no menu is shown.",
        );
        let _ = register_option(
            "capture-file",
            OptionType::String,
            DEFAULT_CAPTURE_FILE,
            "Where `<leader>oc` files a capture when `capture-templates` is unset. \
             Absolute, or relative to the editor's working directory.",
        );
        // CD.4: emacs's `org-directory`, with emacs's default. PMF.8: it is
        // also where org may write — the manifest's `fs:write` grant follows
        // it, so its default here must stay the manifest template's.
        let _ = register_option(
            "directory",
            OptionType::String,
            "~/org",
            "Your org directory (default `~/org`). Capture drafts are kept in its \
             `captures/` subdirectory unless `capture-drafts-directory` says \
             otherwise. It also decides where org may write: archive, refile and \
             capture can file text under this directory and `roam-directory`, \
             and nowhere else. Setting it moves that access; `:plugins` shows \
             what is in force.",
        );
        let _ = register_option(
            "capture-drafts-directory",
            OptionType::String,
            "",
            "Where an in-progress capture is kept as a file, so `:w` saves it and \
             `:org-capture-drafts` can reopen it later. Unset means \
             `{org.directory}/captures`, else `captures/` beside \
             `capture-file`. With none of those set a capture still works but \
             cannot be saved as a draft.",
        );
        // CD.7: org-roam's reference back to the capture a note was started
        // from, for the verbs that write no link into it.
        let _ = register_option(
            "roam-capture-reference-origin",
            OptionType::Boolean,
            "true",
            "When a roam note is created from inside another capture (`C-c n f` \
             → create in a draft), give the new note a link back to that \
             capture: where its template says `${origin}`, else on a \
             `Reference:` line at the end.",
        );
        let _ = register_option(
            "capture-template",
            OptionType::String,
            DEFAULT_CAPTURE_TEMPLATE,
            "The single template a capture expands when `capture-templates` is \
             unset. `%?` is what you typed, `%U` / `%T` today's date inactive / \
             active, `%%` a literal percent.",
        );
        // AF.3: `org-agenda-files`, one path per line.
        //
        // Newline-separated and not `:`- or `,`-separated because a path may
        // contain either; not TOML-inside-a-string (`capture-templates`' shape)
        // because a list of paths is not a record and does not need one. The
        // cost is `capture-templates`' cost: options are
        // `boolean | integer | string` and there is no list kind, so
        // `:describe-option` shows a blob and `:set` cannot edit a multi-line
        // value meaningfully. If a list kind ever lands, this declaration
        // migrates and the meaning does not change.
        let _ = crate::config_shape::register_option::<Vec<String>>(
            "agenda-files",
            &Vec::new(),
            "Which files the agenda scans \u{2014} one path per element. A \
             directory means the org files directly in it, not its whole \
             subtree. Unset scans the project root, which is what nearly \
             everyone wants until they keep org files somewhere else.",
        );
        // AS.1: the dated section's window. Registered as a String rather than
        // an Integer to sit beside every other org option behind the one
        // `option_or` accessor — the seam has an Integer kind, but mixing
        // accessors for one subsystem's options buys nothing and costs a
        // second code path that can disagree about what "unset" means.
        let _ = register_option(
            "agenda-span",
            OptionType::String,
            DEFAULT_AGENDA_SPAN,
            "How many days past today the agenda's dated section covers. `7` \
             is a week counting today (emacs's default); `0` is the daily \
             agenda. Overdue items are shown by their own section regardless, \
             so a short span does not hide a missed deadline.",
        );
        // OA.15: what `l` shows. A String beside `agenda-span` for the reason
        // given there — one accessor per subsystem — and a comma/space list
        // rather than three booleans because it is emacs' own spelling and
        // because "which items" is one decision, not three.
        let _ = register_option(
            "agenda-log-mode-items",
            OptionType::String,
            DEFAULT_LOG_MODE_ITEMS,
            "Which log entries `l` admits into the agenda: any of `closed`, \
             `clock` and `state`, separated by commas or spaces, or `all`. \
             The default matches emacs \u{2014} what you finished and what you \
             spent time on. Log rows cover the span ENDING today, where the \
             plan covers the span starting today.",
        );
        // AS.2 / TC.6: the section set, a STRUCTURED option. It was TOML in a
        // string for `capture-templates`' reason and is a declared shape for
        // the same one — see `agenda_sections`. `when` is an `enum-of`, so a
        // typo is refused with the four valid spellings inline rather than
        // costing that block silently.
        let _ = crate::config_shape::register_option::<agenda_sections::Declared>(
            "agenda-sections",
            &Vec::new(),
            "The agenda's blocks: one `[[org.agenda-sections]]` per block with a \
             `title`, a `when` (`overdue`, `days`, `undated` or `any`), and \
             optionally `days`, `todo-only`, `min-priority` and `match`. A \
             `days` block with no `days` uses `org.agenda-span`. Unset gives \
             the built-in set: Overdue, Agenda, Unscheduled, Priority A.",
        );
        // OA.11 / TC.6: named agendas — `agenda-sections`' shape one level
        // deeper, and its `section` field IS `RawSection`, so a command's
        // blocks obey exactly the rules documented above. One declaration, so
        // there is no second place for `todo-only` to be spelled differently.
        let _ = crate::config_shape::register_option::<agenda_custom_commands::Declared>(
            "agenda-custom-commands",
            &Vec::new(),
            "Named agendas: one `[[org.agenda-custom-commands]]` per agenda \
             with a `key`, an optional `description`, and one or more `section` \
             blocks in `org.agenda-sections`' shape. The key is what selects \
             it. A command whose key names nothing, or a set that does not fit \
             the shape, falls back to the default agenda and says so in the \
             first header — a broken configuration costs you your layout, never \
             your rows. Unset means the default agenda, which is what nearly \
             everyone wants.",
        );
        // OR.4: the corpus root, with org-roam's default. PMF.8: org's second
        // `fs:write` grant follows it, so the default must stay the manifest
        // template's. A directory that does not exist keeps roam inert — see
        // `roam_scan::roam_directory`.
        let _ = register_option(
            "roam-directory",
            OptionType::String,
            "~/org-roam",
            "Where your org-roam notes live (default `~/org-roam`). `~` is \
             expanded. If the directory does not exist — or the option is set \
             to empty — roam is inert: no walk, no watcher, no index, and \
             `<CR>` on an `[[id:\u{2026}]]` link says so rather than blaming the \
             filesystem. It also decides where org may write, with \
             `directory`; a change reloads the plugin with the new access.",
        );
        let _ = register_option(
            "roam-dailies-directory",
            OptionType::String,
            "daily",
            "Where `:org-roam-dailies-*` files live. Relative to \
             `org.roam-directory` unless it starts with `/`.",
        );
        // HB.2: where a repeating task's state-change line goes.
        //
        // Defaults ON, which is NOT emacs' default (`org-log-into-drawer` is
        // nil there). The UX-follows-convention rule decides it: essentially
        // every real org configuration sets this — Dhruva's does — because
        // loose log lines under a habit are what people migrate away from once
        // a file has a few months of history in it. Org reads both spellings,
        // so the cost of the deviation is placement, not compatibility.
        // HB.6: the derived analytics beside the graph.
        //
        // Defaults ON because deriving them is the whole reason the design
        // refuses to store them (§1) — a number nobody sees is a number nobody
        // checks. Off is a real setting rather than a courtesy: the graph is
        // 29 cells and the suffix is a dozen more, which is a real cost on a
        // narrow terminal, and someone who wants org's picture exactly should
        // be able to have it.
        let _ = register_option(
            "agenda-auto-refresh",
            OptionType::Boolean,
            DEFAULT_AGENDA_AUTO_REFRESH,
            "Re-scan an open agenda when one of its files changes outside \
             lattice: a `git pull`, a sync tool, another editor. The same \
             re-scan as `gr`; it keeps the view's span and filters and \
             leaves unsaved buffers alone.",
        );
        let _ = register_option(
            "habit-stats",
            OptionType::Boolean,
            "true",
            "Append the streak, completion rate and weakest weekday to a \
             habit's consistency graph in the agenda.",
        );
        let _ = register_option(
            "log-into-drawer",
            OptionType::Boolean,
            "true",
            "Write state-change log lines into a `:LOGBOOK:` drawer rather \
             than loose under the headline (emacs' `org-log-into-drawer`).",
        );
        let _ = register_option(
            "inline-images",
            OptionType::Boolean,
            DEFAULT_INLINE_IMAGES,
            "Draw `[[file:…]]` image links inline. Off by default: an org file \
             can reference anything, and only the GPUI peer can draw them.",
        );
        // Other plugins may add to these three, never replace them: an
        // extension contributes its folder, its capture group and its
        // dashboard, and the readers below put the user's own entries first.
        // The user's value is untouched and `:describe-option` lists each
        // contribution by plugin.
        for name in [
            "agenda-files",
            "capture-templates",
            "agenda-custom-commands",
        ] {
            let _ = crate::config_shape::accept_contributions(name);
        }
    }

    fn register_languages() {
        let _ = register_language(&LanguageSpec {
            name: "org".to_string(),
            // The grammar's export is `tree_sitter_org`, which matches the
            // language name — so this is the common case and the field is
            // absent. It exists for grammars whose upstream name differs
            // (lattice's own `sql` rides `sequel`).
            grammar_name: None,
            extensions: vec!["org".to_string(), "org_archive".to_string()],
            grammar: GRAMMAR.to_vec(),
            // TK.4: the static structure, plus one generated rule per
            // configured keyword. Generated rather than compiled in because
            // which words are keywords is configuration — the hardcoded
            // `#any-of?` list this replaces could only ever guess, and
            // against a real config it missed nine of thirteen.
            highlights: Some(format!(
                "{}\n{}",
                include_str!("../queries/highlights.scm"),
                todo_query::rules(&todo::parse_todo_keywords(&todo_keyword_lines().join("\n")))
            )),
            folds: Some(include_str!("../queries/folds.scm").to_string()),
            // The language a `#+begin_src` block names, so its body is
            // highlighted by that language's own grammar (the markdown
            // fenced-block path, reused verbatim host-side).
            injections: Some(include_str!("../queries/injections.scm").to_string()),
            indents: None,
            textobjects: None,
            conceal_rules: conceal_rules(),
        });
    }

    /// `org-mode`, the major for the language declared above (OM.2).
    ///
    /// `target_language` is the whole point: it names the language by the same
    /// canonical string `register_language` used, the host indexes it, and a
    /// `.org` document resolves onto this mode through the ordinary
    /// `resolve_major_mode` path — the same one `rust-mode` takes. There is no
    /// org branch anywhere in the host.
    ///
    /// `Manual` activation is not a contradiction: the policy governs
    /// *explicit* activation, while a major bound to a language is activated by
    /// language resolution. It is the minors (org-todo, org-table) that will
    /// carry `Majors(["org-mode"])`.
    ///
    /// OM.3: the mode now carries its chords. Each binds to an action THIS
    /// plugin registered through the `grammar` seam, resolved by name against
    /// the command registry at bind time — which is why the loader must drain
    /// `grammar` before `modes` (OM.0 made that structural rather than a
    /// comment in this file's manifest).
    ///
    /// `<leader>oh` / `ol` and their capitals are the adapted nvim-orgmode set.
    /// nvim binds `<<` / `>>` / `<s` / `>s`, none of which are reachable here:
    /// `<` and `>` are TERMINAL operator bindings, so the trie resolves them on
    /// the first key and the second never arrives. Shadowing the operators
    /// inside org buffers would have bought the literal chords at the price of
    /// `>ap` and `ciw`, which is a bad trade for one filetype (org-mode.md
    /// §5.1). The letters are evil-org's directional `h`/`l`, so the mnemonic
    /// survives the move.
    // ── OC.6: the clock's async side ──────────────────────────────────────
    //
    // These three run in the EVENTS store — a different `Store`, with a
    // different linear memory, from the grammar store the chords run in. That
    // separation is the design (D6): the buffer edit must be synchronous, and
    // the session, the minute wake and the modeline must not be.

    /// Subscribe to org's own clock events, and declare the modeline element
    /// this plugin owns.
    ///
    /// The descriptor is registered here rather than on first use because
    /// `modeline.md` §6 says an owner registers on load — and because
    /// registering it lazily would mean the very first `emit-segment` lands in
    /// the content store keyed by an id no descriptor names, and renders
    /// nothing. Priority 8 puts it right of `lsp` (5) and `claude-code` (6) and
    /// left of `core.position` (10).
    fn register_events() {
        babel::register_events();
        export::register_events();
        events::subscribe(
            &EventFilter {
                kinds: Some(vec![EventKind::Plugin]),
                path_globs: None,
                major_modes: None,
                minor_modes: None,
            },
            ON_CLOCK_EVENT,
        );
        ui::register_segment(CLOCK_SEGMENT, UiZone::Right, 8);
        // OR.4b: the scan's progress. Priority 9 puts it right of the
        // clock and left of `core.position`.
        ui::register_segment(ROAM_SEGMENT, UiZone::Right, 9);
        // OR.4: the roam index. Everything below is a no-op when
        // `org.roam-directory` is unset — no walk, no watcher, no store write —
        // so an org user who keeps no zettelkasten pays nothing for it.
        //
        // The subscription is UNCONDITIONAL, and the walk is not. A plugin
        // loads before the user's `init.rs` has necessarily set
        // `org.roam-directory` (that is the documented `plugin-loaded`
        // pattern), so a subscription armed only when the option is already set
        // would never arm for the user who configures roam the documented way.
        // A subscription with no watch behind it receives nothing and costs
        // nothing; `sync_all` arms the watch when there is a directory to
        // watch.
        events::subscribe(
            &EventFilter {
                kinds: Some(vec![EventKind::FilesChanged]),
                path_globs: None,
                major_modes: None,
                minor_modes: None,
            },
            ON_ROAM_FILES_CHANGED,
        );
        // OR.4a: and the option itself. The boot walk below runs BEFORE a
        // user's `init.rs` has set `org.roam-directory` — that is the
        // documented `plugin-loaded` config shape — so without this the walk
        // reads an unset option and roam is silently inert for exactly the
        // users who configured it correctly.
        //
        // Unconditional, like the watch subscription above and for the same
        // reason: an option that is never set delivers nothing and costs
        // nothing.
        events::subscribe(
            &EventFilter {
                kinds: Some(vec![EventKind::OptionChanged]),
                path_globs: None,
                major_modes: None,
                minor_modes: None,
            },
            ON_ROAM_OPTION_CHANGED,
        );
        // OA.15b: the log mode's BODY.
        //
        // A native minor supplies one itself; a plugin mode is data with a
        // no-op `on_activate`, so this subscription is what makes
        // `org-agenda-log-mode` a switch rather than a label. Both directions
        // are needed — without the deactivation half, `l` would turn log rows
        // on and never off, with the mode reporting itself inactive.
        events::subscribe(
            &EventFilter {
                kinds: Some(vec![EventKind::MinorActivated, EventKind::MinorDeactivated]),
                path_globs: None,
                major_modes: None,
                minor_modes: None,
            },
            ON_AGENDA_LOG_MODE,
        );
        // The open agenda's refresh (`agenda_watch`). Unconditional and cheap:
        // with no agenda open both events are a lookup and a drop.
        events::subscribe(
            &EventFilter {
                kinds: Some(vec![EventKind::DocumentSaved, EventKind::DocumentClosed]),
                path_globs: None,
                major_modes: None,
                minor_modes: None,
            },
            ON_AGENDA_DOCUMENT_EVENT,
        );
        // Boot does a full walk, because lattice was not running while the
        // corpus changed and a watcher cannot report what it did not see.
        // Unchanged files cost a read and a hash; only moved ones parse. A
        // no-op when roam is unconfigured.
        //
        // OR.4b: `begin` only QUEUES the walk. The indexing happens one batch
        // per call, driven by `EV_ROAM_SCAN_STEP` below — a whole corpus in
        // this one call is what used to trap and quarantine the plugin.
        arm_roam_scan();
    }

    /// The grammar store told us a clock started or stopped.
    ///
    /// The payload is org's own — both ends are this plugin, and the host moves
    /// the bytes without reading them — so it is a tab-separated string rather
    /// than MessagePack, which would have cost a dependency for two fields.
    fn on_event(handler: u32, ev: Event) {
        if handler == export::ON_OUTPUT_MODE {
            export::on_event(&ev);
            return;
        }
        if handler == export::ON_PDF_JOB {
            export::on_job_event(&ev);
            return;
        }
        // OR.4: a batch of changed paths. Re-indexing happens HERE, on the
        // event actor's own task, so it reaches the store with no keystroke
        // involved — which is the property the whole watcher exists for.
        //
        // Queued, then drained by `EV_ROAM_REINDEX_STEP` in time-bounded
        // steps. A sync landing dozens of notes in one event used to be
        // indexed in this one call and trap on the epoch deadline.
        if handler == ON_ROAM_FILES_CHANGED {
            if let Event::FilesChanged(paths) = ev {
                if roam_scan::enqueue(&paths) {
                    host_services::emit_event(EV_ROAM_REINDEX_STEP, &[]);
                }
                refresh_agenda_for(&paths);
            }
            return;
        }
        if handler == ON_AGENDA_DOCUMENT_EVENT {
            match ev {
                Event::DocumentSaved(saved) => agenda_watch::saved(saved.path),
                Event::DocumentClosed(buffer) => agenda_watch::closed(buffer as u32),
                _ => {}
            }
            return;
        }
        // OR.4a: the corpus root was named (or moved). Walk it.
        //
        // Filtered by NAME here rather than by the subscription, because the
        // event filter has no option-name field — every option change is
        // delivered and this arm decides. `roam-dailies-directory` is
        // deliberately not included: it changes where a journal FILE goes, not
        // which tree is indexed, and the walk covers it either way when it sits
        // under the roam directory.
        if handler == ON_ROAM_OPTION_CHANGED {
            if let Event::OptionChanged(c) = ev {
                // The agenda's roots moved while one is open: watch the new
                // ones. The old watches stay until reload, which costs a few
                // filtered-out events and nothing else.
                if c.name == "org.agenda-files" {
                    if agenda_watch::open_buffer().is_some() {
                        agenda_watch::arm(&agenda_roots(
                            agenda_files_user(),
                            agenda_files_contributed(),
                        ));
                    }
                    return;
                }
                if c.name != "org.roam-directory" {
                    return;
                }
                // Re-reads the option, arms the watch on the new root and
                // queues a fresh scan. The generation bump inside `begin` is
                // what stops a chain still draining the OLD root, rather than
                // letting two interleave their writes.
                //
                // A cleared value queues nothing, which is the honest answer
                // for "roam is now unconfigured" — the stale index stays until
                // something replaces it rather than the picker going empty
                // with no explanation.
                arm_roam_scan();
            }
            return;
        }
        // OA.15b: log mode went on or off. Derive the `log=` argument from the
        // mode's new state and re-open the view — the mode is the truth, the
        // argument is its shadow.
        if handler == ON_AGENDA_LOG_MODE {
            let (mode, on, m_buffer) = match &ev {
                Event::MinorActivated(m) => (m.mode.as_str(), true, m.buffer as u32),
                Event::MinorDeactivated(m) => (m.mode.as_str(), false, m.buffer as u32),
                _ => return,
            };
            // Filtered by NAME here rather than by the subscription, because
            // the event filter has no mode field — every minor's lifecycle is
            // delivered and this arm decides. Same shape as
            // `ON_ROAM_OPTION_CHANGED` two arms up.
            // The open agenda follows its files: its view mode coming on is
            // how org learns an agenda is open, and in which buffer.
            if mode == "org-agenda-mode" {
                if on {
                    agenda_watch::opened(
                        m_buffer,
                        &agenda_roots(agenda_files_user(), agenda_files_contributed()),
                    );
                } else {
                    agenda_watch::closed(m_buffer);
                }
                return;
            }
            if mode != AGENDA_LOG_MODE_ID {
                return;
            }
            // OA.28: `event-mode-lifecycle` carries the buffer the mode went
            // on in, so this reads the view directly. It used to read the scan
            // seam's copy from the EVENTS seam — a third Store, a third default.
            let mut view = view_of(m_buffer);
            view.log = on.then(|| {
                // Read from the option every time the mode goes ON rather than
                // remembered from last time: `:set org.agenda-log-mode-items`
                // has to take effect on the next `l`, and a remembered set
                // would make the option appear not to work until the view was
                // closed.
                let (items, _problems) = agenda_log::LogItems::parse(&option_or(
                    "agenda-log-mode-items",
                    DEFAULT_LOG_MODE_ITEMS,
                ));
                // A set that parsed to nothing would make "on" produce a view
                // identical to "off" — indistinguishable from a dead key.
                // Emacs' default is what a misconfigured option falls back to.
                if items.any() {
                    items
                } else {
                    agenda_log::LogItems::DEFAULT
                }
            });
            // OA.15a's seam. An `Effect` return is not available here —
            // `on-event` answers `()` by construction — which is precisely the
            // gap that slice closed.
            lattice::plugin_host::multibuffer_view_registry::refresh_view(
                "agenda",
                &view.to_args(),
            );
            return;
        }
        // OB.6: a babel job's output and its end.
        if handler == babel::ON_JOB {
            babel::on_job_event(ev);
            return;
        }
        if handler != ON_CLOCK_EVENT {
            return;
        }
        let Event::Plugin(p) = ev else { return };
        match p.name.as_str() {
            EV_CLOCK_STARTED => {
                let payload = String::from_utf8_lossy(&p.payload).into_owned();
                let (started, title) = match payload.split_once('\t') {
                    Some((s, t)) => (s.parse::<i64>().unwrap_or(0), t.to_string()),
                    None => return,
                };
                // Replace rather than stack: a second start cancels the first
                // wake, so a clock-in that somehow raced a clock-out cannot
                // leave an orphan timer ticking for the rest of the session.
                SESSION.with(|s| {
                    if let Some(old) = s.borrow_mut().take() {
                        events::cancel_wake(old.wake);
                    }
                    // Every 60s. `on-wake` is a full guest call, so this is the
                    // rate the segment can change at — a clock reads in whole
                    // minutes, so a faster tick would buy nothing visible.
                    let wake = events::wake_every(60_000);
                    *s.borrow_mut() = Some(ClockSession {
                        started,
                        title,
                        wake,
                    });
                });
                // Immediately, not on the first wake — otherwise `◷ 0:00` takes
                // up to a minute to appear and the chord looks like it failed.
                publish_clock_segment();
            }
            EV_ROAM_SYNC => {
                // OR.4b: queue the walk, then let the batch chain drain it.
                arm_roam_scan();
            }
            // OR.4b: one batch, then re-arm. The generation rides in the
            // payload so a chain from a previous root stops here rather than
            // interleaving its writes with the current scan's.
            EV_ROAM_SCAN_STEP => {
                let generation = String::from_utf8_lossy(&p.payload)
                    .parse::<u64>()
                    .unwrap_or(0);
                if roam_scan::step(generation) {
                    host_services::emit_event(EV_ROAM_SCAN_STEP, generation.to_string().as_bytes());
                }
            }
            EV_ROAM_REINDEX_STEP => {
                if roam_scan::drain_step() {
                    host_services::emit_event(EV_ROAM_REINDEX_STEP, &[]);
                }
            }
            EV_CLOCK_STOPPED => {
                SESSION.with(|s| {
                    if let Some(old) = s.borrow_mut().take() {
                        events::cancel_wake(old.wake);
                    }
                });
                publish_clock_segment();
            }
            // Babel: a key's plan request, then the run the plan starts.
            babel::run::EV_PLAN => babel::planner::on_plan(&p.payload),
            babel::planner::EV_PLAN_STEP => babel::planner::on_step(&p.payload),
            babel::jobs::EV_RELEASE => babel::jobs::on_release(),
            babel::run::EV_CANCEL => babel::jobs::on_cancel(&p.payload),
            export::pipeline::EV_REQUESTED => export::pipeline::on_requested(&p.payload),
            export::pipeline::EV_STEP => export::pipeline::on_step(&p.payload),
            export::pipeline::EV_CANCEL => export::pipeline::on_cancel(),
            export::pipeline::EV_RUN_BLOCKS => export::pipeline::on_run_blocks(&p.payload),
            export::pipeline::EV_KEEP_RESULTS => export::pipeline::on_keep_results(&p.payload),
            _ => {}
        }
    }

    /// A minute passed. Re-render the segment.
    ///
    /// Deliberately re-reads the clock rather than counting wakes: a wake fires
    /// no *sooner* than its interval and may be late under load, so a counter
    /// would drift behind the real elapsed time and never catch up.
    fn on_wake(_id: u32) {
        publish_clock_segment();
    }

    fn register_modes() {
        // OB.4: `org-babel-mode`, declared by its own module.
        babel::register();
        export::register();
        let bind = |chord: &str, command: &str| ModeKeymapBinding {
            binding_mode: BindingMode::Normal,
            chord: chord.to_string(),
            command: command.to_string(),
        };
        // OS.4: the Insert-mode peer. A separate closure rather than a second
        // parameter on `bind`, so the forty-odd existing Normal binds below are
        // not all rewritten to say `Normal` out loud.
        // OS.10: the Visual peer. Reachable at all only because OS.0d stopped
        // Visual stripping ALT (and SHIFT, which is why `<M-S-Right>` and
        // `<M-Right>` stayed distinct).
        let vbind = |chord: &str, command: &str| ModeKeymapBinding {
            binding_mode: BindingMode::Visual,
            chord: chord.to_string(),
            command: command.to_string(),
        };
        let ibind = |chord: &str, command: &str| ModeKeymapBinding {
            binding_mode: BindingMode::Insert,
            chord: chord.to_string(),
            command: command.to_string(),
        };
        register_mode(&ModeDeclaration {
            id: "org-mode".to_string(),
            kind: ModeKind::Major,
            activation_policy: ActivationPolicy::Manual,
            capabilities: ModeCapabilities::empty(),
            keymap: vec![
                bind("<leader>oh", "org-promote-headline"),
                bind("<leader>ol", "org-demote-headline"),
                bind("<leader>oH", "org-promote-subtree"),
                bind("<leader>oL", "org-demote-subtree"),
                // OM.6. `oK` / `oJ` are nvim-orgmode's verbatim — vim's own
                // `K` / `J` are not shadowed because these sit behind the
                // `<leader>o` prefix.
                bind("<leader>oK", "org-move-subtree-up"),
                bind("<leader>oJ", "org-move-subtree-down"),
                // OS.4: `<M-CR>` is org's own spelling, in Normal AND Insert —
                // the gesture is most useful mid-typing, which is where emacs
                // users reach for it. `<leader><CR>` stays: it is the portable
                // spelling, and a terminal that cannot send `<M-CR>` (see OS.1)
                // must still reach the verb.
                bind("<M-CR>", "org-meta-return"),
                ibind("<M-CR>", "org-meta-return"),
                // OS.5. `<M-S-CR>` needs OS.1's keyboard-protocol push to be
                // typable in a terminal at all; GPUI has always delivered it.
                bind("<M-S-CR>", "org-insert-todo-heading"),
                ibind("<M-S-CR>", "org-insert-todo-heading"),
                // `<leader>oi` -- the letter OA.27 left deliberately free,
                // noting `i` as "the natural prefix for inserting things".
                bind("<leader>oi", "org-insert-subheading"),
                // OS.6. Normal only: §5.6.2 puts restructuring verbs in Normal,
                // and OS.8 gives Insert its own spelling. Reachable at all only
                // because OS.0c stopped Normal stripping ALT.
                bind("<M-Left>", "org-meta-left"),
                bind("<M-Right>", "org-meta-right"),
                bind("<M-S-Left>", "org-shift-meta-left"),
                bind("<M-S-Right>", "org-shift-meta-right"),
                // The hjkl peers. Same ActionIds, so there is one verb with two
                // spellings rather than two verbs: emacs muscle memory reaches
                // for the arrows, vim muscle memory does not want to leave the
                // home row, and org users routinely have both. `h`/`l` are the
                // horizontal pair (promote/demote, outdent/indent) and `k`/`j`
                // the vertical one (move up/down), matching the motions they
                // already mean everywhere else in the editor.
                bind("<M-h>", "org-meta-left"),
                bind("<M-l>", "org-meta-right"),
                bind("<M-S-h>", "org-shift-meta-left"),
                bind("<M-S-l>", "org-shift-meta-right"),
                // OS.7. `<leader>oK` / `oJ` stay bound and unchanged.
                bind("<M-Up>", "org-meta-up"),
                bind("<M-Down>", "org-meta-down"),
                bind("<M-k>", "org-meta-up"),
                bind("<M-j>", "org-meta-down"),
                // Emacs's subtree-explicit peers, the SAME ActionIds: on a
                // headline both spellings mean the subtree, which is what
                // org's own move does. Binding them apart would invent a
                // distinction org does not make.
                bind("<M-S-Up>", "org-meta-up"),
                bind("<M-S-Down>", "org-meta-down"),
                bind("<M-S-k>", "org-meta-up"),
                bind("<M-S-j>", "org-meta-down"),
                // OS.8. Insert ONLY, and the only org chords that DECLINE:
                // vim's own `<C-t>` / `<C-d>` shiftwidth indent lives
                // underneath them.
                ibind("<C-t>", "org-indent-item-insert"),
                ibind("<C-d>", "org-outdent-item-insert"),
                // OS.9. `<C-c>-` is safe because `<C-c>` is only ever a PREFIX
                // here -- `<C-c>*` already lives beside it. A TERMINAL binding
                // on `<C-c>` itself would kill every longer chord under it.
                bind("<leader>o-", "org-cycle-list-bullet"),
                bind("<C-c>-", "org-cycle-list-bullet"),
                bind("<leader>o_", "org-toggle-item"),
                // OS.10: the Visual peers. Every one routes through the same
                // body as its Normal spelling; the region is read from
                // `ctx.selection` (OS.2) and collapses to the point-scoped path
                // when there is none.
                vbind("<M-Left>", "org-meta-left"),
                vbind("<M-Right>", "org-meta-right"),
                vbind("<M-S-Left>", "org-shift-meta-left"),
                vbind("<M-S-Right>", "org-shift-meta-right"),
                vbind("<M-h>", "org-meta-left"),
                vbind("<M-l>", "org-meta-right"),
                vbind("<M-S-h>", "org-shift-meta-left"),
                vbind("<M-S-l>", "org-shift-meta-right"),
                // OX.3: `C-c C-x C-b` is org's region verb, and the only one
                // — it drives every box in the region to ONE state. The
                // `<C-Space>` peer that used to sit here flipped each box from
                // its own state (OS.10), which org has no equivalent of; it
                // went with the chord.
                vbind("<C-c><C-x><C-b>", "org-toggle-checkbox-set"),
                bind("<leader><CR>", "org-meta-return"),
                bind("<leader>o*", "org-toggle-heading"),
                // OM.6b: org's own `C-c C-x C-a`, spelled the way
                // nvim-orgmode spells it.
                bind("<leader>o$", "org-archive-subtree"),
                // OC.6 / OA.27 — the clock, under `<leader>ox…`.
                //
                // **`ox` because emacs is `C-c C-x`.** Clocking is the whole
                // reason that prefix exists in org, and the letters under it
                // are org's own: `i` in, `o` out, `q` cancel, `j` goto. A hand
                // that knows emacs already types the second and third keys
                // correctly; only the entry into the prefix differs.
                //
                // OA.27 moved them off the flat `<leader>oi` / `oO` / `oq` /
                // `oj` they landed on at OC.6. Those were chosen because the
                // letters were free, which is a reason to pick a key and not a
                // reason to keep one: they scattered a five-command group
                // across the top level, spent the scarce single letters `i`,
                // `q` and `j` on it, and left `i` — the natural prefix for
                // inserting things — meaning "clock in".
                //
                // `<leader>oi` is now free. Deliberately left free rather than
                // filled: this slice is a reorganisation, and inventing an
                // insert group to justify it would be the feature creep the
                // reorganisation is meant to make room for.
                bind("<leader>oxi", "org-clock-in"),
                bind("<leader>oxo", "org-clock-out"),
                bind("<leader>oxq", "org-clock-cancel"),
                bind("<leader>oxj", "org-clock-goto"),
                // OC.9: emacs spells resume `C-c C-x C-x`, which would be
                // `oxx` — a doubled letter that says nothing. `r` for resume
                // is the mnemonic the rest of this group already uses, and the
                // command has no muscle memory to protect: it is org-mode's
                // own `org-clock-in-last`, which few people bind at all.
                bind("<leader>oxr", "org-clock-resume"),
                // The emacs spelling too, letter for letter, on the same
                // `ActionId`s — the pattern `<leader>on…` / `<C-c>n…` already
                // set for roam. Safe for `<C-c>`'s reason: it is only ever a
                // PREFIX here, so `<C-c>` alone stays vim's interrupt.
                //
                // No conflict with org's terminal `<C-x>` (timestamp
                // decrement, OM.9): that is `<C-x>` as the FIRST key, and this
                // reaches it only after `<C-c>`, which the trie is already
                // waiting on.
                bind("<C-c><C-x><C-i>", "org-clock-in"),
                bind("<C-c><C-x><C-o>", "org-clock-out"),
                bind("<C-c><C-x><C-q>", "org-clock-cancel"),
                bind("<C-c><C-x><C-j>", "org-clock-goto"),
                bind("<C-c><C-x><C-x>", "org-clock-resume"),
                // OM.11: opens the target picker; `org-refile-to` is the
                // second hop and is NOT bound — it is invoked by the picker's
                // accept, never typed.
                bind("<leader>or", "org-refile"),
                // OM.13 — the emacs spellings, letter for letter.
                //
                // These commands existed with the vim spelling alone, and
                // `<C-c>` gained an emacs peer only for the slices that
                // happened to touch it (schedule/deadline at OA.25, the clock
                // at OA.27). A half-copied set is the failure
                // `prefer-minor-modes-over-duplication` names: the gap
                // announces itself to nobody, and `<C-c><C-t>` was reported as
                // broken rather than absent.
                //
                // Safe for `<C-c>`'s usual reason — only ever a PREFIX here, so
                // `<C-c>` alone stays vim's interrupt.
                bind("<C-c><C-w>", "org-refile"),
                bind("<C-c><C-o>", "org-open-link"),
                bind("<C-c><C-x><C-a>", "org-archive-subtree"),
                bind("<C-c><C-x><C-v>", "org-toggle-inline-images"),
                bind("<C-c>*", "org-toggle-heading"),
                // OE.3 — emacs' `C-c C-c`, on the MAJOR and deliberately not
                // on a minor.
                //
                // A capture buffer is a form, and lattice's `form-mode`, a
                // minor, binds the same chord to file it. A MINOR's layer
                // beats its major's — which is what guarantees a capture
                // buffer files instead of dispatching. Bound on
                // `org-todo-mode` (a minor) first, this competed with capture
                // minor-to-minor, the order is not either mode's to control,
                // and capture lost: `C-c C-c` opened a TAGS prompt on the
                // template's headline and the note was never written. The
                // test that presses the chord rather than dispatching the
                // action by name is what caught it.
                //
                // It is also org's first TERMINAL binding under `<C-c>`, and
                // must stay the only one: every other org chord here is a
                // PREFIX (`<C-c>a`, `<C-c>n…`, `<C-c><C-x>…`), and a terminal
                // node kills any longer chord grown beneath it —
                // `KeymapTrie::lookup` answers `Bound` at the first binding
                // and never consults children.
                bind("<C-c><C-c>", "org-ctrl-c-ctrl-c"),
                // IM.7: images are off by default, so the toggle is how most
                // users will ever turn them on.
                bind("<leader>oI", "org-toggle-inline-images"),
                // OX.3: the checkbox verbs are org's, and only org's.
                //
                // `<C-Space>` used to be bound here under a comment calling it
                // "org's own binding". It is not: `C-SPC` is emacs'
                // `set-mark-command`, and evil-org does not rebind checkboxes
                // at all. Org has exactly two — `C-c C-c` on a box toggles it
                // (the dispatcher above already routes that), and this one
                // sets many at once. Muscle memory is the dominant cost on a
                // surface like this, and an invented third chord spends it for
                // nothing.
                bind("<C-c><C-x><C-b>", "org-toggle-checkbox-set"),
                // OM.9: `<C-a>` / `<C-x>` are vim's increment / decrement.
                // These SHADOW them inside org buffers and DECLINE off a
                // timestamp, so the builtin still works on ordinary numbers —
                // the one place in this plugin where declining is right.
                bind("<leader>oo", "org-open-link"),
                // OL.3: `<CR>` follows a link and declines everywhere
                // else, so the builtin motion still works. `<leader>oo`
                // stays — it is the explicit form, it works when the
                // cursor is outside the link's span, and removing a
                // working chord to make room costs muscle memory for
                // nothing.
                bind("<CR>", "org-follow-link"),
                bind("<C-a>", "org-timestamp-up"),
                bind("<C-x>", "org-timestamp-down"),
                // Motions, kept verbatim from nvim-orgmode — `]` and `[` are
                // prefixes rather than terminal bindings, so unlike `>>` / `<<`
                // these transplant unchanged. `g{` is emacs's
                // `outline-up-heading`; lattice's own `zp` walks the FOLD
                // hierarchy, which coincides with the headline hierarchy in org
                // but is a different thing, so both earn their place.
                bind("]]", "org-next-headline"),
                bind("[[", "org-prev-headline"),
                bind("g{", "org-parent-headline"),
                // Text objects (OM.4b). The host sees that these name TEXT
                // OBJECTS rather than actions and expands each into
                // `<operator><chord>` rows in this mode's own layer, plus a
                // Visual binding — so `dar` deletes a subtree through the
                // ORDINARY delete operator and no org-specific chord is
                // involved.
                //
                // `ir` / `ar` for the subtree, not `is` / `as`: `s` is already
                // vim's SENTENCE object, and nvim-orgmode uses `r` (subtRee)
                // for exactly that reason.
                bind("ih", "org-inner-headline"),
                bind("ah", "org-around-headline"),
                bind("ir", "org-inner-subtree"),
                bind("ar", "org-around-subtree"),
                // Visibility cycling. The behaviour is already native —
                // `AppEffect::CycleFoldAtCursor` was written for org and its
                // doc comment says so — so these actions route to it rather
                // than reimplementing anything. `z<Space>` / `z<Tab>` keep
                // working; this adds org's own keys on top.
                bind("<Tab>", "org-cycle"),
                bind("<S-Tab>", "org-global-cycle"),
            ],
            target_language: Some("org".to_string()),
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            // MO.3 — the reason mode option overrides exist.
            //
            // Org's folding is structural: headline nesting IS the fold tree,
            // and `foldmethod=syntax` is what produces it. Until the seam
            // carried options, org could only *hope* the user had set that
            // globally — so `<Tab>` cycling worked on the author's machine and
            // did nothing on anyone else's, with no error to explain it. A
            // native major would simply have declared it; now this one can.
            //
            // A LAYER, not a write: it changes what `foldmethod` resolves to in
            // org buffers and leaves the user's global setting alone, so a
            // `foldmethod=indent` user still gets indent folds everywhere else.
            // A `:setlocal` in an org buffer still wins over it, which is the
            // right way round — the user gets the last word in their own buffer.
            options: vec![
                ModeOptionOverride {
                    name: "foldmethod".to_string(),
                    value: "syntax".to_string(),
                    priority: OverridePriority::Normal,
                },
                // …and the fold tree starts CLOSED. `foldmethod=syntax` builds
                // the tree; without this it builds it and then opens all of it,
                // because `foldlevel` defaults to 99 (effective infinity) so
                // that search results, project diffs and agent transcripts —
                // whose folds come from always-registered overlay sources — do
                // not open collapsed to nothing.
                //
                // Org is the case that default is wrong for. An outline that
                // opens fully expanded is a wall of text; emacs org ships
                // `#+STARTUP: overview` as its default for exactly this reason,
                // and `foldlevel=0` is that in vim's vocabulary — level 1 is
                // the outermost fold, so 0 closes every one of them and leaves
                // the top-level headlines standing. `<Tab>` / `<S-Tab>` cycle
                // out from there, which is the gesture the collapsed state
                // exists to make meaningful.
                //
                // A layer like its neighbour: the user's global `foldlevel` is
                // untouched everywhere else, and a `:setlocal foldlevel=99` in
                // an org buffer still wins.
                ModeOptionOverride {
                    name: "foldlevel".to_string(),
                    value: "0".to_string(),
                    priority: OverridePriority::Normal,
                },
            ],
        });

        // OM.7 — `org-todo-mode`, a MINOR riding the major above.
        //
        // A second mode rather than four more chords on `org-mode`, because
        // the two answer different questions. `org-mode` is what an org file
        // IS — structure, folding, motions — and is not optional. Keyword
        // cycling is a workflow: plenty of org files are outlines with no TODO
        // in them, and a user who wants the outliner without the task tracker
        // can `:org-todo-mode` off and keep everything else. Splitting it also
        // means `org.todo-keywords` has an obvious owner.
        //
        // `Majors(["org-mode"])` is the activation policy the WIT provides for
        // exactly this: the host activates the minor on buffers whose major is
        // named, and nowhere else. No `target_language` — a minor must not be
        // indexed as a language's major (the seam warns and ignores it).
        register_mode(&ModeDeclaration {
            id: "org-todo-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Majors(vec!["org-mode".to_string()]),
            capabilities: ModeCapabilities::empty(),
            keymap: vec![
                bind("<leader>ot", "org-todo-cycle"),
                bind("<leader>oT", "org-todo-cycle-back"),
                // TK.6: fast select, ALONGSIDE cycling rather than instead
                // of it — emacs keeps both under
                // `org-use-fast-todo-selection`, and cycling is the faster
                // move when the next state is the one you want.
                // OA.25 took `<leader>os` for scheduling, which is emacs'
                // `C-c C-s` and the strongest muscle memory org has. Fast
                // select moves up a shift rather than away: it is our own
                // invention (emacs reaches it through `C-c C-t`), so it is
                // the one with no convention to break.
                bind("<leader>oS", "org-todo-select"),
                bind("<leader>o,", "org-priority-cycle"),
                bind("<leader>o:", "org-set-tags"),
                // OA.25 — planning, in both spellings for the reason the roam
                // keys carry both: `<leader>o…` is the vim-native one, and
                // `<C-c><C-s>` / `<C-c><C-d>` is what a hand arriving from
                // emacs already knows. Two spellings of one `ActionId`, so
                // there is no second handler to keep in step.
                //
                // `<C-c>` stays safe because it is only ever a PREFIX here —
                // see `org-global-mode`'s note. No collision with capture's
                // `<C-c><C-c>` / `<C-c><C-k>`: different second key.
                bind("<leader>os", "org-schedule"),
                bind("<leader>od", "org-deadline"),
                bind("<C-c><C-s>", "org-schedule"),
                bind("<C-c><C-d>", "org-deadline"),
                // OM.13 — the rest of emacs' headline set. `C-c C-t` is the
                // one people reach for first and the one that was missing.
                //
                // It opens the MENU, not the cycle, and that is emacs': with
                // `org-use-fast-todo-selection` on — which is what defining
                // `(t)` keys in `org-todo-keywords` turns on — `C-c C-t`
                // offers the states and you pick one. Cycling to a state four
                // presses away is the thing fast-select exists to replace.
                //
                // `<leader>ot` stays the cycle. The two are different verbs and
                // both are wanted: cycling is faster when the next state IS the
                // one you want, which is most of the time.
                bind("<C-c><C-t>", "org-todo-select"),
                bind("<C-c><C-q>", "org-set-tags"),
                // OE.2 — emacs' own `C-c C-x p`, which sits beside the clock
                // family already under `<C-c><C-x>`. `<leader>op` is the
                // vim-native spelling of the same `ActionId`; two spellings,
                // one handler.
                bind("<C-c><C-x>p", "org-set-property"),
                bind("<leader>op", "org-set-property"),
                // On a property line these step its allowed values, as in
                // org; anywhere else they decline, so `S-<right>` keeps its
                // vim meaning.
                bind("<S-Right>", "org-shift-right"),
                bind("<S-Left>", "org-shift-left"),
                bind("<C-c>,", "org-priority-cycle"),
            ],
            target_language: None,
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            // MO.1: this mode sets no options for its buffers.
            options: vec![],
        });

        // OC.1 — `org-global-mode`, the mode that is not about org FILES.
        //
        // `Universal`, and that is the whole point rather than a convenience.
        // Capture and the agenda are the two org verbs whose value is that
        // they work from wherever you happen to be: a capture chord that
        // only fires inside an org buffer is backwards, because the thought
        // you are trying not to lose arrives while you are reading code.
        // Every other org mode above is `Majors(["org-mode"])` or `Manual`
        // precisely because those verbs act ON an org file.
        //
        // **The prefix is `<leader>o`, not `<C-x>o`.** The design fragment
        // proposed `<C-x>o` and it cannot work: org's MAJOR keymap already
        // binds a TERMINAL `<C-x>` (timestamp decrement, OM.9), so inside an
        // org buffer `<C-x>` fires that and never waits for the second key.
        // A prefix in one layer and a terminal binding in another is the
        // ambiguity vim resolves with `timeoutlen`, which this editor does
        // not have.
        //
        // `<leader>o` costs nothing and breaks no muscle memory: it is where
        // capture already lived, and the ONLY change is that these two now
        // work outside an org file. It also drops the emacs `other-window`
        // shadowing the fragment had accepted as a price. Layered prefixes
        // compose — the major's `<leader>oh` and this minor's `<leader>oc`
        // both resolve, which the tests pin.
        //
        // AG.1: `oa` reaches THIS plugin's `:org-agenda`. The agenda VIEW is
        // still the multibuffer provider's and this plugin still only supplies
        // rows through the `scanned-excerpt-source` seam — what changed is who owns the
        // trigger. A host-registered `:agenda` meant a feature every user calls
        // `org-agenda` shipped under a generic name that the plugin had no way
        // to correct from its own side.
        register_mode(&ModeDeclaration {
            id: "org-global-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Universal,
            capabilities: ModeCapabilities::empty(),
            keymap: vec![
                // OA.13: `oa` opens the DISPATCHER, not the agenda directly.
                //
                // A deliberate behaviour change, and the emacs-faithful one:
                // `C-c a` has always meant "choose an agenda", with `C-c a a`
                // being the built-in one. That second `a` is why the menu puts
                // the built-in agenda on `a` — the muscle memory people arrive
                // with already spells it.
                //
                // `:org-agenda` still opens the default agenda directly, so
                // nothing lost a way to get there; what moved is only what the
                // CHORD does. Landed as its own slice so it can be reverted
                // alone if it turns out to annoy.
                bind("<leader>oa", "org-agenda-menu"),
                // OM.11 bound this at `<leader>oc` on the org MAJOR, where it
                // could only fire inside an org file. `org-capture-submit` is
                // the second hop and is NOT bound — the host dispatches it on
                // submit.
                bind("<leader>oc", "org-capture-menu"),
                // CD.5: the drafts picker. Capital C — "the captures" — because
                // the design's `<leader>od` is org-mode's deadline, and a
                // universal minor's binding loses to the major inside an org
                // file, which is exactly where drafts get resumed from.
                bind("<leader>oC", "org-capture-drafts"),
                // OR.6 — finding a note belongs on the UNIVERSAL mode with
                // capture and the agenda, for their reason: the note you want
                // is rarely the file you are in. A `Majors(["org-mode"])`
                // binding would mean you can only reach your notes from a note.
                //
                // `<leader>on…` mirrors emacs org-roam's `C-c n …` prefix, so
                // the f keeps its meaning; users carry that muscle memory in.
                // NOT `<C-x>n…` — org's MAJOR binds a terminal `<C-x>`
                // (timestamp decrement, OM.9), and a prefix in one layer against
                // a terminal binding in another is the ambiguity vim settles
                // with `timeoutlen`, which this editor does not have.
                bind("<leader>onf", "org-roam-find-node"),
                // OR.10 — the journal, under `<leader>ond…` because emacs
                // org-roam puts it under `C-c n d` and the letters are the
                // same: `d` today, `y` yesterday, `t` tomorrow, `D` a date you
                // are asked for. Universal for find-node's reason, and more
                // so: the whole point of "open today's journal" is that you
                // are somewhere else when you want it.
                bind("<leader>ondd", "org-roam-dailies-today"),
                bind("<leader>ondy", "org-roam-dailies-yesterday"),
                bind("<leader>ondt", "org-roam-dailies-tomorrow"),
                bind("<leader>ondD", "org-roam-dailies-goto-date"),
                // Capture and backlinks, under emacs org-roam's letters. Both
                // universal: the template menu is reached from anywhere, and
                // each command says so itself when there is no node at point.
                bind("<leader>onc", "org-roam-capture"),
                bind("<leader>onb", "org-roam-backlinks"),
                // The SAME commands under `<C-c>n…`, emacs org-roam's own
                // prefix, letter for letter.
                //
                // Both, not one. `<leader>on…` is the vim-native spelling and
                // stays; `<C-c>n…` is what a hand coming from emacs already
                // knows, and it is three keystrokes rather than five. Two
                // spellings of one command is cheap — they resolve to the same
                // `ActionId`, so there is no second handler to keep in step.
                //
                // **`<C-c>` is safe here because it is a PREFIX, never a
                // terminal binding.** `<C-c>` alone stays vim's interrupt; only
                // `<C-c>n` continues into org. That is the same reason magit
                // binds `<C-c>g` / `<C-c>f` on its own global mode, which is
                // the precedent this follows — and it is why the `<C-x>o`
                // proposal could NOT work, since org's major binds a terminal
                // `<C-x>` (timestamp decrement, OM.9) and a prefix in one layer
                // against a terminal binding in another is the ambiguity vim
                // settles with `timeoutlen`, which this editor does not have.
                //
                // No collision with magit's buffer-local `<C-c><C-c>` /
                // `<C-c><C-k>`: those continue on a different second key.
                bind("<C-c>nf", "org-roam-find-node"),
                // OR.7c: emacs' own binding for `org-roam-node-insert`, and
                // **Insert-mode ONLY** — deliberately not a Normal peer.
                //
                // Inserting a link is a mid-sentence act. You are writing
                // prose, you reach a thing that has a note, and you want the
                // link at the caret. In Normal the caret sits ON a character
                // rather than between two, so "insert at the cursor" has no
                // answer a user would predict — the link lands before or after
                // the glyph under the block cursor depending on which rule you
                // pick, and neither is what they meant.
                //
                // It is also the whole reason OR.7 chose a completion source
                // over this picker in the first place: a Normal-mode chord
                // makes you leave Insert, pick, and come back. Binding it in
                // Normal would reintroduce exactly the friction the picker
                // exists to remove, and `<leader>oni` was dropped for the same
                // reason rather than kept "for symmetry" with `<leader>onf`.
                //
                // `:org-roam-insert-node` stays reachable from `:` regardless
                // — an ex-command is not a modal surface and costs nothing.
                //
                // Safe as an Insert binding for the reason OC.10's capture
                // chords are: `<C-c>` is a PREFIX and not a terminal in Insert
                // (`keymap_insert` binds a/e/b/f/w/u/k/t/d/n/p/y/r/o/s and no
                // `c`), so nothing that already worked is shadowed.
                ibind("<C-c>ni", "org-roam-insert-node"),
                // CD.6: the region form, org-roam's own. In Visual the caret
                // question above does not arise — the selection says exactly
                // what the link replaces. `<C-c>` is unbound in Visual (only
                // `<Esc>`, `v` and `V` leave it), so nothing is shadowed.
                vbind("<C-c>ni", "org-roam-insert-node-region"),
                bind("<C-c>ndd", "org-roam-dailies-today"),
                bind("<C-c>ndy", "org-roam-dailies-yesterday"),
                bind("<C-c>ndt", "org-roam-dailies-tomorrow"),
                bind("<C-c>ndD", "org-roam-dailies-goto-date"),
                bind("<C-c>nc", "org-roam-capture"),
                bind("<C-c>nb", "org-roam-backlinks"),
                // And emacs org's own two global entry points, for the same
                // reason and under the same safety argument: `C-c a` and
                // `C-c c` are the first two lines of every org setup guide
                // ever written, so they are the bindings a hand arriving
                // from emacs reaches for before it has read anything of
                // ours. `<leader>oa` / `<leader>oc` above stay — two
                // spellings of one `ActionId`, no second handler.
                //
                // `a` and `c` are free beneath `<C-c>`: magit's are
                // `<C-c><C-c>` / `<C-c><C-k>`, which continue on a CONTROL
                // key, and `<C-c>g` / `<C-c>f` differ in the second letter.
                // OA.13: both spellings move together, because they are two
                // spellings of one thing. `C-c a` opening a chooser is what
                // emacs does, so this is the binding arriving hands already
                // expect — the divergence was the OLD behaviour.
                bind("<C-c>a", "org-agenda-menu"),
                bind("<C-c>c", "org-capture-menu"),
            ],
            target_language: None,
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            // MO.1: this mode sets no options for its buffers.
            options: vec![],
        });

        // `org-capture-mode`, the capture buffer's minor.
        //
        // A MINOR on an `org-mode` major, not a major of its own. A capture
        // buffer IS an org buffer — the user wants org's grammar, motions,
        // folding and TODO cycling while writing the entry — so only the
        // filing is capture-specific.
        //
        // The buffer is a FORM: `C-c C-c` files it and `C-c C-k` throws it
        // away, in Normal and in Insert, through lattice's `form-mode`, which
        // the declaration pulls in. Org binds neither chord and closes
        // nothing itself: finalize reports how the filing went, and
        // `form-mode` closes the buffer by id once the batch has landed. A
        // capture is a draft FILE, so `:w` keeps saving it to come back to;
        // only `C-c C-c` files it.
        //
        // The chords cannot go on `org-mode`: `C-c C-c` there would file and
        // close every org file the user touched. They ride this minor, which
        // is activated on exactly one buffer.
        //
        // MANUAL activation: the buffer names the minor when it opens
        // (`open-buffer-at.activate-minor`), which is the only place that
        // knows a capture is what this buffer is for. No `ActivationPolicy`
        // can express "the buffer the capture flow just created" — the same
        // reason `org-agenda-mode` is Manual.
        //
        // Reused verbatim by org-roam capture: same buffer, same form, same
        // bodies; only the order of what is asked before the buffer opens
        // differs.
        let _ = register_mode(&ModeDeclaration {
            id: "org-capture-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Manual,
            capabilities: ModeCapabilities::empty(),
            keymap: vec![],
            target_language: None,
            implies: vec![],
            form: Some(FormSpec {
                kind: FormKind::Compose,
                submit: "org-capture-finalize".to_string(),
                // More than a close: it forgets the capture and deletes its
                // draft file.
                discard: Some("org-capture-abort".to_string()),
            }),
            refresh_action: None,
            fold_toggle_action: None,
            // The capture buffer opens EXPANDED, overriding the `foldlevel=0`
            // its `org-mode` major declares.
            //
            // That default is right for a FILE — emacs ships
            // `#+STARTUP: overview` and a large outline opening as a wall of
            // text is unreadable — and wrong for a capture, which is a handful
            // of lines the user is about to type into. Opening it collapsed
            // hides the template you are filling in, which is the one thing on
            // screen you need to see.
            //
            // A minor layers above its major, so this wins where it activates
            // and nowhere else: org files keep opening collapsed. org-roam
            // capture rides the same mode and gets the same answer.
            options: vec![ModeOptionOverride {
                name: "foldlevel".to_string(),
                value: "99".to_string(),
                priority: OverridePriority::Normal,
            }],
        });

        // OM.A3 — `org-agenda-mode`, the fourth mode.
        //
        // MANUAL activation, and that is the whole reason it is a separate
        // mode rather than a wider policy on `org-todo-mode`. The agenda view
        // is a multibuffer: its major is `multibuffer-mode`, so
        // `Majors(["org-mode"])` never fires there — and
        // `Majors(["multibuffer-mode"])` would fire in project-search results
        // and magit diffs too, where `<leader>ot` means nothing.
        //
        // No activation policy can say "the buffer the agenda provider just
        // built", so the HOST activates it, on the strength of this plugin's
        // `view-mode` export naming it. The keymap and every handler body
        // stay here.
        //
        // The chords are the SAME actions `org-todo-mode` binds, deliberately
        // — cycling a TODO state means one thing, and the agenda is a place
        // you do it FROM. What differs is only which buffer the edit lands
        // in, and that is the multibuffer substrate's job: an edit in the
        // view is translated to source coordinates and written to the file
        // the row came from.
        //
        // `<leader>o:` (tags) is NOT here. It is a two-hop prompt flow whose
        // submit action re-reads the buffer, and the composed→source
        // translation of that second hop is untested; binding it would ship a
        // chord that might write to the wrong file.
        register_mode(&ModeDeclaration {
            id: "org-agenda-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Manual,
            capabilities: ModeCapabilities::empty(),
            keymap: vec![
                bind("<leader>ot", "org-todo-cycle"),
                bind("<leader>oT", "org-todo-cycle-back"),
                bind("<leader>o,", "org-priority-cycle"),
                // OA.25 — scheduling from the agenda, the same four bindings
                // and the same four actions `org-todo-mode` declares.
                //
                // **Repeated here because the seam cannot express it once.**
                // `ActivationPolicy` is `Majors(["org-mode"])` OR `Manual`,
                // never both, and the agenda's major is `multibuffer-mode` —
                // shared with project search and magit diffs, where a
                // scheduling key means nothing. So one mode cannot cover both
                // surfaces, and the repetition is of the BIND lines only: the
                // handler bodies live once, behind these `ActionId`s. That is
                // the same trade `<leader>ot` already makes two lines up.
                //
                // Not bare `s` / `d`, unlike OA.20's `f` / `b`. Emacs' agenda
                // spells scheduling `C-c C-s` there too, so the prefixed form
                // IS the convention — and a bare `d` next to a read-only view
                // reads like a delete.
                bind("<leader>os", "org-schedule"),
                bind("<leader>od", "org-deadline"),
                bind("<C-c><C-s>", "org-schedule"),
                bind("<C-c><C-d>", "org-deadline"),
                // OM.13 — and the same headline set here, because the agenda
                // is a place you edit a headline FROM. Repeated bind lines,
                // one set of handlers: `org-todo-mode` cannot activate on a
                // `multibuffer-mode` major, which is the constraint recorded
                // at OA.25.
                bind("<C-c><C-t>", "org-todo-select"),
                bind("<leader>oS", "org-todo-select"),
                bind("<C-c>,", "org-priority-cycle"),
                // OE.2 — emacs binds `C-c C-x p` in the agenda too
                // (`org-agenda-set-property`), and it works here for OA.25's
                // reason: `PlanTarget` resolves a row to the headline in its
                // SOURCE file, so the drawer is written where the entry lives.
                // Repeated bind line, one handler — the constraint OA.25
                // recorded.
                bind("<C-c><C-x>p", "org-set-property"),
                bind("<leader>op", "org-set-property"),
                // OA.20: emacs' span-walking keys. Bare letters, which is safe
                // here and nowhere else — the agenda is read-only, so `f` and
                // `b` are not shadowing an edit, and this mode activates on
                // agenda views alone.
                bind("f", "org-agenda-later"),
                bind("b", "org-agenda-earlier"),
                bind(".", "org-agenda-today"),
                // OA.18: `gD` is emacs' view-mode dispatch (`v` there,
                // `gD` in evil-org-agenda), and it is a MENU rather than a
                // prefix now.
                //
                // OA.20 bound `gDd` / `gDw` / `gDm` / `gDy` directly, and
                // those four lines are gone rather than kept beside this one:
                // `KeymapTrie::lookup` answers `Bound` as soon as the walk
                // reaches a node with a binding and never consults its
                // children, so `gD` and `gDd` cannot both fire. Keeping both
                // would have left the four span chords dead — and dead
                // *quietly*, since the trailing letter falls through to the
                // grammar in a read-only view.
                //
                // The keystrokes are unchanged: `gD` then `d` is still the day
                // view. What the menu adds is the two rows a chord had nowhere
                // to advertise, `l` and `r`.
                bind("gD", "org-agenda-view-menu"),
                // OA.15: emacs' `l`. Bare, for `f` / `b`'s reason — the agenda
                // is read-only, so a letter here shadows nothing that could be
                // typed, and this mode activates on agenda views alone.
                // OA.30: the bulk marks, on evil-org-agenda's letters.
                //
                // `m` and `*` are vim keys — set-mark and search-word-under-
                // cursor — and giving them up is the trade evil-org already
                // made here. It is a narrow one: the agenda is read-only, so a
                // vim mark in it names a position in a view that the next `gr`
                // renumbers, and `*` searches for the word under the cursor in
                // a buffer whose text is assembled rather than written. Both
                // are still one `gD`-free keystroke away in any real file.
                //
                // `~` is toggle-all and `M` unmark-all; neither means anything
                // else in a read-only buffer.
                bind("m", "org-agenda-bulk-toggle"),
                bind("M", "org-agenda-bulk-unmark-all"),
                bind("~", "org-agenda-bulk-toggle-all"),
                bind("*", "org-agenda-bulk-mark-all"),
                bind("x", "org-agenda-bulk-action"),
                bind("l", "org-agenda-log-mode"),
                // OA.29: filtering lives under `s`, evil-org-agenda's prefix.
                //
                // **`/` is NOT bound here**, and that is the slice. It used to
                // be the tag filter — emacs' own spelling in the agenda — which
                // cost vim's search key inside every agenda buffer. evil-org
                // moved filtering to `s` for exactly that reason, so `st` is
                // the tag filter and `/` is the builtin forward search again.
                //
                // `s` is a PREFIX, so nothing may bind it alone in this layer:
                // `KeymapTrie::lookup` answers `Bound` at the first node with a
                // binding and never consults its children, so a bare `s` would
                // leave all six of these dead — and dead quietly, since the
                // trailing letter falls through to the grammar in a read-only
                // view. That is the rule `gD` was already reshaped by (OA.18).
                bind("st", "org-agenda-filter-by-tag"),
                bind("sT", "org-agenda-filter-by-title"),
                bind("sb", "org-agenda-filter-by-body"),
                bind("sc", "org-agenda-filter-by-category"),
                bind("sf", "org-agenda-filter-by-file-name"),
                bind("sr", "org-agenda-filter-by-regexp"),
                // Both spellings of remove-all: `S` is evil-org's, `|` is org's
                // own. Two keys for one action rather than a choice between
                // them — whichever the fingers reach for is right, and neither
                // costs a key anything else wants.
                bind("S", "org-agenda-filter-clear"),
                bind("\\", "org-agenda-filter-add-tag"),
                bind("|", "org-agenda-filter-clear"),
                // OA.26: `<` restricts to the row's file, as emacs' `<` locks
                // the agenda to a file. `<CR>` goes to the headline — emacs
                // spells that `RET` (`org-agenda-switch-to`); its `TAB` peer
                // is not free here, the shared `foldable-view-mode` owns it.
                // `<lt>`, vim's spelling for a literal `<` — a bare one is an
                // unterminated special-key form and the binding never parses.
                bind("<lt>", "org-agenda-filter-by-file"),
                bind("<CR>", "org-agenda-goto"),
                // OA.4b: `<Tab>` / `<S-Tab>` are NOT bound here. They come
                // from the host's shared `foldable-view-mode`, which the
                // agenda's native view mode pulls in by declaring
                // `fold_toggle_action()` — the same chord magit, project
                // search, the references view, `*problems*` and
                // `*compilation*` get. This mode briefly carried its own
                // copy; that was the third one in the tree, and four
                // foldable views had none.
            ],
            target_language: None,
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            // AF.2 REVERSED: the agenda opens EXPANDED.
            //
            // It opened collapsed, on the reasoning that a view whose entire
            // structure is blocks should show its blocks. That reasoning was
            // about the view; the agenda's job is task tracking, planning and
            // scheduling, and for those the rows ARE the content — a plan you
            // have to expand four folds to read is a plan you do not read.
            // Emacs's own agenda opens with every entry visible for the same
            // reason, and `<Tab>` / `<S-Tab>` still collapse from there when a
            // block is in the way.
            //
            // Still declared HERE rather than on the multibuffer major, and
            // the scoping is still the point: `multibuffer-mode` is also
            // project search, project diff and the references view.
            // `org-agenda-mode` activates on agenda views and nothing else, so
            // it is the narrowest mode that owns the question — and the
            // override stays rather than being deleted because the global
            // default it would fall back to is not the agenda's to depend on.
            //
            // A layer, so `:setlocal foldlevel=0` in the agenda still wins.
            options: vec![ModeOptionOverride {
                name: "foldlevel".to_string(),
                value: "99".to_string(),
                priority: OverridePriority::Normal,
            }],
        });

        // OA.15b — `org-agenda-log-mode`, layered on the agenda view.
        //
        // Emacs' `l`: what you DID, beside what you plan to do — closed,
        // clocked and state-changed headlines, filed under the day each
        // happened.
        //
        // **An empty keymap, and that is not an oversight.** `l` binds on
        // `org-agenda-mode` above, not here — the one place "modes own their
        // full surface" cannot be read literally, since a keymap layer is
        // gated to buffers where its mode is ACTIVE, so an `l` declared here
        // could only ever turn the mode off. The switch belongs to the surface
        // that offers it; everything the mode does stays with the mode. Same
        // split as `cr` on `scan-view-mode` (OA.16), one layer over.
        //
        // What the mode owns instead is its BODY, in the `minor-activated` /
        // `minor-deactivated` handler (`ON_AGENDA_LOG_MODE`) — which is the
        // whole reason this is a mode rather than a bare view argument. It
        // gives `:describe-mode` something to answer, the `gD` transient
        // (OA.18) something to name, `:org-agenda-log-mode` a live toggle, and
        // a later log-specific chord a home.
        //
        // Manual, for `org-agenda-mode`'s reason: no policy can say "the view
        // the agenda provider just built", and one keyed on `multibuffer-mode`
        // would put log rows in project search and magit diffs.
        //
        // No option overrides: log mode changes which ROWS the scan produces,
        // not how the buffer behaves.
        register_mode(&ModeDeclaration {
            id: "org-agenda-log-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Manual,
            capabilities: ModeCapabilities::empty(),
            keymap: Vec::new(),
            target_language: None,
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            options: Vec::new(),
        });

        // OM.12 / TB.2 — `org-table-mode`, the third mode.
        //
        // It used to own the whole pipe-table surface, and its `<Tab>` sat
        // above `org-mode`'s to make the chain two hops: table → headline
        // cycle → whatever `<Tab>` natively means. TB.2 moved that surface to
        // the host's `table-mode`, which sits in the same place in the layer
        // order and declines the same way — the chain is unchanged, one of
        // its links just lives somewhere else now.
        register_mode(&ModeDeclaration {
            id: "org-table-mode".to_string(),
            kind: ModeKind::Minor,
            activation_policy: ActivationPolicy::Majors(vec!["org-mode".to_string()]),
            capabilities: ModeCapabilities::empty(),
            // TB.2: EMPTY, and deliberately still declared.
            //
            // Every chord this carried was generic — `<Tab>` walks cells in a
            // markdown table exactly as it does in an org one — so all eleven
            // moved to the host's `table-mode`, which activates on both
            // majors. Org users keep the same keys; markdown users get them
            // without installing this plugin, which is the whole point.
            //
            // What is left is the mode's REASON: this is where table
            // behaviour that is genuinely org's goes, and `#+TBLFM:` formulas
            // are the large one waiting. Deleting the mode and re-adding it
            // then would rename an entry in the plugin's mode list to buy
            // nothing; keeping it is what makes the split legible to whoever
            // picks that up. An empty keymap pushes no layer, so it costs a
            // registry entry and a `:describe-mode` page saying so.
            keymap: vec![],
            target_language: None,
            implies: vec![],
            form: None,
            refresh_action: None,
            fold_toggle_action: None,
            // MO.1: this mode sets no options for its buffers.
            options: vec![],
        });
    }

    /// The promote/demote actions (OM.3).
    ///
    /// Registered as ACTIONS rather than operators: promote takes no motion and
    /// composes with nothing, which is what an action is for. The structural
    /// text objects that DO compose with operators (`ih`/`ah`/`is`/`as`) are a
    /// separate contribution, OM.4.
    fn register_grammar() {
        // OB.4: babel's action and commands, declared by its own module.
        babel::register_grammar();
        export::register_grammar();
        let spec = || ActionSpec {
            args_schema: Vec::new(),
        };
        // Motions, not actions: a motion composes with an operator, so `d]]`
        // deletes to the next headline and `3]]` takes a count — which is the
        // whole reason for the distinction (paramount goal #3). `jump: true`
        // records a position-history entry, matching `}` / `G` / `]]` in a
        // source file: a headline jump is somewhere you want `<C-o>` to bring
        // you back from.
        let motion = || MotionSpec {
            jump: true,
            // Exclusive: `d]]` deletes up to but not including the next
            // headline, which is what "delete this section" means.
            exclusive: true,
            args_schema: Vec::new(),
        };
        register_motion(
            "org-next-headline",
            "Move to the next headline, at any level",
            &motion(),
            NEXT_HEADLINE,
        );
        register_motion(
            "org-prev-headline",
            "Move to the previous headline, at any level",
            &motion(),
            PREV_HEADLINE,
        );
        register_motion(
            "org-parent-headline",
            "Move to the parent of the headline at the cursor",
            &motion(),
            PARENT_HEADLINE,
        );
        let tobj = || TextObjectSpec {
            args_schema: Vec::new(),
        };
        register_text_object(
            "org-inner-headline",
            "The headline's title, without its stars",
            &tobj(),
            INNER_HEADLINE,
        );
        register_text_object(
            "org-around-headline",
            "The whole headline line, stars included",
            &tobj(),
            AROUND_HEADLINE,
        );
        register_text_object(
            "org-inner-subtree",
            "A subtree's body — everything under the headline, not the headline",
            &tobj(),
            INNER_SUBTREE,
        );
        register_text_object(
            "org-around-subtree",
            "A whole subtree: the headline and everything under it",
            &tobj(),
            AROUND_SUBTREE,
        );
        // AG.1: `:org-agenda`. Every command this plugin ships is `org-`
        // prefixed; this is the one that was not, because it was the host's.
        //
        // The name is chosen here rather than derived by the host from the
        // plugin id, so the convention is the plugin's to keep. That is the
        // looser of the two arrangements and it is the deliberate one: a
        // source's users have a name for this in whatever ecosystem the source
        // came from, and only the source knows it.
        lattice::plugin_host::grammar::register_ex_command(
            "org-agenda",
            "Open the agenda: every dated row a scanned-excerpt-source finds under the \
             configured files, grouped and ordered by the source, as editable \
             excerpts. Pass a path to scan somewhere else instead.",
            &ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: vec![ArgSpec {
                    name: "root".to_string(),
                    kind: ArgKind::String,
                    doc: "directory or file to scan; defaults to the configured \
                          agenda files"
                        .to_string(),
                    prompt: "Agenda root: ".to_string(),
                    // Optional: a bare `:org-agenda` is the common call and
                    // must not prompt for a path the configuration already has.
                    default: ArgDefault::None,
                    completion: None,
                    picker: None,
                }],
                surface_form: SurfaceForm::Keyword,
            },
            AGENDA_PARSE,
            AGENDA_APPLY,
        );
        register_action(
            "org-cycle",
            "Cycle the headline at the cursor: folded, children, subtree",
            &spec(),
            CYCLE,
        );
        register_action(
            "org-global-cycle",
            "Cycle the whole buffer: overview, contents, show-all",
            &spec(),
            CYCLE_GLOBAL,
        );
        register_action(
            "org-promote-headline",
            "Promote the headline at the cursor one level",
            &spec(),
            PROMOTE_HEADLINE,
        );
        register_action(
            "org-demote-headline",
            "Demote the headline at the cursor one level",
            &spec(),
            DEMOTE_HEADLINE,
        );
        register_action(
            "org-promote-subtree",
            "Promote the headline at the cursor and its whole subtree",
            &spec(),
            PROMOTE_SUBTREE,
        );
        register_action(
            "org-demote-subtree",
            "Demote the headline at the cursor and its whole subtree",
            &spec(),
            DEMOTE_SUBTREE,
        );
        // OM.6 — structural editing.
        register_action(
            "org-move-subtree-up",
            "Swap the subtree at the cursor with the sibling above it",
            &spec(),
            MOVE_SUBTREE_UP,
        );
        register_action(
            "org-move-subtree-down",
            "Swap the subtree at the cursor with the sibling below it",
            &spec(),
            MOVE_SUBTREE_DOWN,
        );
        register_action(
            "org-meta-return",
            "Insert a plain list item, or a headline at the same level, below the one at the cursor",
            &spec(),
            META_RETURN,
        );
        register_action(
            "org-insert-todo-heading",
            "Insert a checkbox item, or a TODO heading, below the one at the cursor",
            &spec(),
            INSERT_TODO_HEADING,
        );
        register_action(
            "org-meta-left",
            "Promote the headline, or outdent the list item, at the cursor",
            &spec(),
            META_LEFT,
        );
        register_action(
            "org-meta-right",
            "Demote the headline, or indent the list item, at the cursor",
            &spec(),
            META_RIGHT,
        );
        register_action(
            "org-shift-meta-left",
            "Promote the subtree, or outdent the item and its children",
            &spec(),
            SHIFT_META_LEFT,
        );
        register_action(
            "org-shift-meta-right",
            "Demote the subtree, or indent the item and its children",
            &spec(),
            SHIFT_META_RIGHT,
        );
        register_action(
            "org-cycle-list-bullet",
            "Cycle every bullet in the list at the cursor to the next shape",
            &spec(),
            CYCLE_LIST_BULLET,
        );
        register_action(
            "org-toggle-item",
            "Turn the line at the cursor into a list item, or back into prose",
            &spec(),
            TOGGLE_ITEM,
        );
        register_action(
            "org-indent-item-insert",
            "Indent the list item being typed, or decline to vim's own indent",
            &spec(),
            INSERT_INDENT,
        );
        register_action(
            "org-outdent-item-insert",
            "Outdent the list item being typed, or decline to vim's own indent",
            &spec(),
            INSERT_OUTDENT,
        );
        register_action(
            "org-meta-up",
            "Move the subtree, or the list item, at the cursor up past its sibling",
            &spec(),
            META_UP,
        );
        register_action(
            "org-meta-down",
            "Move the subtree, or the list item, at the cursor down past its sibling",
            &spec(),
            META_DOWN,
        );
        register_action(
            "org-insert-subheading",
            "Insert a heading one level deeper, after this subtree's children",
            &spec(),
            INSERT_SUBHEADING,
        );
        // TB.2: the eleven `org-table-*` actions are gone. Pipe-table
        // editing is the host's `table-mode` now — `action:table-align`,
        // `action:table-next-cell` and the rest — because the surface is
        // markdown's as much as org's and only the host can serve both.
        // Registering ours too would be the duplication the move removed,
        // wearing the `:` line as a disguise.
        register_action(
            "org-open-link",
            "Open the link under the cursor: file, URL, or another headline",
            &spec(),
            OPEN_LINK,
        );
        register_action(
            "org-follow-link",
            "Follow the link under the cursor, else the ordinary <CR> motion",
            &spec(),
            FOLLOW_LINK,
        );
        register_action(
            "org-todo-select",
            "Choose a TODO state from a menu, keyed the way the option says",
            &spec(),
            TODO_SELECT,
        );
        register_action(
            "org-todo-set",
            "Set the headline's TODO state to the one named in args",
            &spec(),
            TODO_SET,
        );
        register_action(
            "org-agenda-menu",
            "Choose an agenda from a menu, keyed the way org.agenda-custom-commands says",
            &spec(),
            AGENDA_MENU,
        );
        // OE.2 — three actions for one command: the chord fires the first, the
        // host dispatches the other two as each prompt is submitted. All three
        // are registered because the host resolves a submit action BY NAME.
        register_action(
            "org-set-property",
            "Set a property on the entry at the cursor",
            &spec(),
            SET_PROPERTY,
        );
        register_action(
            "org-set-property-key",
            "Take the property name typed at the prompt and ask for its value",
            &spec(),
            SET_PROPERTY_KEY,
        );
        register_action(
            "org-set-property-value",
            "Write the property typed at the prompt into the entry's drawer",
            &spec(),
            SET_PROPERTY_VALUE,
        );
        register_action(
            "org-shift-right",
            "On a property line, step the property to its next allowed value",
            &spec(),
            SHIFT_RIGHT,
        );
        register_action(
            "org-shift-left",
            "On a property line, step the property to its previous allowed value",
            &spec(),
            SHIFT_LEFT,
        );
        for (name, doc, id) in [
            (
                "org-property-next-allowed-value",
                "Step a property of the entry at point to its next allowed value: the \
                 one named, or the one on the cursor's line",
                PROPERTY_NEXT_ALLOWED,
            ),
            (
                "org-property-previous-allowed-value",
                "Step a property of the entry at point to its previous allowed value: \
                 the one named, or the one on the cursor's line",
                PROPERTY_PREVIOUS_ALLOWED,
            ),
        ] {
            lattice::plugin_host::grammar::register_ex_command(
                name,
                doc,
                &lattice::plugin_host::types::ExCommandSpec {
                    latency_class: LatencyClass::Reflex,
                    accepts_bang: false,
                    accepts_range: false,
                    args_schema: Vec::new(),
                    surface_form: SurfaceForm::Keyword,
                },
                AGENDA_PARSE,
                id,
            );
        }
        register_action(
            "org-agenda-view-menu",
            "Change how the agenda is shown \u{2014} span, log mode, clock report",
            &spec(),
            AGENDA_VIEW_MENU,
        );
        register_action(
            "org-agenda-command",
            "Open the agenda named in args, from org.agenda-custom-commands",
            &spec(),
            AGENDA_COMMAND,
        );
        for (name, doc, id) in [
            (
                "org-agenda-later",
                "Move the agenda one span forward",
                AGENDA_LATER,
            ),
            (
                "org-agenda-earlier",
                "Move the agenda one span back",
                AGENDA_EARLIER,
            ),
            (
                "org-agenda-today",
                "Return the agenda to today",
                AGENDA_TODAY,
            ),
            (
                "org-agenda-filter-by-tag",
                "Narrow the agenda to a tag (replacing any tag filter)",
                AGENDA_FILTER_TAG,
            ),
            (
                "org-agenda-filter-add-tag",
                "Narrow the agenda by one more tag",
                AGENDA_FILTER_TAG_ADD,
            ),
            (
                "org-agenda-filter-submit",
                "Apply the tag typed at the filter prompt",
                AGENDA_FILTER_TAG_SUBMIT,
            ),
            (
                "org-agenda-filter-clear",
                "Drop every agenda filter",
                AGENDA_FILTER_CLEAR,
            ),
            // OA.29 — the rest of the filter set. Each prompts; the submit
            // handler is shared and reads back WHICH one asked.
            (
                "org-agenda-filter-by-title",
                "Narrow the agenda to headlines whose title contains a string",
                AGENDA_FILTER_TITLE,
            ),
            (
                "org-agenda-filter-by-body",
                "Narrow the agenda to entries whose body contains a string",
                AGENDA_FILTER_BODY,
            ),
            (
                "org-agenda-filter-by-category",
                "Narrow the agenda to one org CATEGORY",
                AGENDA_FILTER_CATEGORY,
            ),
            (
                "org-agenda-filter-by-regexp",
                "Narrow the agenda to rows whose line matches a regexp",
                AGENDA_FILTER_REGEXP,
            ),
            (
                "org-agenda-filter-by-file-name",
                "Narrow the agenda to a named file",
                AGENDA_FILTER_FILE_PROMPT,
            ),
            // OA.26: the two remaining consumers of OA.23's seam.
            (
                "org-agenda-goto",
                "Jump to the headline this agenda row came from",
                AGENDA_GOTO,
            ),
            (
                "org-agenda-filter-by-file",
                "Restrict the agenda to the file the row under the cursor is in",
                AGENDA_FILTER_FILE,
            ),
            // OA.15: emacs' `l`.
            (
                "org-agenda-log-mode",
                "Show what was closed, clocked and changed \u{2014} the span's log, not its plan",
                AGENDA_LOG_MODE,
            ),
            // OA.30 — the bulk marks. Every one of them is registered as an
            // ordinary action, so each is also an ex-command and each shows up
            // in `:describe-key` — the marks are not a private mode.
            (
                "org-agenda-bulk-toggle",
                "Mark the agenda row under the cursor for a bulk action, or unmark it",
                AGENDA_MARK,
            ),
            (
                "org-agenda-bulk-unmark-all",
                "Drop every agenda mark",
                AGENDA_UNMARK_ALL,
            ),
            (
                "org-agenda-bulk-toggle-all",
                "Invert every agenda row's mark",
                AGENDA_TOGGLE_ALL_MARKS,
            ),
            (
                "org-agenda-bulk-mark-all",
                "Mark every row in the agenda",
                AGENDA_MARK_ALL,
            ),
            (
                "org-agenda-bulk-action",
                "Act on every marked agenda row",
                AGENDA_BULK_MENU,
            ),
            (
                "org-agenda-bulk-todo",
                "Write the TODO keyword in args into every marked entry",
                AGENDA_BULK_TODO,
            ),
            (
                "org-agenda-bulk-todo-menu",
                "Choose the TODO state to write into every marked entry",
                AGENDA_BULK_TODO_MENU,
            ),
            ("org-agenda-day-view", "Show one day", AGENDA_SPAN_DAY),
            ("org-agenda-week-view", "Show one week", AGENDA_SPAN_WEEK),
            ("org-agenda-month-view", "Show one month", AGENDA_SPAN_MONTH),
            ("org-agenda-year-view", "Show one year", AGENDA_SPAN_YEAR),
        ] {
            register_action(name, doc, &spec(), id);
        }
        register_action(
            "org-timestamp-up",
            "Step the timestamp component under the cursor forward",
            &spec(),
            TIMESTAMP_UP,
        );
        register_action(
            "org-timestamp-down",
            "Step the timestamp component under the cursor back",
            &spec(),
            TIMESTAMP_DOWN,
        );
        register_action(
            "org-ctrl-c-ctrl-c",
            "Act on the thing at the cursor \u{2014} toggle a checkbox, set a headline's tags",
            &spec(),
            CTRL_C_CTRL_C,
        );
        register_action(
            "org-toggle-checkbox",
            "Toggle the checkbox on this line and update the parent's cookie",
            &spec(),
            TOGGLE_CHECKBOX,
        );
        register_action(
            "org-toggle-checkbox-set",
            "Set every checkbox in the region — or under this headline — to one \
             state (C-c C-x C-b)",
            &spec(),
            TOGGLE_CHECKBOX_SUBTREE,
        );
        register_action(
            "org-toggle-inline-images",
            "Show or hide inline images for org buffers",
            &spec(),
            TOGGLE_INLINE_IMAGES,
        );
        // OC.6 — the clock. Four chords, each doing exactly one buffer edit and
        // then telling org's own async side what happened.
        // OC.7: EX-COMMANDS, not actions — so `:org-clock-in` works as well as
        // `<leader>oxi`. One registration serves both surfaces: a mode keymap
        // binding resolves a command by NAME and does not care about its kind,
        // while `:` resolves only ex-commands (`excommand.rs` answers `Unknown`
        // for an action, and there is no `action:` kind-prefix). Registering as
        // an action would have given the chord and nothing else.
        //
        // That is design §5.2.1's unification made real rather than restated:
        // the `:` line is a parser front-end onto the one dispatcher, so the
        // same entry is reachable both ways with one body behind it.
        //
        // Reachable at all only because of OC.10 — before it an ex-command got
        // no cursor and no buffer id, so three of these four could not have been
        // written in this form.
        let clock_ex = || ExCommandSpec {
            latency_class: LatencyClass::Reflex,
            accepts_bang: false,
            accepts_range: false,
            args_schema: Vec::new(),
            surface_form: SurfaceForm::Keyword,
        };
        lattice::plugin_host::grammar::register_ex_command(
            "org-clock-in",
            "Start a clock on the entry at the cursor.",
            &clock_ex(),
            CLOCK_PARSE,
            CLOCK_IN,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-clock-out",
            "Stop the running clock on the entry at the cursor, writing its end \
             stamp and elapsed time.",
            &clock_ex(),
            CLOCK_PARSE,
            CLOCK_OUT,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-clock-cancel",
            "Discard the running clock on the entry at the cursor, leaving no \
             trace of it.",
            &clock_ex(),
            CLOCK_PARSE,
            CLOCK_CANCEL,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-clock-resume",
            "Start a clock on the last entry that was clocked, wherever it is.",
            &clock_ex(),
            CLOCK_PARSE,
            CLOCK_RESUME,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-clock-goto",
            "Jump to the entry the running clock is on.",
            &clock_ex(),
            CLOCK_PARSE,
            CLOCK_GOTO,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-capture-drafts",
            "Resume a capture draft — saved, or still open — from a picker.",
            &clock_ex(),
            CLOCK_PARSE,
            CAPTURE_DRAFTS,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-find-node",
            "Find an org-roam note by title or alias, and jump to it.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_FIND_NODE,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-insert-node",
            "Insert a link to an org-roam note, chosen from a picker.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_INSERT_NODE,
        );
        // Both of these CARRY a payload, so neither can use `CLOCK_PARSE` —
        // that parser refuses arguments outright, and an `invoke-command`
        // accept whose args it rejects fails at the parse hop with
        // "this command takes no arguments". The picker looks like it accepted
        // and nothing happens.
        //
        // `ROAM_CREATE_PARSE` is the existing string-taking parser
        // `:org-roam-create-node` uses for exactly this reason: it is reached
        // by a picker row carrying a title, not usually typed.
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-insert-link",
            "Insert an already-resolved org-roam link at the cursor. Dispatched by              `:org-roam-insert-node`'s picker, not usually typed.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            ROAM_CREATE_PARSE,
            ROAM_INSERT_LINK,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-create-and-insert",
            "Create an org-roam note and link it from the cursor. Dispatched by              `:org-roam-insert-node`'s create row, not usually typed.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            ROAM_CREATE_PARSE,
            ROAM_CREATE_AND_INSERT,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-capture",
            "Capture through an org-roam template: the menu of them, or the one \
             keyed by the argument. A `kind = \"node\"` template files into the \
             node at point; any other asks for a title and makes a new note.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            // A key or nothing: no key opens the menu.
            AGENDA_PARSE,
            ROAM_CAPTURE,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-backlinks",
            "List the notes that link to the org-roam node at point.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_BACKLINKS,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-id-create",
            "Give the headline at point an `:ID:`, making it an org-roam node.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_ID_CREATE,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-create-node",
            "Create an org-roam note titled by the argument, and open it. \
             Usually reached by picking the create row in `:org-roam-find-node` \
             rather than typed.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            ROAM_CREATE_PARSE,
            ROAM_CREATE_NODE,
        );
        // OR.11b — the second hop of a templated create. Registered as an
        // ex-command because a transient row names a COMMAND, and reached only
        // that way: the menu is what knows both the title and the chosen key.
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-create-from-template",
            "Create an org-roam note from a chosen template. Dispatched by the \
             template menu `:org-roam-create-node` opens, not usually typed.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            ROAM_CREATE_PARSE,
            ROAM_CREATE_FROM_TEMPLATE,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-sync",
            "Re-scan `org.roam-directory` and rebuild the roam index. The \
             escape hatch when the watcher missed something.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_SYNC,
        );
        // AT.9 — the assistant's workflows. They take nothing: the prompt is
        // the workflow's, and the chat is where the user says more.
        for (action, name, doc, _, _) in WORKFLOWS {
            lattice::plugin_host::grammar::register_ex_command(
                name,
                doc,
                &clock_ex(),
                CLOCK_PARSE,
                action,
            );
        }
        // OR.10 — the journal. Three commands that take nothing and one that
        // takes a date optionally.
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-dailies-today",
            "Open today's journal entry, creating it if it does not exist yet.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_DAILIES_TODAY,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-dailies-yesterday",
            "Open yesterday's journal entry, creating it if it does not exist yet.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_DAILIES_YESTERDAY,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-dailies-tomorrow",
            "Open tomorrow's journal entry, creating it if it does not exist yet.",
            &clock_ex(),
            CLOCK_PARSE,
            ROAM_DAILIES_TOMORROW,
        );
        lattice::plugin_host::grammar::register_ex_command(
            "org-roam-dailies-goto-date",
            "Open the journal entry for a date, given as `YYYY-MM-DD`. With no \
             date, asks for one.",
            &lattice::plugin_host::types::ExCommandSpec {
                latency_class: LatencyClass::Reflex,
                accepts_bang: false,
                accepts_range: false,
                args_schema: Vec::new(),
                surface_form: SurfaceForm::Keyword,
            },
            ROAM_DAILIES_DATE_PARSE,
            ROAM_DAILIES_GOTO_DATE,
        );
        register_action(
            "org-roam-capture-title-submit",
            "Create the note titled in `:org-roam-capture`'s prompt, from the \
             template chosen before it",
            &spec(),
            ROAM_CAPTURE_TITLE_SUBMIT,
        );
        register_action(
            "org-roam-dailies-goto-date-submit",
            "Open the journal entry for the date typed into the dailies prompt",
            &spec(),
            ROAM_DAILIES_GOTO_DATE_SUBMIT,
        );
        register_action(
            "org-archive-subtree",
            "Move the subtree at the cursor into `<this file>_archive`",
            &spec(),
            ARCHIVE_SUBTREE,
        );
        register_action(
            "org-capture-menu",
            "Open the capture menu: one key per template in `org.capture-templates`",
            &spec(),
            CAPTURE_MENU,
        );
        register_action(
            "org-capture",
            "Capture a note through one template (its key is the argument)",
            &spec(),
            CAPTURE,
        );
        register_action(
            "org-choose-file",
            "Pick an .org file directly in a folder, then run a command with it \
             (args: folder, command, the command's own args)",
            &spec(),
            CHOOSE_FILE,
        );
        register_action(
            "org-capture-question-submit",
            "Answer one %^{Question} of a sequential capture/roam-create flow \
             (fired by the prompt each question opens)",
            &spec(),
            CAPTURE_QUESTION_SUBMIT,
        );
        register_action(
            "org-capture-finalize",
            "File the capture buffer's contents (C-c C-c)",
            &spec(),
            CAPTURE_FINALIZE,
        );
        register_action(
            "org-capture-abort",
            "Discard the capture, writing nothing (C-c C-k)",
            &spec(),
            CAPTURE_ABORT,
        );
        register_action(
            "org-capture-resume",
            "Reopen a capture draft with its capture chords (run by the drafts \
             picker)",
            &spec(),
            CAPTURE_RESUME,
        );
        register_action(
            "org-roam-insert-node-region",
            "Insert a link to an org-roam note in place of the selected text, \
             searching for that text",
            &spec(),
            ROAM_INSERT_NODE_REGION,
        );
        register_action(
            "org-capture-cleanup",
            "Forget a committed capture's state and draft file (run by C-c C-c \
             after the entry is filed; not for direct use)",
            &spec(),
            CAPTURE_CLEANUP,
        );
        register_action(
            "org-capture-submit",
            "File the captured note (dispatched by the prompt on submit)",
            &spec(),
            CAPTURE_SUBMIT,
        );
        register_action(
            "org-refile",
            "Refile the subtree at the cursor under a headline you pick",
            &spec(),
            REFILE,
        );
        register_action(
            "org-refile-to",
            "Refile the subtree at the cursor to an already-chosen target",
            &spec(),
            REFILE_TO,
        );
        register_action(
            "org-toggle-heading",
            "Toggle the line at the cursor between a headline and plain text",
            &spec(),
            TOGGLE_HEADING,
        );
        // OM.7 — `org-todo-mode`'s actions. Registered here, with the rest of
        // the plugin's grammar, because the `grammar` seam is drained once per
        // plugin and both modes resolve their bindings against it.
        register_action(
            "org-todo-cycle",
            "Cycle the TODO keyword on this headline forward",
            &spec(),
            TODO_CYCLE,
        );
        register_action(
            "org-todo-cycle-back",
            "Cycle the TODO keyword on this headline backward",
            &spec(),
            TODO_CYCLE_BACK,
        );
        register_action(
            "org-priority-cycle",
            "Cycle this headline's priority: none, A, B, C, none",
            &spec(),
            PRIORITY_CYCLE,
        );
        register_action(
            "org-set-tags",
            "Set this headline's tags, prompting with the current ones",
            &spec(),
            SET_TAGS,
        );
        register_action(
            "org-set-tags-submit",
            "Apply tags submitted from the org tag prompt (internal)",
            &spec(),
            SET_TAGS_SUBMIT,
        );
        // OA.25 — planning. Registered beside the rest of `org-todo-mode`'s
        // actions because they are the same workflow: a headline you schedule
        // is a headline you track, and `:org-todo-mode` off should take
        // scheduling with it.
        register_action(
            "org-schedule",
            "Schedule this headline, or clear it with an empty answer",
            &spec(),
            SCHEDULE,
        );
        register_action(
            "org-todo-note-submit",
            "Record the note a state change asked for (internal)",
            &spec(),
            TODO_NOTE_SUBMIT,
        );
        register_action(
            "org-schedule-submit",
            "Apply a date submitted from the org schedule prompt (internal)",
            &spec(),
            SCHEDULE_SUBMIT,
        );
        register_action(
            "org-deadline",
            "Set this headline's deadline, or clear it with an empty answer",
            &spec(),
            DEADLINE,
        );
        register_action(
            "org-deadline-submit",
            "Apply a date submitted from the org deadline prompt (internal)",
            &spec(),
            DEADLINE_SUBMIT,
        );
    }

    /// Org's manual, compiled into this component and handed over once at
    /// load — the `help` seam's premise: the docs travel with the thing they
    /// document, and unloading the plugin removes them.
    ///
    /// An empty name lands at the bare plugin id, so the first is `:help org`
    /// rather than `:help org.org`; a named one is auto-namespaced, so `roam`
    /// lands at `:help org.roam`.
    ///
    /// **Roam is its own page rather than a section of `org.md`** (OR.12).
    /// The manual is already the longest thing in this repository and roam is
    /// a self-contained layer with its own model — nodes, an index, a
    /// watcher — that an org user who keeps no zettelkasten never touches.
    /// Splitting it means `:help org` stays about editing org files and
    /// `:help org.roam` is reachable by name from the picker, rather than
    /// being a heading two thirds of the way down someone else's page.
    ///
    /// **The files are `doc/org.md` and `doc/roam.md`, named for the topic
    /// each one lands at — not `doc/org-roam.md`.** The `org` prefix is the
    /// host's to add, from the manifest id; a file that carries it too claims
    /// a topic name that does not exist. That is not cosmetic: a reader who
    /// sees `doc/org-roam.md` types `:help org-roam`, gets `no help topic:
    /// org-roam`, and concludes the page was never shipped. Reported
    /// 2026-09-05, and the file name was the whole of the bug.
    fn register_help_topics() {
        let _ = register_topic(
            "",
            "Org files: headlines, folding, and what this plugin does not do.",
            include_str!("../doc/org.md"),
            // `:describe-command` cross-links from any command whose name
            // contains these.
            &["fold".to_string()],
        );
        // AT.9: the assistant's tools, workflows and commands, at
        // `:help org.assistant`. Cross-linked from the four workflow commands.
        let _ = register_topic(
            "assistant",
            "The org assistant: org's tools in LLM chats, and the plan, review and report workflows.",
            include_str!("../doc/assistant.md"),
            &[
                "org-plan".to_string(),
                "org-review".to_string(),
                "org-report".to_string(),
            ],
        );
        // OB.4: babel, at `:help org.babel`.
        let _ = register_topic(
            "babel",
            "Org babel: running source blocks and writing their results.",
            include_str!("../doc/babel.md"),
            &["org-babel".to_string()],
        );
        let _ = register_topic(
            "export",
            "Org export: HTML, Markdown, LaTeX and PDF, from the C-c C-e dispatcher.",
            include_str!("../doc/export.md"),
            &["org-export".to_string()],
        );
        let _ = register_topic(
            "roam",
            "Org-roam: id-addressed notes, backlinks, dailies and templates.",
            include_str!("../doc/roam.md"),
            // Every roam command is `org-roam-…`, so one pattern reaches all
            // of them and nothing else.
            &["roam".to_string()],
        );
        // One page per picker source, named `picker-<source id>`. The host
        // namespaces them to `org.picker-<id>` and `<C-h>` inside the picker
        // finds them through the source's owning plugin — the same shape the
        // project plugin uses (PH.4).
        let _ = register_topic(
            "picker-org-roam-node",
            "The org-roam node picker: find or create a note by title or alias.",
            include_str!("../doc/picker-org-roam-node.md"),
            &["org-roam-find-node".to_string()],
        );
        let _ = register_topic(
            "picker-org-roam-insert",
            "The org-roam insert picker: link to a note from the buffer at point.",
            include_str!("../doc/picker-org-roam-insert.md"),
            &["org-roam-insert-node".to_string()],
        );
        let _ = register_topic(
            "picker-org-roam-backlinks",
            "The org-roam backlinks picker: the notes that link to the note at point.",
            include_str!("../doc/picker-org-roam-backlinks.md"),
            &["org-roam-backlinks".to_string()],
        );
        let _ = register_topic(
            "picker-org-refile",
            "The org-refile picker: choose the headline to refile the current subtree under.",
            include_str!("../doc/picker-org-refile.md"),
            &["org-refile".to_string()],
        );
        let _ = register_topic(
            "picker-org-capture-drafts",
            "The org-capture-drafts picker: resume a saved or open capture draft.",
            include_str!("../doc/picker-org-capture-drafts.md"),
            &["org-capture-resume".to_string()],
        );
        let _ = register_topic(
            "picker-agenda",
            "The agenda picker: jump to any dated row across your agenda files.",
            include_str!("../doc/picker-agenda.md"),
            &["agenda".to_string()],
        );
    }

    // ── OM.A1 / OM.A2: the agenda seam ──────────────────────────────────
    //
    // The host walks files and builds excerpts; everything org about the
    // agenda lives in `agenda.rs`. See its module docs for what counts as a
    // row and why.

    /// The host offers this plugin `.org` files and no others.
    ///
    /// **Deliberately NOT the pair `register_languages` claims**, and this
    /// used to be that pair on the reasoning that the two lists were the same.
    /// They are not the same question. `register_languages` answers "which
    /// files are org-mode", and an `.org_archive` is org-mode — it should
    /// highlight and fold like any other. This answers "which files does the
    /// AGENDA scan", and archiving exists precisely to take an entry out of
    /// the agenda. Scanning archives puts every task you ever finished back
    /// into the view you archived it to escape.
    ///
    /// Emacs draws the same line: `org-agenda-files` never includes archives,
    /// and `org-agenda-archives-mode` (`v a`) is an explicit, default-off
    /// toggle for the times you want them.
    fn extensions() -> Vec<String> {
        vec!["org".to_string()]
    }

    /// AF.3: `org.agenda-files`, one path per line.
    ///
    /// Read here rather than cached, because the host calls this per scan for
    /// exactly that reason: the answer is user configuration and has to follow
    /// a `:set` without a reload.
    ///
    /// Empty — unset, or nothing but blanks and comments — means "no opinion",
    /// and the host scans the project root as it did before this option
    /// existed. That is what keeps an org user who has configured nothing on
    /// precisely today's behaviour.
    ///
    /// `~` is NOT expanded here. The host expands, so one implementation serves
    /// every source and a guest cannot get it wrong per-plugin.
    fn roots() -> Vec<String> {
        agenda_roots(agenda_files_user(), agenda_files_contributed())
    }

    /// OM.A3: the mode the host activates on the agenda view, so org's TODO
    /// chords work on org's own rows there.
    ///
    /// The view's GENERIC behaviour — `gr`, jump-to-source — is not named
    /// here and is not this plugin's: refreshing the agenda re-runs the
    /// host's walk, which only the host can do. What this claims is the part
    /// that is actually org.
    fn view_mode() -> Option<String> {
        Some("org-agenda-mode".to_string())
    }

    /// Capture the two things that must be the SAME for every file of one
    /// scan, and would drift if they were read per file.
    ///
    /// *Today*, because a scan that crosses midnight must not label half its
    /// rows against one day and half against the next — a row moving from
    /// "today" to "overdue" partway down the view is worse than being a few
    /// hours stale.
    ///
    /// *The keyword set*, because `:set org.todo-keywords` landing mid-scan
    /// would change what counts as done halfway through the project, and an
    /// agenda that hides an entry in one file and shows its twin in another
    /// is not a stale answer, it is an incoherent one.
    ///
    /// AS.1 adds *the section set*, for the same reason and more sharply: a
    /// section's rank is packed into every row's sort key, so a set that
    /// changed mid-scan would file file A's rows under section 2 and file B's
    /// identical rows under section 3, and the host — which sorts on that
    /// number and knows nothing else — would interleave them into a view with
    /// no coherent reading at all.
    ///
    /// OA.11a adds *the scan's arguments* — what this particular scan was
    /// opened for. The host passes them through without reading them, so they
    /// are org's own vocabulary (the agenda dispatcher names which custom
    /// command to run). They are captured here with everything else that must
    /// hold still for one scan, because `begin` is the one call guaranteed to
    /// precede `roots` and every `scan`.
    /// OA.22: what this view is, for its headerline.
    ///
    /// Re-parses rather than reading what `begin` stashed. The two calls are
    /// adjacent and parsing is cheap, and a `describe` that depended on `begin`
    /// having run would answer for the PREVIOUS scan if the host ever reordered
    /// them — a header naming a filter that is no longer on is worse than none.
    fn describe(args: Vec<String>) -> String {
        let mut view = agenda_args::ViewArgs::parse(&args);
        // OA.24: the SAME inheritance `begin` applies, or the header names the
        // default span and day while the rows under it show the inherited
        // ones — a header that lies, which is worse than no header.
        //
        // Safe in either call order, which is what the doc above is careful
        // about. Called BEFORE `begin`, this reads the previous view and
        // reaches the same answer `begin` is about to; called AFTER, it reads
        // the view `begin` just resolved and the inherit is a no-op. The two
        // orders agree because both inherit from the same slot.
        view.inherit_display_state(&VIEW_ARGS.with_borrow(Clone::clone));
        let default_span = option_or("agenda-span", DEFAULT_AGENDA_SPAN)
            .trim()
            .parse::<u32>()
            .unwrap_or_else(|_| {
                DEFAULT_AGENDA_SPAN
                    .parse()
                    .expect("the compiled-in default parses")
            });
        // The SAME anchor the scan uses — `today + offset * span` — because a
        // header that computed the window differently would eventually
        // disagree with the rows under it.
        let span = view.span.unwrap_or(default_span);
        // OA.24: the same resolution `begin` performs — `date=` first, the
        // legacy `offset=` second. `describe` re-parses rather than reading
        // what `begin` stashed (see the doc above), so it has to resolve the
        // anchor the same way or the header names a different day from the
        // rows under it.
        let anchor = view
            .anchor
            .unwrap_or_else(|| today_epoch_day() + i64::from(view.offset) * i64::from(span.max(1)));
        agenda_args::describe(&view, default_span, anchor)
    }

    fn begin(args: Vec<String>) -> u64 {
        // OA.19: the view's own arguments, parsed once. A bare token is still
        // the custom-command key, so every existing caller is unaffected.
        //
        // `view.problems` is deliberately NOT logged here. A guest
        // `logging::log` call makes the component IMPORT `logging`, which
        // org's multi-seam linker does not wire — the whole component then
        // fails to instantiate, which has cost this plugin a debug cycle more
        // than once. The problems ride to OA.22's headerline instead, which is
        // where a user would look for "why is my agenda not what I asked for"
        // anyway.
        let mut view = agenda_args::ViewArgs::parse(&args);
        // OA.24: span, day, filters and log mode belong to the READER, not to
        // the view. Someone looking at next week narrowed to `tag:work` who
        // opens a different agenda is still looking at next week and still
        // cares about work; resetting on every view switch costs them their
        // place. Inherited HERE rather than at each opener, because an opener
        // that forgets produces exactly this bug and says nothing — and there
        // is one `begin` but a growing number of openers.
        //
        // A no-op for args that came from `to_args` (`state=complete`), which
        // already say everything: inheriting into those would resurrect a
        // filter the user just cleared.
        view.inherit_display_state(&VIEW_ARGS.with_borrow(Clone::clone));
        let keywords = agenda::Keywords::from_spec(&todo_keyword_lines().join("\n"));
        // OA.20: `org.agenda-span` is what a FRESH agenda opens at; a view the
        // user has walked carries its own. Navigation must never rewrite the
        // option — glancing at next week would otherwise change what every
        // future agenda means.
        let span = view.span.unwrap_or_else(|| {
            option_or("agenda-span", DEFAULT_AGENDA_SPAN)
                .trim()
                .parse::<u32>()
                .unwrap_or_else(|_| {
                    DEFAULT_AGENDA_SPAN
                        .parse()
                        .expect("the compiled-in default parses")
                })
        });
        // The day the scan is anchored to. Every label is relative to it
        // ("tomorrow", "overdue by 2 day(s)"), so shifting it IS what walking a
        // span means — the view keeps its shape and moves.
        //
        // `max(1)` because the daily agenda is `span = 0`: a step of zero days
        // would make `f` a no-op on exactly the view people walk most.
        // `date=` is the authority; `offset=` is the legacy spelling a written
        // custom command may still use, resolved against THIS view's span
        // because that is the only span it could have meant.
        //
        // `max(1)` because the daily agenda is `span = 0`: a step of zero days
        // would make `f` a no-op on exactly the view people walk most.
        let today = view
            .anchor
            .unwrap_or_else(|| today_epoch_day() + i64::from(view.offset) * i64::from(span.max(1)));
        // Resolved, so the view now STATES where it is — `to_args` emits it and
        // the next view inherits a day rather than re-deriving one from an
        // offset whose span it may not share.
        view.anchor = Some(today);
        // AS.2: the user's set if `org.agenda-sections` holds one, the
        // built-ins otherwise. Parsed on read and never cached, the
        // `capture-templates` precedent — `:set org.agenda-sections=…` must
        // land on the next scan, and a cache would need an `OptionChanged`
        // subscription to stay honest.
        //
        // AT.7a: a `when = "days"` section's window is `today ..= today + n`,
        // so the span's `n` is one less than its day count. The header has
        // always covered `anchor ..= anchor + span - 1` (`agenda_args::window`)
        // and the sections one day more, so a row dated a week out sat under
        // a header that ended the day before it; a daily repeater made that
        // eighth, unlabelled day show up on every week view.
        let window_days = span.max(1) - 1;
        let sections = agenda_sections::resolve(window_days);
        // OA.11: …unless the view was opened for a NAMED agenda, in which case
        // that command's sections are the ones this scan runs. `args` is what
        // OA.11a carries from the view; empty is the default agenda, which is
        // the overwhelmingly common case and stays exactly as it was.
        //
        // The default set is computed either way and handed in as the
        // fallback, rather than being resolved lazily inside the branch: every
        // way of failing to find a command — unset option, broken TOML, a key
        // naming nothing — has to land on a WORKING agenda, and threading one
        // fallback through one call is what makes that structural instead of
        // three branches that each have to remember.
        let sections = agenda_custom_commands::resolve(&view.command_args(), window_days, sections);
        // Single-threaded guest, one actor, calls serialised by the host's
        // per-plugin channel — so a `thread_local` IS the whole of the
        // synchronisation story, and `begin`-then-`scan` ordering is a host
        // guarantee rather than something the guest has to defend.
        // OT.3b: the generation key the host caches results under. Derived from
        // everything scan-wide that changes what a row would SAY — the day the
        // scan is anchored to (every label is relative to it: "tomorrow",
        // "overdue by 2 day(s)") and the keyword set (which decides what counts
        // as done, and so which headlines are rows at all).
        //
        // Both are captured immediately above for the same reason they matter
        // here: a scan must be coherent against ONE anchor. Hashing them means
        // the host discards yesterday's cached rows the moment the day rolls,
        // without the host knowing that days or keywords exist.
        //
        // AS.1: the section set joins them, and it must — the sections decide
        // which rows exist and under which header, so a cached scan from
        // before a `:set org.agenda-span` would be answering the old question.
        let generation = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            today.hash(&mut h);
            keywords.all.hash(&mut h);
            keywords.done.hash(&mut h);
            for s in &sections {
                s.title.hash(&mut h);
                s.filter.hash(&mut h);
            }
            // OA.11a: the args join them, and for the sharpest version of the
            // same reason. Two custom commands ask two different questions of
            // the same files; a scan that did not key on which one it was
            // answering would serve the first command's cached rows under the
            // second command's name, and every one of them would look
            // plausible.
            args.hash(&mut h);
            h.finish()
        };
        // OA.15: log mode's window, resolved here beside `today` because it is
        // derived from it — a scan crossing midnight must file every file's
        // log against ONE window, which is the whole reason `begin` exists.
        let log = view
            .log
            .map(|items| (items, agenda_args::ViewArgs::log_days(span, today)));
        // OA.20: what the next span/filter chord modifies. The agenda is
        // `reuse: true`, so there is one view and one slot is the accurate
        // model; a chord reads this, changes one argument and re-opens.
        // OA.29: compiled from the RESOLVED view, so an inherited filter (a
        // view switch carrying the reader's narrowing) is honoured exactly as a
        // freshly-typed one is.
        let matcher = agenda_args::RowMatcher::new(&view);
        VIEW_ARGS.replace(view);
        SCAN.set(Some(ScanState {
            matcher,
            today,
            keywords,
            sections,
            log,
            nerd_fonts: matches!(
                get_option("ui.nerd_fonts").as_deref(),
                Some("true") | Some("on")
            ),
            stats: option_or("habit-stats", "true").eq_ignore_ascii_case("true"),
        }));
        generation
    }

    fn scan(
        path: String,
        text: String,
        tree: Option<&TreeSnapshot>,
    ) -> Result<lattice::plugin_host::scanned_excerpt_source::ScanResult, String> {
        // OA.21: a `file:` filter is answerable here and nowhere else — this
        // is the only place that knows which file the rows came from. Answered
        // FIRST because it is the cheapest possible rejection: a filtered-out
        // file is not parsed, not walked and not clocked.
        let view = VIEW_ARGS.with_borrow(Clone::clone);
        if !view.admits_file(&path) {
            return Ok(lattice::plugin_host::scanned_excerpt_source::ScanResult {
                entries: Vec::new(),
                clock: Vec::new(),
            });
        }
        // OA.14b: the clock spans are computed from the TEXT and are
        // independent of the sections — a headline that no block admits still
        // logged its time, and a report that only totalled admitted rows would
        // under-report with nothing to show for it.
        //
        // Computed before the row walk so an early `Err` on the rows cannot
        // silently take the clock report with it… except that it does: an
        // `Err` skips the whole file, rows and clock alike. That is the right
        // coupling — a file org could not read is a file it cannot honestly
        // report time from either — and it is stated here because the two
        // halves are otherwise independent enough to look separable.
        let clock: Vec<lattice::plugin_host::scanned_excerpt_source::ClockSpan> =
            clock_scan::scan(&text)
                .into_iter()
                .map(
                    |s| lattice::plugin_host::scanned_excerpt_source::ClockSpan {
                        line: s.line,
                        outline: s.outline,
                        day: s.day,
                        minutes: s.minutes,
                    },
                )
                .collect();
        // `begin` is contractually called first. Refusing rather than
        // defaulting makes a host that stops calling it fail loudly on the
        // first file instead of producing a silently mis-dated agenda.
        let entries = SCAN.with_borrow(|state| {
            let Some(state) = state.as_ref() else {
                return Err("org: scan before begin".to_string());
            };
            // OT.3: structure from the tree when the host had a grammar for
            // this file, characters from the text either way. The text path is
            // the fallback for a host with no org grammar loaded, and it still
            // carries the "planning line is the next line" assumption — which
            // is the bug the tree path exists to fix, so it is a fallback and
            // not a peer.
            // Whether any section this scan runs is a TAGS SEARCH. When none
            // is, both walks produce exactly the rows they always produced —
            // the extra ones would be unreachable, and a corpus of them is not
            // free to build or to carry back across the seam.
            // OA.15 widens the same switch: a tag filter has to reach LOG rows
            // too, and a log row's headline is usually DONE — which is not a
            // row at all unless this walk is admitting tag-only ones. A filter
            // that silently stopped applying to half the view would be the
            // worse failure by some distance.
            let filtering_log = state.log.is_some() && view.is_filtered();
            let admit_tag_only =
                filtering_log || state.sections.iter().any(|s| s.filter.r#match.is_some());
            let mut rows = match tree {
                Some(snapshot) => {
                    agenda::scan_tree(&snapshot.root(), &text, &state.keywords, admit_tag_only)
                }
                None => agenda::scan_file(&text, &state.keywords, admit_tag_only),
            };
            // …captured BEFORE the retain below, because the map has to answer
            // for every headline in the file rather than for the ones that
            // survived. Tags here are the walk's own, inheritance included, so
            // a log row obeys `-CANCELLED` for the reason every other row does.
            let tags_by_line: Vec<(u32, Vec<String>)> = if filtering_log {
                rows.iter().map(|r| (r.line, r.tags.clone())).collect()
            } else {
                Vec::new()
            };
            // OA.21: a `tag:` filter narrows every block at once, which is
            // what makes it a FILTER rather than another section. Applied to
            // the rows rather than folded into each section's `match` because
            // the two compose differently: a section's match says what that
            // block is FOR, the filter says what you are looking at right now,
            // and `r` then `/work` has to mean refile AND work rather than one
            // of them silently winning.
            // OA.6 reads a row's own line to colour it; both scan paths report
            // 0-based line numbers into this same split. Hoisted above the
            // filter because OA.29's text filters read the row's line too.
            let lines: Vec<&str> = text.lines().collect();
            if view.is_filtered() {
                // OA.29: the text filters cost more than a tag test — a body
                // filter reads to the next headline, a category resolves the
                // file's `#+CATEGORY:` — so they are set up ONCE per file and
                // only when one is actually on. An agenda filtered by tags
                // alone, which is most of them, pays nothing for this.
                let text_filtered = !state.matcher.is_empty();
                let starts = text_filtered
                    .then(|| agenda::line_starts(&text))
                    .unwrap_or_default();
                let file_category = text_filtered
                    .then(|| agenda::file_category(&text, &path))
                    .unwrap_or_default();
                rows.retain(|row| {
                    if !view.admits_tags(&row.tags) {
                        return false;
                    }
                    if !text_filtered {
                        return true;
                    }
                    let headline = lines.get(row.line as usize).copied().unwrap_or("");
                    let parsed = todo::parse(headline, &state.keywords.all);
                    state.matcher.admits(&agenda_args::RowText {
                        headline,
                        // The stripped title when the line parses as a
                        // headline, the raw line when it does not. Falling back
                        // to the raw line rather than to empty keeps `sT` from
                        // silently matching nothing on a row some other walk
                        // admitted.
                        title: parsed.as_ref().map(|h| h.title).unwrap_or(headline),
                        body: agenda::entry_body(&text, &starts, row.line),
                        // Org's precedence: the headline's own `CATEGORY`
                        // property wins over the file's.
                        category: row
                            .properties
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("CATEGORY"))
                            .map(|(_, v)| v.as_str())
                            .unwrap_or(&file_category),
                    })
                });
            }
            // AS.1: one row, zero or more entries. A row is a candidate and
            // each section decides whether it wants it, so an overdue `[#A]`
            // TODO is emitted three times and a headline nothing wants is
            // emitted none. `flat_map` rather than `map` is the entire shape
            // change at this seam — the ABI did not move.
            let mut entries: Vec<Entry> = rows
                .into_iter()
                .flat_map(|row| {
                    // OA.6: computed ONCE per row. `entries_for_row` fans a
                    // row out across every section that admits it — an
                    // overdue `[#A]` lands in three — and they all render the
                    // same source line, so recomputing per entry would parse
                    // the same headline three times for identical spans.
                    let spans: Vec<crate::lattice::plugin_host::types::DisplaySpan> = lines
                        .get(row.line as usize)
                        .map(|line| {
                            agenda::headline_spans(line, &state.keywords.all)
                                .into_iter()
                                .map(|(start, end, slot)| {
                                    crate::lattice::plugin_host::types::DisplaySpan {
                                        start,
                                        end,
                                        slot,
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    // HB.5c: and the consistency graph, computed ONCE per row
                    // for `spans`' reason — a row fanned across three sections
                    // renders the same graph in each, and rebuilding it would
                    // re-read the same subtree three times.
                    //
                    // `None` for every row that is not a `:STYLE: habit`
                    // headline, which is nearly all of them: the check is a
                    // properties-drawer scan over a subtree the walk has
                    // already reached.
                    let annotation = habit_row::annotation_for(
                        &lines,
                        row.line,
                        repeat::from_days(state.today),
                        &state.keywords.done,
                        state.nerd_fonts,
                        state.stats,
                    );
                    agenda::entries_for_row(&row, &state.sections, &state.keywords, state.today)
                        .into_iter()
                        .map(move |e| Entry {
                            line: row.line,
                            end_line: row.end_line,
                            group: e.key,
                            label: e.label,
                            sort_key: e.sort_key,
                            // MH.A6: today's band.
                            emphasis: e.emphasis,
                            spans: spans.clone(),
                            annotation: annotation.clone().map(|a| {
                                lattice::plugin_host::scanned_excerpt_source::Annotation {
                                    text: a.text,
                                    spans: a
                                        .spans
                                        .into_iter()
                                        .map(|(start, end, slot)| {
                                            crate::lattice::plugin_host::types::DisplaySpan {
                                                start,
                                                end,
                                                slot,
                                            }
                                        })
                                        .collect(),
                                }
                            }),
                        })
                })
                .collect();

            // OA.15: and the log's own rows, when the view asked for them.
            //
            // Appended rather than fanned through `entries_for_row`, because a
            // log row is not a candidate any SECTION could want: the sections
            // are a user's configuration of what their plan looks like, and a
            // record of the past has no business landing in "Overdue" because
            // that block happens to match. It gets one block of its own,
            // ranked after every section — the plan comes first and the record
            // reads as the answer to a different question.
            if let Some((items, days)) = &state.log {
                let rank = state.sections.len() as i64;
                for event in agenda_log::scan(&text, *items, days) {
                    // The tag filter reaches log rows too. An untagged
                    // headline is absent from the map and is therefore
                    // refused, which is correct: it can satisfy no `tag:`
                    // term.
                    if filtering_log
                        && !tags_by_line
                            .iter()
                            .find(|(line, _)| *line == event.line)
                            .is_some_and(|(_, tags)| view.admits_tags(tags))
                    {
                        continue;
                    }
                    let (text, spans) = event.annotation();
                    entries.push(Entry {
                        // The HEADLINE, not the `CLOCK:` or LOGBOOK line the
                        // event was read from: the row is the thing you want
                        // to read and `<CR>` is the thing you want it to do,
                        // and neither wants the interior of a drawer.
                        line: event.line,
                        end_line: event.line,
                        group: format!("{rank}:{}", agenda::group_key(event.day)),
                        label: format!(
                            "Log \u{2014} {}",
                            agenda::group_label(event.day, state.today)
                        ),
                        sort_key: agenda::log_sort_key(rank, event.day, event.within_day()),
                        // MH.A6: a log block is never the emphasised one, even
                        // on today. It answers "what happened", and the
                        // emphasis marks the block you are meant to ACT on —
                        // lifting a record of the past would compete with the
                        // plan for exactly the attention the plan wants.
                        emphasis: false,
                        // The headline's own colouring, exactly as a plan row
                        // gets it — a log row IS a headline, and painting it
                        // differently would make one task look like two.
                        spans: lines
                            .get(event.line as usize)
                            .map(|line| {
                                agenda::headline_spans(line, &state.keywords.all)
                                    .into_iter()
                                    .map(|(start, end, slot)| {
                                        crate::lattice::plugin_host::types::DisplaySpan {
                                            start,
                                            end,
                                            slot,
                                        }
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        // What happened, under the row. An excerpt is verbatim
                        // source and there is no line in the file that says
                        // "Closed 14:32" — HB.5's annotation is the one place
                        // a scan source may draw content of its own.
                        annotation: Some(
                            lattice::plugin_host::scanned_excerpt_source::Annotation {
                                text,
                                spans: spans
                                    .into_iter()
                                    .map(|(start, end, slot)| {
                                        crate::lattice::plugin_host::types::DisplaySpan {
                                            start,
                                            end,
                                            slot,
                                        }
                                    })
                                    .collect(),
                            },
                        ),
                    });
                }
            }
            Ok(entries)
        })?;
        Ok(lattice::plugin_host::scanned_excerpt_source::ScanResult { entries, clock })
    }
}

/// Per-scan state, captured in `begin`.
struct ScanState {
    today: i64,
    keywords: agenda::Keywords,
    /// HB.5c: which glyph palette the consistency graph draws in.
    ///
    /// Read ONCE per scan rather than per row: it is a host call, it cannot
    /// change mid-scan, and a scan of a large corpus would otherwise make one
    /// per habit for an answer that is the same every time.
    nerd_fonts: bool,
    /// HB.6: whether the graph carries its derived stats. Read once per scan
    /// for `nerd_fonts`' reason.
    stats: bool,
    /// AS.1: the blocks this scan files rows into, resolved once so every
    /// file of one scan agrees on both the set and each section's RANK — the
    /// rank is packed into the sort key the host orders on.
    sections: Vec<agenda::Section>,
    /// OA.15: log mode's item set and the days it covers, or `None` when the
    /// mode is off — which costs the walk nothing, because `agenda_log::scan`
    /// returns immediately on an empty item set.
    ///
    /// The RANGE is resolved in `begin` beside `today` and for the same
    /// reason: a scan crossing midnight must file every file's log against one
    /// window, or two files scanned a second apart would disagree about what
    /// "today" was.
    log: Option<(agenda_log::LogItems, std::ops::RangeInclusive<i64>)>,
    /// OA.29: the view's TEXT filters — title, body, category, regexp —
    /// compiled once for the whole scan.
    ///
    /// Here rather than derived per file for the reason `sections` is: a `re:`
    /// term has to compile, and compiling the same pattern once per file of a
    /// 700-file corpus is work nobody asked for. Empty for the overwhelmingly
    /// common agenda that filters on nothing or on tags alone, and the walk
    /// checks that before building any row text at all.
    matcher: agenda_args::RowMatcher,
}

thread_local! {
    /// OA.21 / OA.29: which filter key opened the prompt now on screen.
    ///
    /// Seven keys open the same prompt and submit through the same action — the
    /// host's prompt seam carries text back, not which key opened it — so the
    /// kind has to be remembered here. One slot, because one prompt is open at
    /// a time.
    ///
    /// The opener's own `ActionId`, rather than a decoded "kind" or the
    /// `replacing: bool` this used to be: those are a second fact about one
    /// prompt, and a second fact can disagree with the first.
    static FILTER_PENDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };

    /// OA.28: the AGENDA buffer `/` or `\` was pressed in.
    ///
    /// The submit handler fires in the PROMPT buffer, so its `ctx.buffer_id` is
    /// the minibuffer's and `view-args` on it answers "not a view". The opener
    /// knows the right buffer and stashes it here.
    ///
    /// A `thread_local` is the correct carrier here and the wrong one for the
    /// view's arguments, and the difference is the whole of OA.28: both halves
    /// of a prompt run on the GRAMMAR seam, one after the other, so they share
    /// a Store. `begin` does not — it runs on the scan seam, with its own
    /// memory — which is why what the view is showing has to come from the host.
    static FILTER_BUFFER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// The arguments the scan now running was started with.
    ///
    /// **Scan-seam state only.** `begin` writes it and `scan` reads it, so the
    /// per-file walk can answer `admits_file` without re-parsing the argument
    /// list once per file. Both run on the `scanned-excerpt-source` seam,
    /// within one scan.
    ///
    /// It is NOT what a chord reads — a chord runs on the grammar seam, whose
    /// Store never sees this write. That is what OA.28's `view-args` is for,
    /// and reading this from a handler is the bug that slice fixed: every chord
    /// saw a default view, so `f` stepped one day from today forever and `|`
    /// dropped the span along with the filter.
    static VIEW_ARGS: std::cell::RefCell<agenda_args::ViewArgs> =
        const { std::cell::RefCell::new(agenda_args::ViewArgs::new()) };
}

/// CD.4: a capture in flight, as recorded under `capture/{id}` in the store.
///
/// This replaced `PENDING_CAPTURE`, a guest `thread_local` holding ONE
/// destination — "one capture in flight at a time". The store is shared by
/// every seam and survives a restart, so any number of captures can be open,
/// committed in any order, or saved and resumed tomorrow.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CaptureState {
    /// Where the finalized text lands.
    dest: CaptureDestination,
    /// The template's description, fixed for the capture's life — the drafts
    /// picker pairs it with the draft's current first line.
    label: String,
    /// Where the capture was fired from, and what to write there on commit.
    caller: Option<capture_drafts::Caller>,
    /// The draft file. Recorded rather than re-derived, so changing the
    /// drafts directory mid-capture does not orphan this one.
    draft: String,
    /// CD.7: the file to open once this capture is filed, for a capture with
    /// no caller — org-roam's `:finalize find-file`: a note you created is
    /// shown to you. `default` so a state recorded before CD.7 still reads.
    #[serde(default)]
    open_on_commit: Option<String>,
}

/// OC.7b / OR.11b: what `C-c C-c` needs that the buffer cannot tell it.
///
/// **The destination, not the template that produced it.** This held a whole
/// `capture_templates::Template` until OR.11b, and `capture_finalize` used it
/// for exactly one call — `capture_effects`, which reads `target` and
/// `clock_in` and nothing else. Narrowing the state to what the consumer
/// actually reads is what lets org-capture and org-roam share one buffer
/// surface: a roam create has no capture template, no key and no `:clock-in`.
/// What it has is a file to append to, which is precisely a `Target::File`.
///
/// The alternative — roam synthesising a `Template` with dead `key`,
/// `description` and `clock_in` fields to satisfy this — is a struct built to
/// fit a consumer rather than to describe anything, and it would leave the
/// shared state coupled to a type roam has no business constructing.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CaptureDestination {
    /// Where the finalized text lands: a file to append to, or a file and the
    /// headline whose subtree it goes after.
    target: capture_templates::Target,
    /// OC.11 — org's `:clock-in`. Always false for roam, which has no
    /// equivalent: a new note is not an entry you are working on.
    clock_in: bool,
    /// CT.4: what shape the text takes once it lands — `entry` or `table-line`.
    entry_type: capture_templates::EntryType,
    /// CT.4: for `table-line`, where in the table the row goes.
    placement: capture_target::TablePlacement,
    /// The template's `seed` body, already expanded, written as today's node
    /// when the capture finds that node missing. Expanded at OPEN, with the
    /// seed's own `%^{…}` questions left blank: those answers (a day's overall
    /// rating, say) are not known at the first capture of the day, and asking
    /// for them in the middle of another capture is the wrong moment.
    seed: Option<String>,
    /// For a `node` target: the buffer the capture was started in. Filing
    /// reads it rather than the file on disk while it still holds the node,
    /// because the write lands on that buffer's text — unsaved edits included
    /// — and a position computed from the disk would be off by every unsaved
    /// line above the node.
    #[serde(default)]
    node_buffer: Option<u32>,
}

impl CaptureDestination {
    /// Where an org-capture template files, with its `seed` resolved.
    ///
    /// Refuses when the seed's body cannot be read — at open, before the user
    /// has typed anything, rather than at finalize when the capture would have
    /// to be filed without the day it needs.
    fn of(template: &capture_templates::Template) -> Result<Self, Effect> {
        // A template whose file is chosen, reached without a choice, has
        // nowhere to file. Every menu path supplies one; this catches a path
        // that does not, rather than writing to a file named "".
        if template.target.file().is_empty() {
            return Err(Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!(
                    "org: `{}` captures into a file chosen from {}; open it from its menu",
                    template.key,
                    template.chooses.as_deref().unwrap_or("its group's folder")
                ),
            }));
        }
        let seed = match template.seed.as_deref() {
            None => None,
            Some(key) => {
                let set = capture_templates::read().map_err(|e| {
                    Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: e.message(),
                    })
                })?;
                let Some(seed) = set.by_key(key).cloned() else {
                    return Err(Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: format!(
                            "org: no capture template keyed `{key}` (the `seed` of `{}`)",
                            template.key
                        ),
                    }));
                };
                let seed = resolve_template_body(seed)?;
                Some(expand_seed(&seed.body))
            }
        };
        Ok(Self {
            target: template.target.clone(),
            clock_in: template.clock_in,
            entry_type: template.entry_type,
            placement: template.placement.clone(),
            seed,
            node_buffer: None,
        })
    }

    /// CT.8: where a roam template files — the template's own target shape,
    /// writing to `path`, the target's pattern resolved against the node and
    /// the roam directory.
    ///
    /// Replaces a fixed `appending_to(path)`: roam used to have one destination
    /// shape (append to a new file) because its templates could not say
    /// otherwise. Now they declare a `target` like any capture template, so a
    /// roam template naming `file+olp` or `file+datetree` files there.
    ///
    /// `seed` is the seed template's body with `${…}` already filled.
    fn roam(template: &capture_templates::Template, path: String, seed: Option<&str>) -> Self {
        Self {
            target: template.target.with_file(path),
            // org-roam has no `:clock-in`.
            clock_in: false,
            entry_type: template.entry_type,
            placement: template.placement.clone(),
            seed: seed.map(expand_seed),
            node_buffer: None,
        }
    }
}

/// A seed body expanded for filing: `%U`, `%<fmt>` and the rest as usual, its
/// `%^{…}` questions blank and `%?` empty — nobody is typing into it.
fn expand_seed(body: &str) -> String {
    capture::expand_with(body, "", &[], now_when(), "")
}

/// OR.17 — which draft a finished question flow opens, and what it needs to
/// open it.
///
/// Not `CaptureDestination`, deliberately: a capture and a roam-create resolve
/// their destination differently (a template lookup by key versus
/// `roam_draft`'s directory-plus-node computation), and both need to
/// RE-RESOLVE at the last answer rather than carry a destination computed at
/// the first question — the same "`:set` between the hops takes effect"
/// property every other two-hop action in this file already has.
enum QuestionFlowKind {
    /// `<leader>oc` chose this template, and it asks questions.
    Capture {
        key: String,
        /// The chosen file, for a template whose file is chosen.
        file: Option<String>,
    },
    /// `:org-roam-create-node` is making this note, and its template asks
    /// questions. The id is carried rather than re-minted for
    /// [`roam_create_from_template`]'s reason: it must be the same id the
    /// user sees interpolated into `${id}` and the one written to `:ID:`.
    Roam {
        title: String,
        key: String,
        id: String,
    },
    /// `:org-roam-capture` is filing into the existing node `id` in `file`,
    /// and its template asks questions.
    RoamNode {
        key: String,
        id: String,
        file: String,
        buffer: u32,
    },
}

/// OR.17 — one `%^{Question}` flow in progress: what it is FOR, the questions
/// in template order, and the answers collected so far.
struct QuestionFlow {
    kind: QuestionFlowKind,
    /// `capture_flow::questions(&body)`, captured once at the first question
    /// so a `:set` mid-flow cannot change which questions are still coming.
    questions: Vec<String>,
    /// Grows by one per submit, in the same order as `questions`.
    answers: Vec<String>,
    /// CD.4: where the capture was fired from. Recorded at the first hop: by
    /// the time a question is answered, the prompt is the active buffer.
    caller: Option<capture_drafts::Caller>,
}

thread_local! {
    /// OR.17 — the sequential-prompt flow in progress, if any.
    ///
    /// **Reset unconditionally on every fresh start**, including to `None` on
    /// the read that finishes one — never merely cleared on the paths that
    /// remember to. `Effect::OpenPrompt`'s Esc "dispatches nothing at all"
    /// (`types.wit`), so an abandoned flow (`<Esc>` at question 2 of 3) never
    /// tells the guest it was abandoned; the only guest-side defence is that
    /// STARTING a new flow always overwrites whatever the last one left
    /// behind. This is [`CAPTURE_ORIGIN`]'s precedent applied to a second
    /// piece of cross-hop state.
    static PENDING_QUESTIONS: std::cell::RefCell<Option<QuestionFlow>> =
        const { std::cell::RefCell::new(None) };
}

/// OR.17 — start (or restart) a sequential question flow and ask the first one.
///
/// Called only when `questions` is non-empty; the caller has already checked
/// (both `capture_open` and `roam_create_from_template` skip straight to the
/// draft otherwise). Overwrites [`PENDING_QUESTIONS`] unconditionally — the
/// half of the design that makes an abandoned flow harmless: whatever the last
/// `<Esc>` left behind is replaced the moment a new capture or roam-create
/// begins asking, rather than relying on the abandoned flow to have cleaned up
/// after itself.
fn start_question_flow(
    kind: QuestionFlowKind,
    questions: Vec<String>,
    caller: Option<capture_drafts::Caller>,
) -> Vec<Effect> {
    let prompt = format!("{}: ", questions[0]);
    PENDING_QUESTIONS.with(|c| {
        *c.borrow_mut() = Some(QuestionFlow {
            kind,
            questions,
            answers: Vec::new(),
            caller,
        })
    });
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt,
            initial: String::new(),
            on_submit_action: "org-capture-question-submit".to_string(),
            // No smuggling needed — the flow's identity and progress live in
            // `PENDING_QUESTIONS` rather than the prompt. Carrying
            // a growing answer list through `buffer-name` would be exactly the
            // "bespoke codec" this design rejected keeping.
            buffer_name: None,
            completion: None,
        },
    )]
}

/// OR.17 — one question answered: ask the next one, or open the draft.
///
/// `ctx.args` is always `[text]` — every question in a flow shares this one
/// action, so there is nothing to sniff. What distinguishes a capture from a
/// roam-create is [`QuestionFlowKind`], read out of the flow this consumes.
///
/// No flow pending (a stray dispatch with nothing outstanding) answers
/// `Effect::None` — there is nothing to attribute the text to.
fn capture_question_submit(ctx: &ActionContext) -> Vec<Effect> {
    let Some(text) = submitted_text(&ctx.args) else {
        return vec![Effect::None];
    };
    let Some(mut flow) = PENDING_QUESTIONS.with(|c| c.borrow_mut().take()) else {
        return vec![Effect::None];
    };
    flow.answers.push(text);
    if flow.answers.len() < flow.questions.len() {
        let next = flow.questions[flow.answers.len()].clone();
        let prompt = format!("{next}: ");
        PENDING_QUESTIONS.with(|c| *c.borrow_mut() = Some(flow));
        return vec![Effect::OpenPrompt(
            lattice::plugin_host::types::OpenPromptPayload {
                prompt,
                initial: String::new(),
                on_submit_action: "org-capture-question-submit".to_string(),
                buffer_name: None,
                completion: None,
            },
        )];
    }
    // The last answer just landed. `entered` is always empty here: OR.17
    // dropped the fields menu's extra "body" row along with the menu, so
    // `%?` is typed into the draft buffer itself, the same as a zero-question
    // template — there is no seed to pass.
    let QuestionFlow {
        kind,
        answers,
        caller,
        ..
    } = flow;
    match kind {
        QuestionFlowKind::Capture { key, file } => {
            // `_note` is always empty on this path: it is reached only with
            // a KEY, which only a configured set can supply. Destructured
            // rather than ignored so a future path that CAN arrive here
            // without one fails to compile instead of dropping the note.
            let (template, _note) = match selected_template(Some(&key)) {
                Ok(t) => t,
                Err(effect) => return vec![effect],
            };
            let template = match apply_choice(template, file.as_deref(), None) {
                Ok(t) => t,
                Err(effect) => return vec![effect],
            };
            let dest = match CaptureDestination::of(&template) {
                Ok(dest) => dest,
                Err(effect) => return vec![effect],
            };
            open_capture_buffer(
                DraftSpec {
                    prefix: "org-capture",
                    key: template.key.clone(),
                    title: String::new(),
                    label: template.description.clone(),
                    caller,
                    open_on_commit: None,
                },
                dest,
                &template.body,
                &answers,
                "",
                &capture_origin(),
            )
        }
        QuestionFlowKind::Roam { title, key, id } => {
            match roam_draft(&title, &key, &id, &answers, "") {
                Err(effect) => effect,
                Ok(draft) => draft.open(),
            }
        }
        QuestionFlowKind::RoamNode {
            key,
            id,
            file,
            buffer,
        } => match roam_node_draft(&key, &id, &file, buffer, &answers) {
            Err(effect) => effect,
            Ok(draft) => draft.open(),
        },
    }
}

thread_local! {
    static SCAN: std::cell::RefCell<Option<ScanState>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// OC.5b: where the capture in flight was fired from, for `%a`.
    ///
    /// **The origin is gone by the time the note is written.** Opening a
    /// question prompt (or the draft directly) focuses a synthetic buffer, so
    /// the `document` handed to a later hop is that buffer — not the file the
    /// user was reading when they pressed the chord. So the annotation is
    /// computed in `capture_open`, while the source buffer is still the
    /// current one, and read back when the draft opens.
    ///
    /// Guest-side rather than smuggled across the seam because the
    /// alternative is worse: a question prompt's only spare slot is
    /// `buffer-name`, which is shown to the user and would grow a file path
    /// neither the host nor the prompt has any use for. This is state whose
    /// lifetime is exactly one capture flow, and it lives with the flow — the
    /// `SCAN` precedent directly above, and [`PENDING_QUESTIONS`]'s.
    ///
    /// Always written by `capture_open`, including to `None`, so an abandoned
    /// capture cannot leave an annotation for the next one to pick up.
    static CAPTURE_ORIGIN: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Format `%a`: an org link back to the file and line a capture fired from.
///
/// `[[file:PATH::LINE][NAME]]` — the shape org itself writes, so following it
/// works in emacs too and the description is the basename a user recognises
/// rather than a path that wraps.
///
/// `None` for a buffer with no path: a scratch buffer, or the capture menu
/// itself. `%a` then expands to nothing, which is deliberate — a link to
/// nowhere is worse than no link, because it looks followable and is not.
fn origin_annotation(doc: &Document, line: u32) -> Option<String> {
    let path = doc.path()?;
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    // 1-based: `%a` is read by humans and followed by editors, both of which
    // count a file's first line as line 1.
    Some(format!("[[file:{path}::{}][{name}]]", line + 1))
}

/// Today, as days since the Unix epoch, from the host clock.
///
/// `SystemTime` in a wasip2 component resolves through `wasi:clocks`, which
/// the host wires for every seam. A clock that refuses (a jumped-back system
/// time is the realistic case) yields day 0 — 1970 — so every real row reads
/// as overdue. That is deliberately conspicuous: an agenda quietly anchored
/// to the wrong day looks correct and is not.
/// LOCAL, not UTC — see [`local_now_secs`]. This divided the raw UTC seconds
/// until 2026-09-05, which anchored the agenda to the UTC day.
/// CT.8: the current local instant, for `%<fmt>` and the date stamps.
///
/// Seconds rather than a day, because `%<%Y%m%d%H%M%S>` — the stamp every roam
/// template names its file with — needs the time of day as well as the date.
fn now_when() -> time_format::When {
    time_format::When {
        local_secs: local_now_secs(),
    }
}

fn today_epoch_day() -> i64 {
    epoch_day_from_local_secs(local_now_secs())
}

/// The epoch DAY a local wall-clock instant falls in.
///
/// `div_euclid`, not `/`: the local instant is UTC plus a SIGNED offset, and
/// truncating division rounds toward zero, which is the wrong direction below
/// the epoch. Pure, so the midnight boundary is testable without a clock.
fn epoch_day_from_local_secs(local_secs: i64) -> i64 {
    local_secs.div_euclid(86_400)
}

/// Now, in LOCAL wall-clock seconds since the epoch.
///
/// **The single place this plugin asks what time it is.** `wasi:clocks` is UTC
/// and a component carries no `TZ`, so the offset comes from the host
/// (`local-utc-offset-seconds`, host slice OC.4).
///
/// This exists because the correction was open-coded four times and the fourth
/// copy did not have it: `today_epoch_day` divided raw UTC seconds, so the
/// agenda anchored to the UTC day. East of Greenwich that is YESTERDAY until
/// local morning catches up with UTC — reported at GMT+5:30 as the agenda
/// opening on the 4th on the 5th — and west of it, tomorrow after the evening.
/// The three correct siblings each carried a comment warning about exactly
/// this bug while the fourth quietly had it, which is the argument for one
/// function over four careful ones.
pub(crate) fn local_now_secs() -> i64 {
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc + i64::from(host_services::local_utc_offset_seconds())
}

/// The shared body of all four promote/demote actions.
///
/// `delta` is -1 to promote, +1 to demote; `whole_subtree` decides whether the
/// rewritten span stops at the headline or runs to the end of its subtree.
///
/// Lines are read through the `document` handle ONE AT A TIME, on demand.
/// Materialising the buffer first would be simpler and would cost one
/// guest→host call per line — 10,000 of them on a 10,000-line file, every time
/// this key is pressed, which is a missed frame rather than a slow key
/// (paramount goal #1). As written, a headline op reads the handful of lines
/// between the caret and its headline, and a subtree op reads its subtree,
/// which it must read anyway to rewrite it.
///
/// Does nothing (rather than erroring) whenever there is nothing to do: the
/// cursor is in a file's preamble with no headline above it, or the shift is
/// refused at level 1.
///
/// `Effect::None` and NOT `Effect::Declined` — see `move_subtree` for the full
/// argument. In short: a declined chord is re-resolved with org's layer removed,
/// and for a multi-key sequence that runs the trailing key alone. These four
/// chords end in `h` / `l` / `H` / `L`, so declining moved the CARET instead of
/// doing nothing — invisible in a text assertion, which is why it survived
/// OM.3. `<leader>oJ`'s trailing `J` joined two lines and was caught at OM.6;
/// this is the same shape with a quieter symptom.
fn shift(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    delta: isize,
    whole_subtree: bool,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((start, _level)) = hl.enclosing(ctx.cursor.line) else {
        return vec![Effect::None];
    };
    let end = if whole_subtree {
        hl.subtree_end(start)
    } else {
        start
    };
    let Some((text, end_len)) = headline::shift_headlines(line, start, end, delta) else {
        return vec![Effect::None];
    };

    // ONE edit over the whole span — see `shift_headlines`. The range runs from
    // column 0 of the root headline to the end of the last line in the span,
    // exclusive of its newline, so the replacement never disturbs the line
    // structure around it.
    vec![Effect::ApplyEdit(
        lattice::plugin_host::types::ApplyEditPayload {
            target: ctx.buffer_id,
            edit: Edit {
                range: Range {
                    start: Position {
                        line: start,
                        byte: 0,
                    },
                    end: Position {
                        line: end,
                        byte: end_len,
                    },
                },
                kind: EditKind::Replace(text),
            },
            // Keep the caret on its own line, and clamp its column: promoting
            // `*** Deep` to `** Deep` shortens the line, and a caret parked past
            // the new end would be a visible jump on a key that only restars.
            cursor: Some(clamped_cursor(ctx, line, start, end, delta)),
        },
    )]
}

/// Where the caret lands after a shift: same line, column moved by the same
/// number of stars the line gained or lost, floored at 0.
///
/// Only headline lines within the span move, so a caret in body text stays
/// exactly where it was.
fn clamped_cursor(
    ctx: &ActionContext,
    line: impl Fn(u32) -> Option<String>,
    start: u32,
    end: u32,
    delta: isize,
) -> Position {
    let at = ctx.cursor.line;
    // One extra line read, and only when the caret is inside the rewritten
    // span — a caret in body text costs nothing.
    let moved = at >= start
        && at <= end
        && line(at)
            .as_deref()
            .and_then(headline::headline_level)
            .is_some();
    let byte = if moved {
        (ctx.cursor.byte as isize + delta).max(0) as u32
    } else {
        ctx.cursor.byte
    };
    Position {
        line: ctx.cursor.line,
        byte,
    }
}

/// One `Replace` over `[from..=to]`, with the caret placed at `cursor`.
///
/// Every OM.6 action rewrites a contiguous run of lines, so they all funnel
/// through here. The range ends at the last line's end and NOT at its newline,
/// which is what keeps a whole-subtree rewrite from eating the blank line after
/// it — the same rule `shift` follows.
/// [`replace_lines`] against a buffer id rather than an action context.
///
/// OC.7 needed it: the clock's bodies are reached from the EX-COMMAND seam as
/// well as from a chord, and the two contexts are different types carrying the
/// same two fields. Taking the id keeps one body serving both.
fn replace_lines_at(
    buffer_id: u32,
    from: u32,
    to: u32,
    to_len: u32,
    text: String,
    cursor: Position,
) -> Vec<Effect> {
    vec![Effect::ApplyEdit(
        lattice::plugin_host::types::ApplyEditPayload {
            target: buffer_id,
            edit: Edit {
                range: Range {
                    start: Position {
                        line: from,
                        byte: 0,
                    },
                    end: Position {
                        line: to,
                        byte: to_len,
                    },
                },
                kind: EditKind::Replace(text),
            },
            cursor: Some(cursor),
        },
    )]
}

fn replace_lines(
    ctx: &ActionContext,
    from: u32,
    to: u32,
    to_len: u32,
    text: String,
    cursor: Position,
) -> Vec<Effect> {
    vec![Effect::ApplyEdit(
        lattice::plugin_host::types::ApplyEditPayload {
            target: ctx.buffer_id,
            edit: Edit {
                range: Range {
                    start: Position {
                        line: from,
                        byte: 0,
                    },
                    end: Position {
                        line: to,
                        byte: to_len,
                    },
                },
                kind: EditKind::Replace(text),
            },
            cursor: Some(cursor),
        },
    )]
}

/// Read `[from..=to]` as owned lines. One boundary crossing per line, which is
/// unavoidable for a span we are about to rewrite wholesale.
fn read_lines(doc: &Document, from: u32, to: u32) -> Option<Vec<String>> {
    (from..=to).map(|i| doc.line(i)).collect()
}

/// Swap the subtree at the cursor with its previous or next SIBLING.
///
/// `<leader>oK` / `<leader>oJ`. Two subtrees trade places as one edit, so `u`
/// puts them back in one step.
///
/// Sibling, not "the adjacent headline" — see `headline::prev_sibling`. Moving
/// a level-2 subtree "up" past a level-3 headline would splice it into another
/// parent's children, which is a silent reparent, not a move.
///
/// ## Why `None` and not `Declined` when there is no sibling
///
/// `Declined` is right for `<Tab>` (OM.5): `<Tab>` has a native meaning worth
/// falling through to, so declining composes. It is WRONG here, and not
/// harmlessly so.
///
/// A declined chord is re-resolved with org's layer removed, and for a
/// multi-key sequence that ends up executing the trailing key on its own. So a
/// declined `<leader>oJ` runs vim's `J` and JOINS TWO LINES — the buffer is
/// modified by a key that was supposed to have found nothing to do. `<leader>o*`
/// would run `*` (search word under cursor), `<leader><CR>` would run `<CR>`.
/// A test caught the join; the others are the same shape.
///
/// The distinction is whether the chord is org's alone. `<Tab>` is shared, so
/// it declines. Everything behind the `<leader>o` prefix is org's, has nothing
/// underneath it, and so CONSUMES the key and does nothing.
fn move_subtree(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    up: bool,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let count = doc.line_count();
    let hl = headline::Headlines::new(tree, &line, count);
    let Some((start, level)) = hl.enclosing(ctx.cursor.line) else {
        return vec![Effect::None];
    };
    let end = hl.subtree_end(start);

    // `first` and `second` are the two spans in DOCUMENT order; the edit
    // rewrites them swapped. Naming them by position rather than by
    // "mine"/"theirs" is what lets one body serve both directions.
    let (first, first_end, second, second_end) = if up {
        let Some(prev) = hl.prev_sibling(start, level) else {
            return vec![Effect::None];
        };
        (prev, start - 1, start, end)
    } else {
        let Some(next) = hl.next_sibling(start, level) else {
            return vec![Effect::None];
        };
        (start, end, next, hl.subtree_end(next))
    };

    let (Some(head), Some(tail)) = (
        read_lines(doc, first, first_end),
        read_lines(doc, second, second_end),
    ) else {
        return vec![Effect::None];
    };
    let last_len = tail.last().map_or(0, |s| s.len()) as u32;
    let mut swapped = tail;
    swapped.extend(head);
    let text = swapped.join("\n");

    // The caret rides its own subtree. Moving up, the cursor line drops by the
    // length of the sibling that was jumped; moving down, it rises by it.
    let jumped = if up {
        start - first
    } else {
        second_end - first_end
    };
    let cursor = Position {
        line: if up {
            ctx.cursor.line - jumped
        } else {
            ctx.cursor.line + jumped
        },
        byte: ctx.cursor.byte,
    };
    replace_lines(ctx, first, second_end, last_len, text, cursor)
}

// ── OC.6: the clock ───────────────────────────────────────────────────────
//
// Two stores, and knowing which is which is the whole design.
//
// The GRAMMAR store (below) edits the buffer. It is synchronous, on the
// keystroke path, and stateless apart from one jump target. The EVENTS store
// (further down) holds the session, arms the minute wake and pushes the
// modeline segment — off the keystroke path by construction (design D6).
//
// They are separate `wasmtime::Store`s of this same component, so they have
// separate linear memories: a `thread_local` here is invisible there. The event
// bus is the only bridge, which is why `emit-event` had to start working from
// the grammar seam before any of this could be built (host slice OC.1).

thread_local! {
    /// The one piece of state the grammar store keeps: where to jump for
    /// `org-clock-goto`.
    ///
    /// It lives here rather than in the events store because `clock-goto` is a
    /// grammar action — it returns an `Effect`, and the events store cannot
    /// (`on-event` returns nothing). Design D6 puts the *session* on the events
    /// seam for a stated reason: the wake and the modeline must be off the
    /// keystroke path. A jump target is neither, so this does not contradict it.
    ///
    /// It does not survive a restart, exactly as the modeline does not (design D4).
    /// The buffer remains the durable record: after a restart `<leader>oxj` says it
    /// has nowhere to go, and clocking out on the entry still works because that is
    /// re-derived from the file.
    static CLOCK_GOTO_TARGET: std::cell::RefCell<Option<(String, u32)>> =
        const { std::cell::RefCell::new(None) };
}

/// The current local wall-clock instant.
///
/// `wasi:clocks` is UTC and a plugin's environment carries no `TZ`, so the
/// offset has to come from the host (`local-utc-offset-seconds`, host slice
/// OC.4). Without it every clock line would be wrong by the user's offset and,
/// near midnight, wrong by a day.
fn clock_now() -> clock::Now {
    clock::Now::from_local_secs(local_now_secs())
}

/// The headline text, trimmed of its stars and TODO keyword, for the modeline.
fn clock_title(text: &str) -> String {
    let rest = text.trim_start_matches('*').trim();
    let keywords = todo_keywords();
    match rest.split_once(' ') {
        Some((first, tail)) if keywords.iter().any(|k| k == first) => tail.trim().to_string(),
        _ => rest.to_string(),
    }
}

/// `<leader>oi` — start a clock on the entry at the cursor.
/// `cursor` and `buffer_id` rather than a context type, because since OC.10 the
/// action and ex-command contexts both carry exactly these two and the body
/// cares about nothing else. Naming the fields keeps it usable from either
/// surface without a conversion in between.
fn clock_in(
    cursor: Position,
    buffer_id: u32,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let lb = clock::Logbook::new(&hl);

    // Refuse rather than stack a second running clock on the same entry: org
    // treats that as an error, and silently writing one would make the drawer's
    // first line stop being the running clock — which is what makes finding it
    // a single-line look rather than a scan.
    if lb.running(cursor.line).is_some() {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: this entry already has a running clock".to_string(),
        })];
    }
    let now = clock_now();
    let Some(ins) = lb.clock_in(cursor.line, now) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: no entry here to clock into".to_string(),
        })];
    };
    let Some((headline_line, _)) = hl.enclosing(cursor.line) else {
        return vec![Effect::None];
    };
    let title = hl
        .text(headline_line)
        .map(|t| clock_title(&t))
        .unwrap_or_default();

    // Remember where to jump back to, and tell the async side to start ticking.
    if let Some(path) = doc.path() {
        note_clock_running(&path);
        CLOCK_GOTO_TARGET.with(|c| *c.borrow_mut() = Some((path, headline_line)));
    }
    host_services::emit_event(
        EV_CLOCK_STARTED,
        format!("{}\t{title}", now.epoch_minutes()).as_bytes(),
    );

    // A zero-width range at the insertion line's column 0 — an insert, not a
    // replace, so nothing that was there is touched.
    vec![Effect::ApplyEdit(
        lattice::plugin_host::types::ApplyEditPayload {
            target: buffer_id,
            edit: Edit {
                range: Range {
                    start: Position {
                        line: ins.line,
                        byte: 0,
                    },
                    end: Position {
                        line: ins.line,
                        byte: 0,
                    },
                },
                kind: EditKind::Replace(ins.text),
            },
            cursor: Some(cursor),
        },
    )]
}

/// `<leader>oxo` (close it) and `<leader>oxq` (discard it).
///
/// One body for both because they differ in exactly one way — whether the line
/// is rewritten with an end stamp or removed — and everything around that
/// (locate the entry, find the running clock, refuse when there is none, tell
/// the async side to stop) is identical. Two copies would be two chances for
/// the "tell the async side" half to be forgotten in one of them.
fn clock_stop(
    cursor: Position,
    buffer_id: u32,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    discard: bool,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let lb = clock::Logbook::new(&hl);

    // Re-derived from the buffer, never from the session (design D4) — which is
    // exactly why this works after a restart, when there is no session at all.
    let Some(running) = lb.running(cursor.line) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: no running clock on this entry".to_string(),
        })];
    };

    // OC.9: the target is KEPT, not cleared. It stops meaning "where the
    // running clock is" and starts meaning "the last entry clocked" — which is
    // what `:org-clock-resume` needs, and is also what org's own
    // `org-clock-goto` does (it jumps to the current OR last clocked entry).
    // Whether a clock is *running* is answered by the buffer, as it always was.
    host_services::emit_event(EV_CLOCK_STOPPED, &[]);
    note_clock_stopped();

    if discard {
        let (from, to) = clock::cancel_span(&lb, running);
        // Delete whole lines: the range runs from the first line's column 0 to
        // the START of the line after the last, so the newline goes with them
        // and no blank line is left behind.
        return vec![Effect::ApplyEdit(
            lattice::plugin_host::types::ApplyEditPayload {
                target: buffer_id,
                edit: Edit {
                    range: Range {
                        start: Position {
                            line: from,
                            byte: 0,
                        },
                        end: Position {
                            line: to + 1,
                            byte: 0,
                        },
                    },
                    kind: EditKind::Replace(String::new()),
                },
                cursor: Some(Position {
                    line: from,
                    byte: 0,
                }),
            },
        )];
    }

    let Some(text) = hl.text(running.line) else {
        return vec![Effect::None];
    };
    let Some(closed) = clock::close(&text, clock_now()) else {
        return vec![Effect::None];
    };
    replace_lines_at(
        buffer_id,
        running.line,
        running.line,
        text.len() as u32,
        closed,
        cursor,
    )
}

/// `:org-clock-resume` — start a clock on the last entry that was clocked.
///
/// Reuses `org-clock-goto`'s target, which is the whole reason this is cheap:
/// the grammar store already records `(path, line)` at every clock-in, so
/// "the last clocked entry" needed no new state.
///
/// Two paths, and the second is why this is not limited to the buffer you are
/// in. When the target is the CURRENT buffer it is an ordinary clock-in at that
/// line, so the change shows immediately and unsaved edits are respected. When
/// it is elsewhere the entry is reached with `read-file` for the characters and
/// ONE `WriteToFile` — but NOT `parse-file`, which this seam cannot afford; see
/// the note at the call site. `clock::Logbook` needs neither a buffer nor a
/// line accessor, so the drawer primitive works over file text unchanged.
fn clock_resume(buffer_id: u32, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let Some((path, line)) = CLOCK_GOTO_TARGET.with(|c| c.borrow().clone()) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: "org: nothing has been clocked this session".to_string(),
        })];
    };

    // The target is the buffer in front of you: the ordinary path, which also
    // means an unsaved buffer is not written behind its own back.
    if doc.path().as_deref() == Some(path.as_str()) {
        return clock_in(Position { line, byte: 0 }, buffer_id, doc, tree);
    }

    let Ok(on_disk) = host_services::read_file(&path) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: cannot read {path} to resume its clock"),
        })];
    };
    let file_lines: Vec<String> = on_disk.lines().map(str::to_string).collect();
    let count = file_lines.len() as u32;
    let accessor = |n: u32| file_lines.get(n as usize).cloned();
    // OC.9 fix: the TEXT scan, not a tree — this seam is synchronous.
    //
    // `apply-ex-command` runs on the grammar trampoline, which is the dispatch
    // thread, and `parse-file` reads the file and runs tree-sitter over it
    // host-side while the guest blocks. The epoch deadline is wall-clock, so it
    // fires, the guest traps, and the plugin is QUARANTINED — `:org-clock-resume`
    // did nothing at all, with no effect and no echo, which reads as a dead
    // command rather than a budget it blew.
    //
    // The three other `parse-file` callers (the scan seam, the roam index, the
    // find-node picker) are all async actors, where a parse is the right trade.
    // This one was the odd one out and always was.
    //
    // What it costs: `Headlines` falls back to matching `^\*+ `, so a headline
    // inside a `#+BEGIN_SRC` block would be taken for a real one. Not reachable
    // here — the target is a line the user themselves clocked into from a live
    // buffer, so a headline exists at it by construction. That is a much
    // narrower exposure than the agenda's, which is why the agenda keeps its
    // tree and this does not.
    let hl = headline::Headlines::new(None, &accessor, count);
    let lb = clock::Logbook::new(&hl);

    // The buffer is the record (D4), so "already running" is answered by the
    // file rather than by anything remembered.
    if lb.running(line).is_some() {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: that entry in {path} is already clocked in"),
        })];
    }
    let now = clock_now();
    let Some(ins) = lb.clock_in(line, now) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: no entry left at that place in {path}"),
        })];
    };
    let title = hl
        .enclosing(line)
        .and_then(|(h, _)| hl.text(h))
        .map(|t| clock_title(&t))
        .unwrap_or_default();
    note_clock_running(&path);
    host_services::emit_event(
        EV_CLOCK_STARTED,
        format!("{}\t{title}", now.epoch_minutes()).as_bytes(),
    );
    vec![write_at(path, FileAnchor::Line(ins.line), ins.text)]
}

/// `<leader>oxj` — jump to the entry the running clock is on.
///
/// Reads the grammar store's own target (see [`CLOCK_GOTO_TARGET`]), so it
/// crosses buffers and reopens a file that was closed. Nothing recorded means
/// nothing is running *in this session*; saying so beats jumping somewhere
/// plausible.
fn clock_goto() -> Vec<Effect> {
    let target = CLOCK_GOTO_TARGET.with(|c| c.borrow().clone());
    match target {
        Some((path, line)) => vec![Effect::OpenBufferAt(
            lattice::plugin_host::types::OpenBufferAtPayload {
                path: Some(path),
                position: Position { line, byte: 0 },
                force: false,
                content: None,
                activate_minor: None,
            },
        )],
        None => vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: "org: nothing has been clocked this session".to_string(),
        })],
    }
}

// ── OC.6: the events store — session, wake, modeline ──────────────────────

/// The modeline element this plugin owns. Namespaced by the host to
/// `org.clock`, so it can neither shadow a built-in nor another plugin.
const CLOCK_SEGMENT: &str = "clock";

/// OR.4b — the roam scan's progress, in the modeline.
///
/// Its own segment rather than sharing the clock's: the two are unrelated and
/// can be live at once, and a scan that overwrote a running clock would look
/// like the clock had stopped.
const ROAM_SEGMENT: &str = "roam-scan";

/// What the events store remembers between wakes. `None` when no clock is
/// running, which is also the state after a restart (design D4 — the modeline
/// is empty, the file is still right).
struct ClockSession {
    /// Minutes since the epoch, local, when the clock started.
    started: i64,
    /// The entry's headline, for the segment.
    title: String,
    /// The armed minute wake, so stopping can cancel it.
    wake: u32,
}

thread_local! {
    static SESSION: std::cell::RefCell<Option<ClockSession>> =
        const { std::cell::RefCell::new(None) };
}

/// The running segment, e.g. `◷ 0:14 Write the clocking slice`.
///
/// `◷` is U+25F7, Geometric Shapes — the BMP fallback that renders in every
/// terminal font. A Nerd Font clock replaces it when `ui.nerd_fonts=on`, at the
/// same cell width so the modeline's geometry does not shift on toggle (the
/// icon-degradation rule).
fn clock_segment_text(session: &ClockSession, now_minutes: i64) -> String {
    let icon = match get_option("ui.nerd_fonts").as_deref() {
        Some("true") | Some("on") => "\u{f017}",
        _ => "\u{25f7}",
    };
    let elapsed = clock::duration(now_minutes - session.started);
    // Trimmed, because the duration is the part that must always be readable —
    // a long headline must not push it off a narrow modeline.
    let title: String = session.title.chars().take(24).collect();
    let ellipsis = if session.title.chars().count() > 24 {
        "…"
    } else {
        ""
    };
    format!("{icon}{} {title}{ellipsis}", elapsed.trim_start())
}

/// Push the segment for the running clock, or clear it when none is running.
/// OR.4b — queue a cold scan and ring the first step.
///
/// Split from `roam_scan::begin` because the doorbell is the HOST's mechanism
/// and the queue is the guest's: `begin` walks and parks the file list, this
/// starts the chain that drains it. A scan with nothing queued rings nothing,
/// so an unconfigured roam costs one option read.
fn arm_roam_scan() {
    if roam_scan::begin() > 0 {
        host_services::emit_event(
            EV_ROAM_SCAN_STEP,
            roam_scan::generation().to_string().as_bytes(),
        );
    }
}

fn publish_clock_segment() {
    SESSION.with(|s| match s.borrow().as_ref() {
        Some(session) => {
            let text = clock_segment_text(session, clock_now().epoch_minutes());
            ui::emit_segment(CLOCK_SEGMENT, &text);
        }
        None => ui::clear_segment(CLOCK_SEGMENT),
    });
}

/// Move the subtree at the cursor into `<this file>_archive`.
///
/// `<leader>o$`, org's `C-c C-x C-a`. One `Effect::WriteToFile`, not an insert
/// plus a delete: the host inserts first and cuts ONLY if the insert landed,
/// so a target that cannot be written leaves the subtree where it is. As two
/// effects the failure modes are "the subtree exists twice" and "the subtree
/// is gone", and an effect cannot report failure to the one that follows it
/// (`cross-file-writes.md` §5).
///
/// ## Three refusals
///
/// **No enclosing headline** — the cursor is in the file's preamble. Consumes
/// (`Effect::None`) rather than declining: `<leader>o$` sits behind a
/// plugin-owned prefix with nothing underneath it, and a decline would re-run
/// the trailing `$` on its own, which in vim is "go to end of line" — a
/// cursor jump from a key that meant "archive" (OM.6).
///
/// **No file behind this buffer** — a scratch org buffer has no `_archive` to
/// derive. Echoed rather than silently no-oped, because the user pressed a key
/// that normally moves text and nothing visibly happened.
///
/// **Not granted `fs:write`** — refused at the boundary, before the effect
/// reaches the editor, and the host does the echoing. Nothing to do here; the
/// manifest is where that is answered.
fn archive_subtree(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let Some(source) = doc.path() else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: this buffer has no file, so it has no archive".to_string(),
        })];
    };
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((text, (sl, sb, el, eb))) = archive::extract_subtree(&hl, ctx.cursor.line) else {
        return vec![Effect::None];
    };

    vec![Effect::WriteToFile(WriteToFilePayload {
        path: archive::archive_path(&source),
        // Append. Org's archive file is a log, and the newest entry belonging
        // at the bottom is what makes it readable top-to-bottom later.
        anchor: lattice::plugin_host::types::FileAnchor::End,
        text,
        cut: Some(Range {
            start: Position { line: sl, byte: sb },
            end: Position { line: el, byte: eb },
        }),
        // The archive file sits BESIDE the source (`<this file>_archive`),
        // so its directory is the one the buffer is already open in.
        create_parents: false,
        // OC.9: NOT saved, matching emacs — `org-archive-subtree` leaves the
        // archive buffer modified and the user writes it. An archive moves
        // text you were just looking at, so review before it hits disk is the
        // point rather than an omission. (Capture is the opposite case: you
        // are finished with it.)
        save: false,
    })]
}

/// The second hop of `<leader>oc`: expand the template around what was typed
/// and append it to `org.capture-file`.
///
/// Reads no buffer at all — capture is the one org verb whose input is the
/// prompt rather than the text you are sitting in, which is exactly why it can
/// be fired from anywhere.
///
/// An unset `org.capture-file` ECHOES rather than guessing. Creating
/// `capture.org` in whichever directory the editor started in would scatter
/// notes somewhere the user never named and would not think to look; being
/// told to set the option once is the better trade.
/// OC.2: which template a capture is using, read fresh from the options.
///
/// Parsed on read rather than cached: `:set org.capture-templates=…` must take
/// effect on the NEXT capture, and a cache would need an `OptionChanged`
/// subscription to stay honest (the `todo-keywords` precedent, OM.7). Capture
/// is an explicit user action, so the parse is nowhere near a typing path.
///
/// `key` is the template to use. `None` means "the user did not choose", which
/// is answerable only when there is exactly one to choose from — OC.3's menu
/// is what supplies the key for a real set.
///
/// Falls back to the single `capture-file` / `capture-template` pair when
/// `capture-templates` is unset, so an existing config keeps working unchanged.
fn selected_template(
    key: Option<&str>,
) -> Result<(capture_templates::Template, Vec<Effect>), Effect> {
    let set = match capture_templates::read() {
        Ok(set) => Some(set),
        // "Unset" is not a failure — it is the OM.11 fallback path below.
        //
        // OC.11c: and `NotLoaded` is NOT Unset, which is why it is a separate
        // variant rather than a flag on this one. It falls through to the arm
        // below and refuses: a user whose templates failed to load HAS
        // configured capture, and filing their note through `capture-file`
        // because their TOML had a typo is how it ends up somewhere they
        // thought they had stopped using.
        Err(capture_templates::TemplateError::Unset) => None,
        Err(e) => {
            return Err(Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: e.message(),
            }));
        }
    };
    let Some(set) = set else {
        // The OM.11 path. A capture file that was never set is the one thing
        // capture refuses over: creating `capture.org` in whichever directory
        // the editor started in scatters notes somewhere the user never named.
        let file = option_or("capture-file", DEFAULT_CAPTURE_FILE);
        if file.trim().is_empty() {
            return Err(Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: "org: set org.capture-templates (or org.capture-file) before capturing"
                    .to_string(),
            }));
        }
        // OC.11b — **say that this is the legacy path, and where it went.**
        //
        // This fallback was silent, and silence is what made a refused
        // `org.capture-templates` cost the user a note. `:set` rejects a
        // malformed set, the option stays at its empty default, and from here
        // that is INDISTINGUISHABLE from never having configured one — so
        // capture quietly filed through `org.capture-file` while the user
        // believed they had migrated. The guest cannot tell those two apart
        // (that is OC.11c, if it is ever worth a seam); it can stop being
        // quiet about which path it took, which is what actually costs them.
        //
        // Info, not Warn: for someone who deliberately uses the simple
        // `capture-file` path nothing is wrong, and a warning on every capture
        // would train them to ignore it. It names both options so the message
        // reads as "here is what happened" rather than "you did something
        // wrong".
        //
        // Returned as a LEADING effect so it lands before the write. An echo
        // after a `WriteToFile` would overwrite the message a failed write
        // sets — the trap `:org-roam-create-node` records — and a failure is
        // the more important thing to be looking at.
        let note = Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: format!("org: no capture templates; using org.capture-file → {file}"),
        });
        return Ok((
            capture_templates::Template {
                key: String::new(),
                description: "capture".to_string(),
                target: capture_templates::Target::File { file },
                body: option_or("capture-template", DEFAULT_CAPTURE_TEMPLATE),
                // CT.1: and no table to carry a `body-file` key either — this
                // path's body IS `org.capture-template`, a plain string option.
                // `None` here is the honest answer, not a default filled in to
                // make the struct compile.
                body_file: None,
                // CT.4: likewise no `type` key, and `entry` is what this path
                // has always done — append an org entry to `org.capture-file`.
                // A `table-line` here would have nothing to name a table in.
                entry_type: capture_templates::EntryType::Entry,
                placement: capture_target::TablePlacement::End,
                // CT.8: the legacy path is org-capture's, which has no head.
                head: None,
                // The bare `org.capture-file` path has no template table to
                // carry a `clock-in` key, so it never clocks.
                clock_in: false,
                seed: None,
                chooses: None,
            },
            vec![note],
        ));
    };

    // The skips are NOT surfaced here. They ride back on `ParsedSet` and
    // OC.3's menu echoes them once, at open, which is where a missing row is
    // actually noticeable; echoing on every capture would be noise.
    //
    // A guest `logging::log` was tried and reverted: calling it makes the
    // component IMPORT `logging`, and org's multi-seam linker does not wire
    // that import — the whole component then fails to instantiate. That is the
    // fifth repeat of the TC.6 multi-seam-linker rule and it is a host fix, not
    // something to work around here (noted in the slice plan).

    // A CONFIGURED template needs no note — the user is getting the path they
    // asked for, and saying so on every capture is the noise OC.11b is careful
    // not to add.
    match key {
        Some(k) => {
            let chosen = set.by_key(k).cloned().ok_or_else(|| {
                Effect::Echo(EchoPayload {
                    level: EchoLevel::Warn,
                    text: format!("org: no capture template keyed `{k}`"),
                })
            })?;
            Ok((resolve_template_body(chosen)?, Vec::new()))
        }
        // No key and one template: there is nothing to choose. No key and
        // several: say which keys exist. OC.3 replaces this echo with the
        // menu that offers them, and the key argument stays exactly as it is.
        None if set.templates.len() == 1 => {
            Ok((resolve_template_body(set.templates[0].clone())?, Vec::new()))
        }
        None => Err(Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!(
                "org: pick a template — {}",
                set.templates
                    .iter()
                    .map(|t| format!("{} {}", t.key, t.description))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        })),
    }
}

/// CT.1: read a `body-file` template's file, so everything downstream sees a
/// `Template` whose `body` is just text.
///
/// ## Why here, and not per hop
///
/// `selected_template` is the ONE funnel every capture path goes through —
/// `capture_open` on the first hop, `capture_question_submit` on the last, and
/// the legacy `capture_submit`. Resolving at the funnel means the four existing
/// readers of `template.body` are untouched, and the file is read once per
/// capture rather than once per consumer.
///
/// It also makes OR.14's bug unrepresentable. Roam resolves its body per hop,
/// and an earlier version of that feature resolved it in `roam_draft` but not
/// in `roam_fields_menu` — so a file template showed ZERO question rows for
/// questions the other hop had just decided to ask. Here both hops call this,
/// because both hops call `selected_template`: there is no second place to
/// forget.
///
/// ## No `${…}` pass
///
/// Capture has no node, so there is nothing to interpolate from — the path gets
/// tilde expansion only. `%…` placeholders are expanded much later, by
/// `capture::expand_for_buffer`, and must NOT be touched here: `%^{…}` has to
/// still be in the text for `capture_flow::questions` to find.
fn resolve_template_body(
    mut template: capture_templates::Template,
) -> Result<capture_templates::Template, Effect> {
    let Some(path) = template.body_file.clone() else {
        return Ok(template);
    };
    let source = template_body::BodySource::File(path);
    match template_body::resolve(
        &source,
        &template.key,
        |s| s.to_string(),
        |p| host_services::read_file(p).map_err(|_| ()),
    ) {
        Ok(text) => {
            template.body = text;
            Ok(template)
        }
        // Refused, not degraded to an empty draft: a capture that silently
        // opened blank because its template file moved is how a user files a
        // note with none of the structure they expected.
        Err(why) => Err(Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: {why}"),
        })),
    }
}

/// The first hop of `<leader>oc`: resolve the template, then ask its questions
/// (if any) before opening the draft.
///
/// Resolving BEFORE anything else is what makes an unset or broken
/// configuration say so at the keystroke rather than after the user has
/// already answered a question — the one moment capture must not waste.
///
/// A bare `org-capture` with no key still works when the set holds exactly one
/// template — there is nothing to choose — which is what keeps `:org-capture`
/// and a one-template config usable without going through the menu.
fn capture_open(ctx: &ActionContext, doc: &Document) -> Vec<Effect> {
    // OC.5b: recorded HERE, because this is the last moment the buffer the user
    // fired from is still the current one. Written unconditionally — including
    // the `None` — so an abandoned capture leaves nothing behind for the next.
    let origin = origin_annotation(doc, ctx.cursor.line);
    CAPTURE_ORIGIN.with(|c| *c.borrow_mut() = origin);
    // CD.4 / OC.7d: and so is the caller — the buffer the capture returns to
    // when it ends. A plain capture writes nothing back (`on_commit: None`).
    let caller = Some(capture_drafts::Caller {
        buffer: ctx.buffer_id,
        path: doc.path(),
        at: capture_drafts::Span::at(ctx.cursor.line, ctx.cursor.byte),
        on_commit: None,
    });

    // `[key]`, or `[key, file]` for a template whose file is chosen.
    let args = arg_strings(&ctx.args);
    let key = match &ctx.args {
        Args::List(_) => args.first().cloned(),
        other => submitted_text(other),
    }
    .filter(|k| !k.is_empty());
    let (template, note) = match selected_template(key.as_deref()) {
        Ok(t) => t,
        Err(effect) => return vec![effect],
    };
    let chosen = template
        .chooses
        .is_some()
        .then(|| args.get(1).cloned())
        .flatten();
    let template = match apply_choice(template, chosen.as_deref(), doc.path()) {
        Ok(t) => t,
        // No usable file yet: the chooser opens, and runs this again with one.
        Err(effect) => return vec![effect],
    };

    // OR.17: a template that asks questions is asked them ONE AT A TIME,
    // through a chain of `Effect::OpenPrompt`s — emacs's own order and
    // mechanism. Before this a template with questions opened a FIELDS MENU
    // instead (OC.4); that stopped earning its keep once OC.7 gave capture a
    // real draft buffer to re-edit in, which was the fields menu's one
    // advantage over a plain run of prompts. See `org-capture.md` §5.
    //
    // A template with no questions is unchanged: straight to the draft. That
    // was always a UX decision rather than an omission — the common template
    // is one `%?`, typed directly into the buffer.
    let questions = capture_flow::questions(&template.body);
    if !questions.is_empty() {
        // The legacy path has no `%^{…}` questions to ask (its body comes from
        // `org.capture-template`, a plain string), so `note` is empty here in
        // practice; prepended anyway rather than dropped, because "in
        // practice" is how a message goes missing when the shape changes.
        let mut out = note;
        out.extend(start_question_flow(
            QuestionFlowKind::Capture {
                key: template.key,
                file: chosen,
            },
            questions,
            caller,
        ));
        return out;
    }

    // OC.7b: the BUFFER, not a one-line prompt. Before this the template was
    // never shown — it was expanded only at submit — so the user typed into an
    // empty minibuffer and found out what the template did afterwards.
    // OC.11b: the note goes LAST on this path, and that is the opposite of
    // where it goes in `capture_submit` — deliberately, because the two paths
    // end in different things.
    //
    // Opening the draft sets its own message (`switched to buffer #4 (no
    // file)`), so a leading note is overwritten by buffer chrome and the user
    // never sees which path their capture is on. Filing, by contrast, can FAIL
    // and say so, and that message must be the one left standing — so there
    // the note leads.
    //
    // The rule is the same in both: the last message should be the most
    // important thing that happened. Here that is the note; there it is the
    // failure.
    let dest = match CaptureDestination::of(&template) {
        Ok(dest) => dest,
        Err(effect) => return vec![effect],
    };
    let mut out = open_capture_buffer(
        DraftSpec {
            prefix: "org-capture",
            key: template.key.clone(),
            title: String::new(),
            label: template.description.clone(),
            caller,
            open_on_commit: None,
        },
        dest,
        &template.body,
        &[],
        "",
        &capture_origin(),
    );
    out.extend(note);
    out
}

/// OC.7b: open the capture BUFFER — the surface emacs has and the prompt was
/// standing in for.
///
/// Shared by both entry paths on purpose. A template with `%^{…}` questions
/// still collects them first, one prompt at a time (OR.17, emacs's order:
/// prompts, then the buffer), and a template without them comes straight
/// here; either way what appears is the same buffer with the same chords, so
/// there is one capture surface rather than two that can drift.
///
/// The major is `org-mode`, because a capture buffer IS an org buffer — it
/// wants org's grammar, motions and folding. Only the finalize/abort pair is
/// capture-specific, so it rides `org-capture-mode` as a MINOR; putting those
/// chords on the major would make `C-c C-c` file every org file you touched.
///
/// OR.11b widened this from two entry paths to four — org-capture's direct and
/// question-flow routes, and org-roam's two peers. It takes a `body` and a
/// `name` rather than a template because roam has neither a
/// `capture_templates::Template` nor a key to derive a name from, and because
/// the body it hands over has already had `${…}` expanded over the node being
/// created.
///
/// `annotation` is `%a`'s expansion, passed in rather than read from
/// [`CAPTURE_ORIGIN`] here. That is not tidiness: the origin is written by
/// `capture_open` and cleared by `taken_origin`, so reading it here would let
/// a roam note inherit the `%a` of whatever org-capture ran before it — a link
/// back to a file the user was not in when they made the note. Roam passes
/// `""`, which is what `%a` correctly means for a create that has no origin
/// buffer.
fn open_capture_buffer(
    draft: DraftSpec,
    dest: CaptureDestination,
    body: &str,
    answers: &[String],
    entered: &str,
    annotation: &str,
) -> Vec<Effect> {
    // CD.3b / design H5: the target FIRST, before anything is typed —
    // emacs's `org-capture-set-target-location` order. A target that would
    // refuse the write is reported now, and nothing opens.
    if let Err(reason) = host_services::can_write_file(&dest.target.resolved_file()) {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: capture template `{}`: {reason}", draft.key),
        })];
    }
    let (text, point) = capture::expand_for_buffer(body, entered, answers, now_when(), annotation);

    let configured = capture_drafts_dir();
    let dir = configured
        .clone()
        .unwrap_or_else(|| capture_drafts::UNSET_DRAFTS_DIR.to_string());
    let id = allocate_capture_id(&draft, &dir);
    let path = capture_drafts::draft_path(&dir, &id);
    let state = CaptureState {
        dest,
        label: draft.label,
        caller: draft.caller,
        draft: path.clone(),
        open_on_commit: draft.open_on_commit,
    };
    // Recorded BEFORE the buffer opens: `C-c C-c` finds its destination here,
    // by the draft's path, and a buffer with no state behind it could never be
    // filed.
    let stored = capture_drafts::encode(&state)
        .ok_or_else(|| "could not encode the capture's state".to_string())
        .and_then(|bytes| host_services::store_put(&capture_drafts::state_key(&id), &bytes));
    if let Err(reason) = stored {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: capture could not record its state ({reason}); nothing was opened"),
        })];
    }

    let mut out = vec![Effect::OpenBufferAt(
        lattice::plugin_host::types::OpenBufferAtPayload {
            path: Some(path),
            position: point
                .map(|(line, byte)| lattice::plugin_host::types::Position { line, byte })
                .unwrap_or(lattice::plugin_host::types::Position { line: 0, byte: 0 }),
            force: false,
            // Seeds only a file that does not exist yet — a fresh id always
            // names one — so the template never lands on a saved draft.
            content: Some(text),
            activate_minor: Some("org-capture-mode".to_string()),
        },
    )];
    if configured.is_none() {
        // After the open, whose own `[New]` echo would otherwise hide it.
        out.push(Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: this capture cannot be saved as a draft — set org.directory \
                   (or org.capture-drafts-directory)"
                .to_string(),
        }));
    }
    out
}

/// CD.4: what `open_capture_buffer` needs to name and file a capture, beside
/// its text.
struct DraftSpec {
    /// `org-capture` or `org-roam-capture`: one input to the id, so the two
    /// verbs' captures of the same key never collide.
    prefix: &'static str,
    key: String,
    /// The node title for a roam capture; empty for org-capture.
    title: String,
    label: String,
    caller: Option<capture_drafts::Caller>,
    /// CD.7: see [`CaptureState::open_on_commit`].
    open_on_commit: Option<String>,
}

thread_local! {
    /// CD.4: the id counter. Per seam — a guest `thread_local` is not shared
    /// between seams — which is why an id is also checked against the store
    /// and the disk before it is used.
    static CAPTURE_COUNTER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A capture id not in use: no store entry and no file under that name.
///
/// Bounded, and the bound is not expected to be reached — 24 bits against a
/// handful of live drafts. If it ever is, the last candidate is used and the
/// store write simply replaces a stale entry.
fn allocate_capture_id(draft: &DraftSpec, dir: &str) -> String {
    let salt = local_now_secs();
    let mut id = String::new();
    for _ in 0..64 {
        let n = CAPTURE_COUNTER.with(|c| {
            let n = c.get();
            c.set(n.wrapping_add(1));
            n
        });
        id = capture_drafts::capture_id(draft.prefix, &draft.key, &draft.title, n, salt);
        let live = host_services::store_get(&capture_drafts::state_key(&id)).is_some()
            || host_services::read_file(&capture_drafts::draft_path(dir, &id)).is_ok();
        if !live {
            break;
        }
    }
    id
}

/// CD.4: the configured drafts directory, `~` expanded — `None` when no
/// option names one.
fn capture_drafts_dir() -> Option<String> {
    // PMF.8: `org.directory` now has a default (`~/org`) that many users never
    // create. Drafts follow it only when it exists (and is writable); otherwise
    // the fallbacks apply, as they did when it was unset. Asked of the host,
    // not `std::fs` — see `roam_scan::usable_dir`.
    let directory = option_or("directory", "");
    let directory =
        if crate::roam_scan::usable_dir(&crate::roam_scan::expand_tilde(directory.trim())) {
            directory
        } else {
            String::new()
        };
    capture_drafts::drafts_dir(
        &option_or("capture-drafts-directory", ""),
        &directory,
        &option_or("capture-file", DEFAULT_CAPTURE_FILE),
    )
    .map(|d| crate::roam_scan::expand_tilde(&d))
}

/// CD.4: the capture a buffer belongs to — its id, from the draft's path, and
/// the state recorded for it. `None` for any buffer that is not a live capture.
fn capture_state_of(doc: &Document) -> Option<(String, CaptureState)> {
    let path = doc.path()?;
    let id = capture_drafts::id_from_path(&path)?;
    let bytes = host_services::store_get(&capture_drafts::state_key(&id))?;
    capture_drafts::decode(&bytes).map(|state| (id, state))
}

/// The name the host smuggles back with a prompt submit, minus its wrapping.
///
/// `None` for a prompt that carried no state — a legacy single-template capture
/// — which is distinct from an empty key and is why this is not just a trim.
fn capture_key_from_prompt_name(name: &str) -> Option<&str> {
    name.strip_prefix("*org-capture:")?.strip_suffix('*')
}

/// The smuggled state a prompt submit carries: `[typed-text, buffer-name]`
/// (OC.3a). A submit with no state is a plain `Args::String`, so the second
/// slot being absent is the ordinary case rather than an error.
fn prompt_smuggled_state(args: &Args) -> Option<String> {
    let Args::List(items) = args else {
        return None;
    };
    match items.get(1)? {
        lattice::plugin_host::types::ArgValue::String(s) => Some(s.clone()),
        lattice::plugin_host::types::ArgValue::Raw(s) => Some(s.clone()),
        _ => None,
    }
}

/// OC.5b: consume the origin recorded at `capture_open` — what the legacy
/// single-prompt `capture_submit` expands `%a` to.
///
/// Consuming rather than peeking: one origin belongs to one capture, and a note
/// filed later carrying the previous capture's `%a` would be a link that looks
/// right and points somewhere the user was not. Empty when the capture came from
/// a buffer with no path.
fn taken_origin() -> String {
    CAPTURE_ORIGIN
        .with(|c| c.borrow_mut().take())
        .unwrap_or_default()
}

/// The origin without consuming it — what the BUFFER path expands `%a` to.
///
/// Peeking rather than taking, unlike [`taken_origin`], because the buffer path
/// expands `%a` when the buffer OPENS and the capture is not over until
/// `C-c C-c`: a sequential question flow that opens the buffer after collecting
/// its answers would otherwise have consumed the origin on the way through, and
/// the same capture would lose its own `%a`. The origin is overwritten
/// unconditionally by the next `capture_open`, so nothing leaks forward to a
/// capture that has one of its own — and org-roam does not read this at all,
/// passing `""`.
fn capture_origin() -> String {
    CAPTURE_ORIGIN
        .with(|c| c.borrow().clone())
        .unwrap_or_default()
}

/// OC.5a — turn a template's target into the effect that files the note.
///
/// A `file` target appends. A `file+headline` target reads the file and inserts
/// after that headline's whole subtree; a headline that is not there appends
/// **and echoes**, because the note has already been typed and losing it is the
/// one outcome capture must never produce.
///
/// The read is a plain `std::fs::read_to_string` inside the WASI sandbox — an
/// `fs:write` grant preopens the directory with `READ | MUTATE`, so the
/// capability the write already needs is the capability this read needs too. A
/// file that cannot be read (absent, or outside the grant) resolves to an
/// append: absent is the ordinary "first capture into a new file" case, and the
/// host rejects an ungranted path at the boundary anyway with its own message.
/// Wrap a captured entry's text in a running clock, and tell org's async side.
///
/// The drawer is built INTO the text rather than edited in afterwards, because
/// capture files into another file and an `apply-edit` names a buffer id an
/// unopened file does not have. One write, and the record is correct the moment
/// it lands (design D4) — which also means a capture-clock survives immediately,
/// with no window where the entry exists and its clock does not.
///
/// `line` is where the entry starts in the target file, so `org-clock-goto` can
/// come back to it. It is the one thing here that needs a session rather than
/// the buffer.
fn clock_captured_entry(text: String, path: &str, line: u32, title: &str) -> String {
    let now = clock_now();
    note_clock_running(path);
    CLOCK_GOTO_TARGET.with(|c| *c.borrow_mut() = Some((path.to_string(), line)));
    host_services::emit_event(
        EV_CLOCK_STARTED,
        format!("{}\t{title}", now.epoch_minutes()).as_bytes(),
    );
    // After the headline, which is the entry's first line — the same place
    // `clock.rs` puts it for a fresh drawer.
    let mut lines = text.lines();
    let headline = lines.next().unwrap_or_default();
    let rest: Vec<&str> = lines.collect();
    let drawer = format!(
        ":{}:\n{}{}\n:END:",
        clock::LOGBOOK,
        clock::CLOCK,
        now.stamp()
    );
    let mut out = format!("{headline}\n{drawer}");
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(&rest.join("\n"));
    }
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The headline of a captured entry, for the modeline segment.
fn captured_title(text: &str) -> String {
    clock_title(text.lines().next().unwrap_or_default())
}

/// CT.4: the production wiring — the two host reads, and nothing else.
///
/// Split from [`capture_effects_via`] so everything BELOW the reads is
/// testable. Before this the whole function was unreachable from a test: it
/// calls `host-services.read-file` and `tree-sitter.parse-file` directly, so
/// target resolution, the clock line count, the warn messages and (from CT.4)
/// table placement were all covered only by their pure helpers, with the
/// wiring between them covered by nothing. CT.2 recorded that as a known gap;
/// `table-line` adds a second resolver over the same read, which is where the
/// gap stopped being affordable.
///
/// `read_file` is a closure rather than a value so the laziness survives: a
/// plain `file` target with no `clock-in` must not pay for a read it never
/// needed, and passing the text in eagerly would have made every ordinary
/// append capture read the file first.
fn capture_effects(dest: &CaptureDestination, text: String) -> Vec<Effect> {
    // A node capture reads the buffer it was started in when that buffer still
    // holds the node: the write lands on the buffer, so its text is the one
    // positions must be computed against. Its outline is the text outline —
    // `parse-file` would parse the disk copy, not this text.
    let open_node = match (&dest.target, dest.node_buffer) {
        (capture_templates::Target::Node { id, .. }, Some(buffer)) => {
            lattice::plugin_host::host_services::buffer_text(buffer)
                .filter(|text| text.contains(id.as_str()))
        }
        _ => None,
    };
    if let Some(open) = open_node {
        return capture_effects_via(
            dest,
            text,
            datetree::today_from_host,
            |_| Some(open.clone()),
            |_, lines| headline::outline_text(lines),
        );
    }
    capture_effects_via(
        dest,
        text,
        // CT.6: the clock is a HOST call too, and it belongs on this side of
        // the seam with the reads. A closure rather than a value so an ordinary
        // capture does not ask the host what day it is when no target needs to
        // know — the same laziness `read_file` has.
        datetree::today_from_host,
        |p| lattice::plugin_host::host_services::read_file(p).ok(),
        |p, lines| match lattice::plugin_host::tree_sitter::parse_file(p) {
            Some(snapshot) => {
                let mut out = Vec::new();
                headline::outline(&snapshot.root(), &mut out);
                out
            }
            // `none` from `parse-file` is the ordinary first-capture case (no
            // file yet) as much as it is a missing grammar, and both mean the
            // same thing here: fall back to the text outline over whatever was
            // read, which for an absent file is empty and appends.
            None => headline::outline_text(lines),
        },
    )
}

/// [`capture_effects`] over injected reads.
fn capture_effects_via(
    dest: &CaptureDestination,
    text: String,
    today: impl Fn() -> crate::roam_dailies::Date,
    read_file: impl Fn(&str) -> Option<String>,
    outline_of: impl Fn(&str, &[&str]) -> Vec<headline::Entry>,
) -> Vec<Effect> {
    // CT.2: expand `~` BEFORE anything reads this path.
    //
    // `host-services.read-file` and `tree-sitter.parse-file` do not expand a
    // tilde; `Effect::WriteToFile` does. A `~/…` `file+headline` target
    // therefore wrote to the right file and searched the WRONG one — the read
    // failed, the outline came back empty, the headline was not found, and the
    // capture silently appended at end-of-file instead of under the headline.
    // A write landing somewhere the user did not ask for, with no error: the
    // user init documented it as a constraint ("paths are ABSOLUTE rather than
    // `~/…`") rather than a bug, which is how it survived.
    //
    // Expanded once here because this is the only place the path is derived,
    // and every reader and the writer take it from here. Handing `WriteToFile`
    // an already-absolute path changes nothing — it expands what is already
    // expanded — so the two halves agree instead of disagreeing.
    //
    // `CLOCK_GOTO_TARGET` gets the expanded form too, which is what it wants:
    // it exists to reopen the clocked entry.
    let path = dest.target.resolved_file();
    // CT.3: what this target looks for inside the file, if anything.
    let seek = match &dest.target {
        capture_templates::Target::File { .. } => None,
        capture_templates::Target::FileHeadline { headline, .. } => {
            Some(CaptureSeek::Headline(headline.clone()))
        }
        capture_templates::Target::FileOlp { olp, .. } => Some(CaptureSeek::Olp(olp.clone())),
        capture_templates::Target::FileDatetree {
            olp,
            tree_type,
            sub_olp,
            ..
        } => Some(CaptureSeek::Datetree {
            olp: olp.clone(),
            tree_type: *tree_type,
            sub_olp: sub_olp.clone(),
        }),
        capture_templates::Target::Node { id, .. } => Some(CaptureSeek::Node(id.clone())),
    };
    let Some(seek) = seek else {
        // Appended at the end, so the entry starts at the file's current line
        // count. Read only when a clock is actually wanted — an ordinary capture
        // must not pay for it.
        let text = if dest.clock_in {
            let at = read_file(&path)
                .map(|s| s.lines().count() as u32)
                .unwrap_or(0);
            let title = captured_title(&text);
            clock_captured_entry(text, &path, at, &title)
        } else {
            text
        };
        return vec![write_at(path, FileAnchor::End, text)];
    };

    // OC.5a: the HOST reads it, not the guest.
    //
    // `std::fs::read_to_string` here does not read a file — it panics. A
    // grammar action runs on the host's synchronous linker so the trampoline can
    // call it on the dispatch thread, and `wasmtime-wasi`'s sync filesystem shim
    // blocks on a runtime internally, which is a panic on a thread already
    // inside one. The picker source above CAN use `std::fs` because it runs on
    // the async linker; this path cannot, and the difference is invisible until
    // it takes the plugin down.
    //
    // An `Err` is the ordinary first-capture case (the file does not exist yet)
    // as often as it is a real problem, and both resolve to the same answer
    // here: nothing to search, so append.
    let on_disk = read_file(&path).unwrap_or_default();
    // OT.8: structure from `parse-file`, characters from the read above.
    //
    // Both cross the same grant (`parse-file` makes the identical check
    // `read-file` does), so nothing becomes reachable that was not — what
    // changes is that a `* Vocabulary` line written as an example inside a
    // `#+BEGIN_SRC` block stops matching a template's `headline = "Vocabulary"`
    // and filing the note into the middle of a code block.
    //
    // `none` from `parse-file` is the ordinary first-capture case (no file yet)
    // as much as it is a missing grammar, and both mean the same thing here:
    // fall back to the text outline over whatever was read, which for an absent
    // file is empty and appends.
    let lines: Vec<&str> = on_disk.lines().collect();
    let outline = outline_of(&path, &lines);
    // The file is already read above for the target search, so the line the
    // entry lands on is known without a second read on either arm.
    let clocked = |text: String, at: u32| {
        if dest.clock_in {
            let title = captured_title(&text);
            clock_captured_entry(text, &path, at, &title)
        } else {
            text
        }
    };
    // CT.4: a `table-line` template puts a ROW into the table at the target,
    // rather than an entry after the target's subtree. The target resolution is
    // the same walk either way; what differs is the scope it produces and what
    // is done inside it.
    // CT.7: the DATETREE branch runs first, and the order is load-bearing.
    //
    // A `table-line` aimed at a datetree has to resolve the date node before
    // it can look for a table, so the generic table branch below — which
    // resolves headline/olp targets and maps a datetree to `None` — would
    // otherwise claim the capture, find nothing, and append the row at
    // end-of-file with a warn. That is what it did: the CT.7 code inside this
    // branch was unreachable for the exact case it was written for.

    // A node is looked up by its id now, at filing time, not where it was
    // when the capture started: the user may have edited the file meanwhile,
    // and a remembered line would land the text in whatever is there now.
    if let CaptureSeek::Node(id) = &seek {
        return match capture_target::find_node_in(&lines, &outline, id) {
            // The file's own node is the whole file: its end is the node's end.
            Some(capture_target::NodeSpot::File) => vec![write_at(path, FileAnchor::End, text)],
            // A headline node: after its subtree, as a child, as an entry under
            // a `file+headline` target lands.
            Some(capture_target::NodeSpot::Entry(entry)) => {
                let text = capture_target::relevel(&text, entry.level);
                vec![write_at(path, FileAnchor::Line(entry.end_line + 1), text)]
            }
            // The node left the file while the draft was open. Keep the text in
            // the file it was started in and say so: misfiled is recoverable,
            // lost is not.
            None => vec![
                write_at(path.clone(), FileAnchor::End, text),
                Effect::Echo(EchoPayload {
                    level: EchoLevel::Warn,
                    text: format!(
                        "org-roam: no {} in {path} now; appended at the end",
                        seek.describe()
                    ),
                }),
            ],
        };
    }

    if let CaptureSeek::Datetree {
        olp,
        tree_type,
        sub_olp,
    } = &seek
    {
        // The tree sits under `olp` when one is given — org's
        // `file+olp+datetree` — and at top level otherwise.
        let (scope, base_level) = if olp.is_empty() {
            ((0u32, lines.len() as u32), 0usize)
        } else {
            match capture_target::find_olp_in(&lines, &outline, olp) {
                Some(entry) => ((entry.line + 1, entry.end_line + 1), entry.level),
                None => {
                    // The path the tree is meant to live under is missing.
                    // Appending keeps the note; creating an outline path the
                    // user did not ask for would invent structure in a file
                    // they may not have opened in months.
                    return vec![
                        write_at(path.clone(), FileAnchor::End, text),
                        Effect::Echo(EchoPayload {
                            level: EchoLevel::Warn,
                            text: format!(
                                "org: no {} in {path}; appended at the end",
                                seek.describe()
                            ),
                        }),
                    ];
                }
            }
        };
        let labels = datetree::labels(today(), *tree_type);
        let spot = datetree::resolve(&lines, &outline, scope, base_level, &labels);

        // CT.7: descend from the date node into the section the template names.
        //
        // Only possible when the date node ALREADY EXISTS — a `sub-olp` names
        // sections that live inside the day's own body, and on the capture that
        // creates the day there is nothing yet to descend into. That is not a
        // failure: the body being filed IS what brings those sections into
        // being (the tracker template carries them), so the first capture of a
        // day writes the whole day and later ones descend into it.
        let sub = if spot.create.is_empty() && !sub_olp.is_empty() {
            // The day node itself, found by its own label within the tree's
            // scope — then the `sub-olp` descends from there.
            let day = capture_target::find_olp_within(
                &lines,
                &outline,
                (scope.0, spot.line),
                spot.level.saturating_sub(1),
                &labels[labels.len() - 1..],
            );
            day.and_then(|node| {
                capture_target::find_olp_within(
                    &lines,
                    &outline,
                    (node.line + 1, node.end_line),
                    node.level,
                    sub_olp,
                )
            })
        } else {
            None
        };

        // A `table-line` aimed at a section inside the day is the shape a
        // tracker needs, and the one org cannot express with any built-in
        // target. With the section found, the row goes into ITS table.
        if let Some(section) = sub {
            let (at, placed) = place_in_section(&lines, section, dest, &text);
            return vec![write_at(path, FileAnchor::Line(at), placed)];
        }

        // The section is missing. On the day's FIRST capture that is expected,
        // and a `seed` is what fills it: the seed's body becomes the day, and
        // the capture goes into the section that body brings with it — one
        // write, so the file never holds a day without its sheet.
        if !sub_olp.is_empty() && !spot.create.is_empty() {
            if let Some(seed) = dest.seed.as_deref() {
                return seeded_day(&path, &spot, seed, sub_olp, dest, &text);
            }
        }
        // Otherwise the note is kept under the date node, and says so: a row
        // there sits outside every table and needs finding.
        let section_note = (!sub_olp.is_empty()).then(|| {
            Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!(
                    "org: no `{}` under today's node in {path}; filed under the date{}",
                    sub_olp.join("/"),
                    if spot.create.is_empty() {
                        ""
                    } else {
                        " (a `seed` template can create the day first)"
                    }
                ),
            })
        });

        // CT.5: the body becomes a child of the date node, whatever level the
        // tree put it at. Without this a `*`-rooted template terminates the day,
        // the month AND the year.
        let body = capture_target::relevel(&text, spot.level);
        let mut out = String::new();
        for heading in &spot.create {
            out.push_str(heading);
            out.push('\n');
        }
        out.push_str(&body);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        let at = spot.line;
        let out = if dest.clock_in {
            let title = captured_title(&body);
            clock_captured_entry(out, &path, at, &title)
        } else {
            out
        };
        let mut effects = vec![write_at(path, FileAnchor::Line(at), out)];
        effects.extend(section_note);
        return effects;
    }

    if matches!(dest.entry_type, capture_templates::EntryType::TableLine) {
        let found = match &seek {
            CaptureSeek::Headline(headline) => capture_target::find_in(&lines, &outline, headline),
            CaptureSeek::Olp(olp) => capture_target::find_olp_in(&lines, &outline, olp),
            // CT.7 is what gives a datetree a table to aim at — a `sub-olp`
            // naming a section inside the day node. Until then a `table-line`
            // on a datetree has no table to find, and falls through to the
            // keep-the-row-and-warn path below.
            CaptureSeek::Datetree { .. } | CaptureSeek::Node(_) => None,
        };
        let Some(entry) = found else {
            // The target is missing, so there is nowhere to put a row. Append
            // the raw text and warn, as the entry path does — losing the row is
            // the one outcome capture must never produce.
            return vec![
                write_at(
                    path.clone(),
                    FileAnchor::End,
                    capture_target::table_row_text(&text),
                ),
                Effect::Echo(EchoPayload {
                    level: EchoLevel::Warn,
                    text: format!(
                        "org: no {} in {path}; appended the row at the end",
                        seek.describe()
                    ),
                }),
            ];
        };
        // The heading's BODY — org scopes a table-line search from the heading
        // to the end of its body, never into the next heading.
        let scope = (entry.line + 1, entry.end_line + 1);
        let placed = capture_target::resolve_table_in(&lines, scope, &dest.placement);
        let mut row = capture_target::table_row_text(&text);
        if !placed.create.is_empty() {
            row = format!("{}\n{row}", placed.create.join("\n"));
        }
        row.push('\n');
        return vec![write_at(path, FileAnchor::Line(placed.line), row)];
    }

    // CT.6: a datetree resolves to a node that may not exist yet, so it is not
    // a `find` — it plans creation as well as placement, and the created
    // headings are written with the body in one effect.
    let found = match &seek {
        CaptureSeek::Headline(headline) => capture_target::find_in(&lines, &outline, headline),
        CaptureSeek::Olp(olp) => capture_target::find_olp_in(&lines, &outline, olp),
        // Handled above; a datetree or a node never reaches the entry/table
        // paths.
        CaptureSeek::Datetree { .. } | CaptureSeek::Node(_) => None,
    };
    // CT.5: an `entry` becomes a CHILD of the headline it files under, which
    // means its own headings shift to fit. Only when a target was actually
    // found — an append has no parent to be a child of, so the body keeps the
    // levels the user wrote.
    let text = match found {
        Some(entry) => capture_target::relevel(&text, entry.level),
        None => text,
    };
    let insertion = capture_target::after_subtree(found);
    match insertion {
        capture_target::Insertion::AtLine(line) => {
            let text = clocked(text, line);
            vec![write_at(path, FileAnchor::Line(line), text)]
        }
        // Warn, not Info: the note did not go where the user's config says it
        // should, and a silent append is how someone loses track of where their
        // captures are landing.
        capture_target::Insertion::Append => vec![
            write_at(
                path.clone(),
                FileAnchor::End,
                clocked(text, lines.len() as u32),
            ),
            Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!("org: no {} in {path}; appended at the end", seek.describe()),
            }),
        ],
    }
}

/// Where a capture goes inside a `sub-olp` section, as (line, text).
///
/// A `table-line` joins the section's first table — created if the section
/// has none — and an `entry` files after the section's subtree as its child.
fn place_in_section(
    lines: &[&str],
    section: &headline::Entry,
    dest: &CaptureDestination,
    text: &str,
) -> (u32, String) {
    if matches!(dest.entry_type, capture_templates::EntryType::TableLine) {
        let placed = capture_target::resolve_table_in(
            lines,
            (section.line + 1, section.end_line + 1),
            &dest.placement,
        );
        let mut row = capture_target::table_row_text(text);
        if !placed.create.is_empty() {
            row = format!("{}\n{row}", placed.create.join("\n"));
        }
        row.push('\n');
        return (placed.line, row);
    }
    // An `entry` files after that section's subtree.
    (
        section.end_line + 1,
        capture_target::relevel(text, section.level),
    )
}

/// Today's node, created from `seed`, with the capture already placed in the
/// `sub_olp` section the seed brings — written as one block at `spot.line`.
///
/// The placement runs over the block itself, with the same resolvers a
/// capture into an existing day uses, so a seeded day and a later capture
/// agree on where a row goes. A seed without the section still files both
/// — the day and the note under it — and warns, because the seed is the
/// user's template and the note is what they just typed.
fn seeded_day(
    path: &str,
    spot: &datetree::DatetreeSpot,
    seed: &str,
    sub_olp: &[String],
    dest: &CaptureDestination,
    text: &str,
) -> Vec<Effect> {
    let mut block: Vec<String> = spot.create.clone();
    let day_line = block.len().saturating_sub(1) as u32;
    block.extend(
        capture_target::relevel(seed, spot.level)
            .lines()
            .map(str::to_string),
    );
    let lines: Vec<&str> = block.iter().map(String::as_str).collect();
    let outline = headline::outline_text(&lines);
    let section = capture_target::find_olp_within(
        &lines,
        &outline,
        (day_line + 1, lines.len() as u32),
        spot.level,
        sub_olp,
    );
    let (at, placed, note) = match section {
        Some(section) => {
            let (at, placed) = place_in_section(&lines, section, dest, text);
            (at, placed, None)
        }
        None => (
            lines.len() as u32,
            capture_target::relevel(text, spot.level),
            Some(Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!(
                    "org: the seed has no `{}`; filed under today's node in {path}",
                    sub_olp.join("/")
                ),
            })),
        ),
    };
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i as u32 == at {
            push_line(&mut out, &placed);
        }
        out.push_str(line);
        out.push('\n');
    }
    if at as usize >= lines.len() {
        push_line(&mut out, &placed);
    }
    let mut effects = vec![write_at(path.to_string(), FileAnchor::Line(spot.line), out)];
    effects.extend(note);
    effects
}

/// Append `text`, ending it with a newline if it lacks one.
fn push_line(out: &mut String, text: &str) {
    out.push_str(text);
    if !text.ends_with('\n') {
        out.push('\n');
    }
}

/// CT.3: what a capture target looks for inside its file.
///
/// A `File` target looks for nothing and never reaches here — it appends, which
/// is not a failure and gets no warn.
enum CaptureSeek {
    Headline(String),
    Olp(Vec<String>),
    /// CT.6: today's date node, created if absent. `olp` is the path the TREE
    /// sits under (org's `file+olp+datetree`), empty for a top-level tree.
    Datetree {
        olp: Vec<String>,
        tree_type: capture_templates::TreeTypeAlias,
        /// CT.7: a path BELOW the date node — where a tracker's own sections
        /// live. Empty means the date node itself.
        sub_olp: Vec<String>,
    },
    /// The org-roam node carrying this `:ID:`.
    Node(String),
}

impl CaptureSeek {
    /// How the warn names what it could not find.
    ///
    /// The olp arm quotes the WHOLE path rather than the segment that broke the
    /// chain. Naming just the missing segment reads as though a headline called
    /// `Inbox` is absent, when the file may well have one somewhere else and
    /// the actual problem is that it is not under `Work` — which is the
    /// distinction `file+olp` exists to make.
    fn describe(&self) -> String {
        match self {
            CaptureSeek::Headline(h) => format!("headline `{h}`"),
            CaptureSeek::Olp(olp) => format!("outline path `{}`", olp.join("/")),
            // Unreachable in practice: a datetree CREATES what it cannot find,
            // so it never reports a missing target. Spelled out rather than
            // `unreachable!()` because a panic on a capture path would cost the
            // user the note they just typed.
            CaptureSeek::Datetree { olp, .. } if olp.is_empty() => "date tree".to_string(),
            CaptureSeek::Datetree { olp, .. } => {
                format!("date tree under `{}`", olp.join("/"))
            }
            CaptureSeek::Node(id) => format!("node `{id}`"),
        }
    }
}

/// One capture write. Nothing is being MOVED, so nothing is cut — capture is
/// the one of org's three cross-file writes that only adds.
fn write_at(path: String, anchor: FileAnchor, text: String) -> Effect {
    Effect::WriteToFile(WriteToFilePayload {
        path,
        anchor,
        text,
        cut: None,
        // A capture target is a path the USER typed into a template, which is
        // exactly the case the host's refusal exists for: a typo must not
        // silently build a tree.
        create_parents: false,
        // OC.9 — **the one site in org that asks.** `C-c C-c` is a COMMIT:
        // the buffer is dismissed on finalize, so a target left modified is
        // one the user cannot see and will be asked about at `:q` without
        // knowing why. Emacs agrees by default — `org-capture-finalize` runs
        // `(unless (org-capture-get :no-save) (save-buffer))`.
        //
        // It is also what makes a captured TODO visible to `gr`: the agenda
        // scan reads files from disk, so an unsaved capture cannot appear in
        // a refresh however correct the buffer is.
        //
        // Archive and refile below deliberately do NOT ask — see each.
        save: true,
    })
}

/// OC.7b — `C-c C-c`: file what the capture buffer holds.
///
/// The buffer's WHOLE text is the entry. Not the template re-expanded, and not
/// what a prompt collected: the point of the buffer surface is that the user
/// may have rewritten any of it, so the only honest source is what is on
/// screen when they finalize.
///
/// The action makes **no** host call that changes anything. It returns, in
/// order: the write, returning to the caller, the cleanup command, and last
/// the form's `done`, after which lattice's `form-mode` closes the draft by
/// id. The host stops a batch at a write that does not land, and an outcome
/// in a stopped batch never landed, so a failed filing leaves the draft on
/// screen with its file and its store entry intact — emacs's finalize, where
/// a failed `save-buffer` unwinds the rest. Cleanup is a separate command for
/// the same reason: a host call made here would run before the write was even
/// attempted.
///
/// Anything that ends without filing reports no outcome, which `form-mode`
/// reads as "keep the form and its text".
fn capture_finalize(buffer: u32, doc: &Document) -> Vec<Effect> {
    let Some((id, state)) = capture_state_of(doc) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: no capture in progress".to_string(),
        })];
    };
    let text = document_text(doc);
    if text.trim().is_empty() {
        return capture_discard(buffer, &id, &state, "org: nothing captured");
    }
    let mut effects = capture_effects(&state.dest, text);
    // Every path through `capture_effects` files something; if one ever does
    // not, the draft stays rather than closing over unfiled text.
    if !effects.iter().any(|e| matches!(e, Effect::WriteToFile(_))) {
        return effects;
    }
    // CD.6: the link, into the caller — after the write, so a filing that
    // fails writes no link to a note that does not exist.
    let (write_back, closed) = match &state.caller {
        Some(caller) => match &caller.on_commit {
            Some(link) => write_back(caller, link),
            None => (Vec::new(), None),
        },
        None => (Vec::new(), None),
    };
    effects.extend(write_back);
    if let Some(caller) = &state.caller {
        effects.push(Effect::FocusBuffer(caller.buffer));
    }
    effects.push(Effect::InvokeCommand(
        lattice::plugin_host::types::CommandRef {
            id: "org-capture-cleanup".to_string(),
            args: Args::String(id.clone()),
        },
    ));
    // CD.7: no caller — show what was filed (org-roam's `find-file`).
    if state.caller.is_none() {
        if let Some(path) = &state.open_on_commit {
            effects.push(Effect::OpenBufferAt(
                lattice::plugin_host::types::OpenBufferAtPayload {
                    path: Some(path.clone()),
                    position: Position { line: 0, byte: 0 },
                    force: false,
                    content: None,
                    activate_minor: None,
                },
            ));
        }
    }
    // Last, so nothing the close or the cleanup says hides it.
    effects.extend(closed);
    effects.extend(orphaned_links_warning(buffer, &id));
    effects.push(Effect::Form(FormOutcome::Done));
    effects
}

/// CD.6: replace `caller.at` with `link` in the caller's buffer, clamped to
/// what that buffer holds now.
///
/// Returns the edit, or — when the caller has closed — no edit and a warning
/// that carries the link, so it can still be pasted by hand. The note itself
/// is filed either way; only the link has nowhere to go.
fn write_back(caller: &capture_drafts::Caller, link: &str) -> (Vec<Effect>, Option<Effect>) {
    let clamp = |line, byte| host_services::clamp_position(caller.buffer, Position { line, byte });
    let at = caller.at;
    match (
        clamp(at.start_line, at.start_byte),
        clamp(at.end_line, at.end_byte),
    ) {
        (Some(start), Some(end)) => (
            vec![Effect::ApplyEdit(
                lattice::plugin_host::types::ApplyEditPayload {
                    target: caller.buffer,
                    edit: Edit {
                        range: Range { start, end },
                        kind: EditKind::Replace(link.to_string()),
                    },
                    cursor: None,
                },
            )],
            None,
        ),
        _ => {
            let place = caller
                .path
                .clone()
                .unwrap_or_else(|| "the buffer it was started from".to_string());
            (
                Vec::new(),
                Some(Effect::Echo(EchoPayload {
                    level: EchoLevel::Warn,
                    text: format!(
                        "org-roam: note filed, but {place} is closed; link not inserted: {link}"
                    ),
                })),
            )
        }
    }
}

/// CD.6: open the insert picker, recording where it was opened from.
///
/// A failed record is not a reason to refuse the picker: choosing an existing
/// node never needs it, and a create falls back to the buffer it runs in.
fn roam_insert_open(origin: capture_drafts::Caller, query: Option<String>) -> Vec<Effect> {
    let recorded = capture_drafts::encode(&origin)
        .ok_or_else(|| "could not encode".to_string())
        .and_then(|bytes| host_services::store_put(capture_drafts::PENDING_ORIGIN, &bytes));
    // Said after the open, so the picker does not hide it.
    let warning = recorded.err().map(|reason| {
        Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org-roam: a new note's link will go to the cursor ({reason})"),
        })
    });
    let mut effects = vec![Effect::OpenPicker(
        lattice::plugin_host::types::OpenPickerPayload {
            source: roam_insert::INSERT_NODE_PICKER.to_string(),
            args: Vec::new(),
            root: None,
            // PC.11: org opens every one of its pickers to ACT — the accept
            // routes through the source's own outcome. Nothing here is waiting
            // for a value, which is what `none` says.
            fill_action: None,
            query,
        },
    )];
    effects.extend(warning);
    effects
}

/// CD.6 — `C-c n i` in Visual: search for the selected text, and let the link
/// replace it.
fn roam_insert_region(ctx: &ActionContext, doc: &Document) -> Vec<Effect> {
    let origin = |at| capture_drafts::Caller {
        buffer: ctx.buffer_id,
        path: doc.path(),
        at,
        on_commit: None,
    };
    let Some(sel) = ctx.selection else {
        return roam_insert_open(
            origin(capture_drafts::Span::at(ctx.cursor.line, ctx.cursor.byte)),
            None,
        );
    };
    // Visual includes the character under its end; an edit range does not.
    let end_byte = doc
        .line(sel.end.line)
        .map(|l| capture_drafts::past_char(&l, sel.end.byte))
        .unwrap_or(sel.end.byte);
    let end = Position {
        line: sel.end.line,
        byte: end_byte,
    };
    let text = doc
        .get_text_range(Range {
            start: sel.start,
            end,
        })
        .unwrap_or_default();
    let query = capture_drafts::region_query(&text);
    roam_insert_open(
        origin(capture_drafts::Span {
            start_line: sel.start.line,
            start_byte: sel.start.byte,
            end_line: end.line,
            end_byte: end.byte,
        }),
        (!query.is_empty()).then_some(query),
    )
}

/// CD.6: the origin the insert picker recorded, taken — `None` when there is
/// none, as when `:org-roam-create-and-insert` is typed rather than reached
/// from the picker.
fn take_pending_origin() -> Option<capture_drafts::Caller> {
    let bytes = host_services::store_get(capture_drafts::PENDING_ORIGIN)?;
    let _ = host_services::store_delete(capture_drafts::PENDING_ORIGIN);
    capture_drafts::decode(&bytes)
}

/// CD.6: what a create parked for node `id`, left in place.
fn peek_pending(id: &str) -> Option<capture_drafts::Pending> {
    let bytes = host_services::store_get(&capture_drafts::pending_caller_key(id))?;
    capture_drafts::decode(&bytes)
}

/// CD.6: what a create parked for node `id`, taken.
fn claim_pending(id: &str) -> Option<capture_drafts::Pending> {
    let found = peek_pending(id);
    let _ = host_services::store_delete(&capture_drafts::pending_caller_key(id));
    found
}

/// CD.6 / CD.7: park `pending` for the draft of node `id`, after clearing
/// what abandoned creates left behind.
///
/// Any entry still parked belongs to a create abandoned at the chooser or a
/// question — `<Esc>` there tells the guest nothing. Only one create runs its
/// chooser at a time, so clearing them here is safe, and it keeps the store
/// from collecting them.
fn park_pending(id: &str, pending: &capture_drafts::Pending) -> Result<(), String> {
    for key in host_services::store_keys(capture_drafts::PENDING_CALLER_PREFIX) {
        let _ = host_services::store_delete(&key);
    }
    let bytes = capture_drafts::encode(pending).ok_or_else(|| "could not encode".to_string())?;
    host_services::store_put(&capture_drafts::pending_caller_key(id), &bytes)
}

/// `org-capture-menu`'s effect: the top menu, or with a group's key as its
/// argument, that group's sub-menu. A group row fires this, and so can another
/// plugin's menu that wants to open a group directly.
///
/// A group with `choose` gets its file here, where the buffer is still known:
/// the second argument if it is a file in the folder (a choice made in the
/// picker, or carried down from a parent group), else the guess. The menu
/// builder only shows what it is handed.
fn capture_menu_open(args: &Args, buffer_path: Option<String>) -> Effect {
    let args = arg_strings(args);
    let Some(group) = args
        .first()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
    else {
        return Effect::OpenTransient(lattice::plugin_host::types::OpenTransientPayload {
            source: CAPTURE_TRANSIENT.to_string(),
            args: Args::None,
        });
    };
    let mut payload = vec![ORG_TRANSIENT_CAPTURE_GROUP.to_string(), group.clone()];
    // A set that does not read opens the menu anyway: the builder reads it
    // again and reports why.
    if let Some(dir) = capture_templates::read()
        .ok()
        .and_then(|set| set.choose_dir(&group).map(str::to_string))
    {
        let folder = chooser::folder(&dir);
        let picked = match args
            .get(1)
            .filter(|f| chooser::is_choice(&folder, f.as_str()))
        {
            Some(file) => Some((file.clone(), chooser::Source::Chosen)),
            None => chooser::guess(
                &folder,
                buffer_path.as_deref(),
                running_clock_file().as_deref(),
            ),
        };
        if let Some((file, source)) = picked {
            payload.push(file);
            payload.push(source.as_str().to_string());
        }
    }
    Effect::OpenTransient(lattice::plugin_host::types::OpenTransientPayload {
        source: CAPTURE_TRANSIENT.to_string(),
        args: Args::List(
            payload
                .into_iter()
                .map(lattice::plugin_host::types::ArgValue::String)
                .collect(),
        ),
    })
}

/// `args` as a list of strings.
fn string_args<'a>(items: impl IntoIterator<Item = &'a str>) -> Args {
    Args::List(
        items
            .into_iter()
            .map(|s| lattice::plugin_host::types::ArgValue::String(s.to_string()))
            .collect(),
    )
}

/// Every string an `args` carries, in order: one for a string, each string or
/// raw item for a list, none otherwise.
fn arg_strings(args: &Args) -> Vec<String> {
    match args {
        Args::String(s) => vec![s.clone()],
        Args::List(items) => items
            .iter()
            .filter_map(|v| match v {
                lattice::plugin_host::types::ArgValue::String(s)
                | lattice::plugin_host::types::ArgValue::Raw(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `org-choose-file`'s effect: the picker over `args[0]`, which runs
/// `args[1]` with the rest of `args` and the picked path.
///
/// The guess is computed here, where the buffer is known, and goes first in
/// the picker so accepting at once takes it. The picker's own args are
/// `[folder, guess, command, args…]`, an encoding private to this file.
fn choose_file_open(args: &[String], buffer_path: Option<String>) -> Effect {
    if args.len() < 2 || args[0].trim().is_empty() || args[1].trim().is_empty() {
        return Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org-choose-file: give a folder and the command to run with the file".to_string(),
        });
    }
    let guess = chooser::guess(
        &chooser::folder(&args[0]),
        buffer_path.as_deref(),
        running_clock_file().as_deref(),
    )
    .map(|(path, _)| path)
    .unwrap_or_default();
    let mut picker_args = vec![args[0].clone(), guess];
    picker_args.extend(args[1..].iter().cloned());
    Effect::OpenPicker(lattice::plugin_host::types::OpenPickerPayload {
        source: CHOOSE_FILE_PICKER.to_string(),
        args: picker_args,
        root: None,
        fill_action: None,
        query: None,
    })
}

/// The running clock's file, if a clock is running.
fn running_clock_file() -> Option<String> {
    host_services::store_get(CLOCK_RUNNING_FILE)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|p| !p.is_empty())
}

/// Record that a clock started in `path`. A failed write only loses the
/// chooser's clock guess, and the menu shows when there is no guess, so it is
/// not worth failing the clock over.
fn note_clock_running(path: &str) {
    let _ = host_services::store_put(CLOCK_RUNNING_FILE, path.as_bytes());
}

/// Record that no clock is running.
fn note_clock_stopped() {
    let _ = host_services::store_delete(CLOCK_RUNNING_FILE);
}

/// Put a chosen file into a template whose file is chosen from a folder.
///
/// `Err` carries the effect to run instead: the chooser, when there is no
/// usable choice. A template that chooses nothing is returned as it is.
fn apply_choice(
    template: capture_templates::Template,
    chosen: Option<&str>,
    buffer_path: Option<String>,
) -> Result<capture_templates::Template, Effect> {
    let Some(dir) = template.chooses.clone() else {
        return Ok(template);
    };
    let folder = chooser::folder(&dir);
    match chosen.filter(|f| chooser::is_choice(&folder, f)) {
        Some(file) => {
            let mut template = template;
            template.target = template.target.with_file(file.to_string());
            Ok(template)
        }
        None => Err(choose_file_open(
            &[dir, "org-capture".to_string(), template.key.clone()],
            buffer_path,
        )),
    }
}

/// The roam template chooser for `title`, carrying `id` when a caller is
/// parked under it.
fn roam_chooser(title: &str, id: Option<&str>) -> Effect {
    Effect::OpenTransient(lattice::plugin_host::types::OpenTransientPayload {
        source: CAPTURE_TRANSIENT.to_string(),
        args: Args::List(
            [Some(ORG_TRANSIENT_ROAM), Some(title), id]
                .into_iter()
                .flatten()
                .map(|s| lattice::plugin_host::types::ArgValue::String(s.to_string()))
                .collect(),
        ),
    })
}

/// CD.7 — a roam create with templates: the chooser, and — when it was started
/// inside a capture draft — a caller that returns there and a reference back
/// to it.
///
/// "Inside a capture" is the buffer being a live capture (its path names one
/// and the store has its state), not carried state. From anywhere else there
/// is no caller, and filing shows the new note.
fn roam_create_from_capture(ctx: &ExCommandContext, doc: &Document, title: &str) -> Vec<Effect> {
    let Some((_, parent)) = capture_state_of(doc) else {
        return vec![roam_chooser(title, None)];
    };
    let id = match host_services::new_uuid() {
        Ok(id) => id,
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    let lines: Vec<String> = (0..doc.line_count()).filter_map(|n| doc.line(n)).collect();
    let reference = capture_drafts::origin_reference(
        lines.iter().map(String::as_str),
        &parent.dest.target.resolved_file(),
        parent.label.trim_start_matches("roam: "),
    );
    let pending = capture_drafts::Pending {
        caller: capture_drafts::Caller {
            buffer: ctx.buffer_id,
            path: doc.path(),
            at: capture_drafts::Span::at(ctx.cursor.line, ctx.cursor.byte),
            on_commit: None,
        },
        reference: Some(reference),
    };
    if let Err(reason) = park_pending(&id, &pending) {
        return roam_warn(&format!(
            "org-roam: cannot record the capture this note comes from ({reason}); nothing was created"
        ));
    }
    vec![roam_chooser(title, Some(&id))]
}

/// CD.6 — the insert picker's create row.
fn roam_create_and_insert(ctx: &ExCommandContext, doc: &Document) -> Vec<Effect> {
    let title = match &ctx.args {
        Args::String(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => return roam_warn("org-roam: a new note needs a title"),
    };
    let Some(dir) = roam_scan::roam_directory() else {
        return roam_warn("org-roam: set `org.roam-directory` first");
    };
    // Where the link goes. The picker recorded it; a typed command has only
    // the buffer it runs in.
    let origin = take_pending_origin().unwrap_or_else(|| capture_drafts::Caller {
        buffer: ctx.buffer_id,
        path: doc.path(),
        at: capture_drafts::Span::at(ctx.cursor.line, ctx.cursor.byte),
        on_commit: None,
    });
    let templates = match roam_templates::read() {
        Ok(_) => true,
        Err(capture_templates::TemplateError::Unset) => false,
        Err(e) => return roam_warn(&e.message_for(capture_templates::TemplateList::Roam)),
    };
    let id = match host_services::new_uuid() {
        Ok(id) => id,
        // Refuses rather than degrades, for `:org-roam-create-node`'s reason:
        // the id is written into a file and outlives the session, and an empty
        // one is worse than no note.
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    let link = format!("[[id:{id}][{title}]]");

    if !templates {
        // OR.7c, unchanged but for the region: write the stub, then the link.
        //
        // **Two effects, and the order is the safe one.** The write runs first
        // and the link second, so the failure mode is a note with nothing
        // pointing at it rather than a link pointing at nothing. An orphan note
        // is findable by `C-c n f`; a broken `id:` link looks exactly like a
        // working one until someone presses `<CR>` on it.
        let mut effects = vec![Effect::WriteToFile(WriteToFilePayload {
            path: roam_new_note_path(&dir, &title),
            anchor: lattice::plugin_host::types::FileAnchor::End,
            text: roam_find::new_node_text(&id, &title),
            cut: None,
            // The roam directory is the user's own configured path; a missing
            // one is worth saying, not papering over.
            create_parents: false,
            // SAVED, unlike `:org-roam-create-node`'s: nothing is opened, so an
            // unsaved buffer would be a file nobody is looking at, and the index
            // could not see it either.
            save: true,
        })];
        let (edit, closed) = write_back(&origin, &link);
        effects.extend(edit);
        effects.extend(closed);
        return effects;
    }

    // CD.7: no back-reference — the forward link is this verb's one link.
    let pending = capture_drafts::Pending {
        caller: capture_drafts::Caller {
            on_commit: Some(link),
            ..origin
        },
        reference: None,
    };
    if let Err(reason) = park_pending(&id, &pending) {
        // Refused: a create that could not remember where its link goes would
        // file a note and silently link nothing.
        return roam_warn(&format!(
            "org-roam: cannot record where the link goes ({reason}); nothing was created"
        ));
    }
    vec![roam_chooser(&title, Some(&id))]
}

/// `C-c C-k`: throw the capture away. The form's discard cleanup, run by
/// `form-mode` before it closes the draft.
///
/// Nothing is filed and nothing is written back. A buffer that is not a live
/// capture has nothing to forget, and closes all the same.
fn capture_abort(buffer: u32, doc: &Document) -> Vec<Effect> {
    match capture_state_of(doc) {
        Some((id, state)) => capture_discard(buffer, &id, &state, "org: capture aborted"),
        None => vec![Effect::Declined],
    }
}

/// Forget a capture and return to its caller; `form-mode` closes the draft.
///
/// The host calls run directly here — unlike commit, discard has no write for
/// them to wait for.
fn capture_discard(buffer: u32, id: &str, state: &CaptureState, message: &str) -> Vec<Effect> {
    let mut effects = capture_forget(id, state);
    if let Some(caller) = &state.caller {
        effects.push(Effect::FocusBuffer(caller.buffer));
    }
    effects.push(Effect::Echo(EchoPayload {
        level: EchoLevel::Info,
        text: message.to_string(),
    }));
    // After the info line, so the warning is what stays on screen.
    effects.extend(orphaned_links_warning(buffer, id));
    effects.push(Effect::Form(FormOutcome::Done));
    effects
}

/// CD.8: the captures still waiting to write a link into `buffer`, which is
/// about to close.
///
/// Read from the store each time rather than kept as a child list on the
/// parent: a list is bookkeeping that a discard, a crash or a hand-deleted
/// draft leaves stale, and the store is already the record of what is open.
/// The children still file their notes; each will say its link had nowhere
/// to go.
fn orphaned_links_warning(buffer: u32, own_id: &str) -> Option<Effect> {
    let waiting = host_services::store_keys(capture_drafts::STATE_PREFIX)
        .into_iter()
        .filter(|key| key.strip_prefix(capture_drafts::STATE_PREFIX) != Some(own_id))
        .filter_map(|key| capture_drafts::decode::<CaptureState>(&host_services::store_get(&key)?))
        .filter(|child| {
            child
                .caller
                .as_ref()
                .is_some_and(|c| c.buffer == buffer && c.on_commit.is_some())
        })
        .count();
    (waiting > 0).then(|| {
        Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: match waiting {
                1 => {
                    "org: a capture started from this one can no longer insert its link".to_string()
                }
                n => format!(
                    "org: {n} captures started from this one can no longer insert their links"
                ),
            },
        })
    })
}

/// CD.4: delete a capture's state and its draft file. Returns an echo for each
/// that failed — a draft left behind is worth saying, not worth refusing over.
///
/// A draft under [`capture_drafts::UNSET_DRAFTS_DIR`] was never saveable, so it
/// is not on disk and there is no grant to ask about it.
fn capture_forget(id: &str, state: &CaptureState) -> Vec<Effect> {
    let mut problems = Vec::new();
    if let Err(e) = host_services::store_delete(&capture_drafts::state_key(id)) {
        problems.push(format!("its state could not be removed ({e})"));
    }
    if !capture_drafts::is_under(&state.draft, capture_drafts::UNSET_DRAFTS_DIR) {
        if let Err(e) = host_services::delete_file(&state.draft) {
            problems.push(format!("{} could not be deleted ({e})", state.draft));
        }
    }
    problems
        .into_iter()
        .map(|p| {
            Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!("org: capture {id}: {p}"),
            })
        })
        .collect()
}

/// CD.5 — `<leader>oC`: open the drafts picker, or say there is nothing to
/// resume. An empty picker would look broken; a sentence does not.
fn capture_drafts_open() -> Vec<Effect> {
    if host_services::store_keys(capture_drafts::STATE_PREFIX).is_empty() {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: "org: no capture drafts".to_string(),
        })];
    }
    vec![Effect::OpenPicker(
        lattice::plugin_host::types::OpenPickerPayload {
            source: capture_drafts::DRAFTS_PICKER.to_string(),
            args: Vec::new(),
            root: None,
            fill_action: None,
            query: None,
        },
    )]
}

/// CD.5 — the drafts picker's rows: one per capture in the store, labelled with
/// the template and the draft's current first line.
///
/// The first line is read from the FILE now rather than stored, so the row
/// says what the draft says today. A draft never saved has no file and reads
/// "(not saved)" — still resumable while its buffer is open.
fn capture_draft_rows() -> Vec<(
    lattice::plugin_host::types::RawCandidate,
    lattice::plugin_host::types::RoutingPayload,
)> {
    host_services::store_keys(capture_drafts::STATE_PREFIX)
        .into_iter()
        .filter_map(|key| {
            let id = key.strip_prefix(capture_drafts::STATE_PREFIX)?.to_string();
            let state: CaptureState = capture_drafts::decode(&host_services::store_get(&key)?)?;
            let text = host_services::read_file(&state.draft).ok();
            let display = capture_drafts::row_label(&state.label, text.as_deref());
            Some((
                lattice::plugin_host::types::RawCandidate {
                    insert_text: None,
                    text: display.clone(),
                    display,
                    source: Some(capture_drafts::DRAFTS_PICKER.to_string()),
                    kind: lattice::plugin_host::types::CandidateKind::Plain,
                    data: lattice::plugin_host::types::CandidateData::Plain,
                    annotations: vec![lattice::plugin_host::types::Annotation::Custom(
                        lattice::plugin_host::types::AnnotationCustom {
                            text: id.clone(),
                            slot: "completion.annotation.kind".to_string(),
                        },
                    )],
                    display_spans: Vec::new(),
                },
                lattice::plugin_host::types::RoutingPayload::InvokeCommand(
                    lattice::plugin_host::types::CommandRef {
                        id: "org-capture-resume".to_string(),
                        args: Args::String(id),
                    },
                ),
            ))
        })
        .collect()
}

/// CD.5 — `org-capture-resume <id>`: open the draft with `org-capture-mode`,
/// so `C-c C-c` files it. Opening the file any other way gives a plain org
/// buffer with no capture chords (design §7).
fn capture_resume(ctx: &ActionContext) -> Vec<Effect> {
    let Some(id) = submitted_text(&ctx.args).filter(|id| capture_drafts::is_capture_id(id)) else {
        return vec![Effect::None];
    };
    let Some(state) = host_services::store_get(&capture_drafts::state_key(&id))
        .and_then(|bytes| capture_drafts::decode::<CaptureState>(&bytes))
    else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: capture {id} is no longer in progress"),
        })];
    };
    vec![Effect::OpenBufferAt(
        lattice::plugin_host::types::OpenBufferAtPayload {
            path: Some(state.draft),
            position: lattice::plugin_host::types::Position { line: 0, byte: 0 },
            force: false,
            // Never seed: a saved draft keeps what was typed, and an open one
            // is simply shown.
            content: None,
            activate_minor: Some("org-capture-mode".to_string()),
        },
    )]
}

/// CD.4 — `org-capture-cleanup <id>`: what a commit runs after its write
/// landed. Not meant to be typed; only a commit's `invoke-command` reaches it.
fn capture_cleanup(ctx: &ActionContext) -> Vec<Effect> {
    let Some(id) = submitted_text(&ctx.args).filter(|id| capture_drafts::is_capture_id(id)) else {
        return vec![Effect::None];
    };
    let Some(state) = host_services::store_get(&capture_drafts::state_key(&id))
        .and_then(|bytes| capture_drafts::decode::<CaptureState>(&bytes))
    else {
        // Already gone — a retried commit, or a discard from elsewhere.
        return vec![Effect::None];
    };
    capture_forget(&id, &state)
}

/// Every line of `doc`, rejoined, with trailing blank lines trimmed to one
/// newline.
///
/// The `document` resource deliberately has no "give me everything" call —
/// bulk text is not supposed to cross casually — but a capture buffer IS the
/// payload, and it is one short entry.
///
/// The trim is not tidiness. A template with no `%?` gets its caret placed on
/// a fresh line at the end (`expand_for_buffer`), so filing verbatim would
/// write that blank line into the user's org file, and every capture through
/// such a template would leave one behind. Leading structure is untouched —
/// only the tail, and only down to a single terminating newline.
fn document_text(doc: &Document) -> String {
    let n = doc.line_count();
    let mut out = String::new();
    for i in 0..n {
        if let Some(l) = doc.line(i) {
            out.push_str(&l);
        }
        out.push('\n');
    }
    let trimmed = out.trim_end_matches(['\n', '\r']);
    if trimmed.is_empty() {
        return String::new();
    }
    format!("{trimmed}\n")
}

fn capture_submit(ctx: &ActionContext) -> Vec<Effect> {
    let Some(entered) = submitted_text(&ctx.args) else {
        return vec![Effect::None];
    };
    // The key the first hop chose, carried out on `buffer-name` and handed
    // back by the host (OC.3a). Re-RESOLVED rather than carried whole, so a
    // `:set org.capture-templates=…` between the two hops takes effect — which
    // is the behaviour the option promises.
    let key = prompt_smuggled_state(&ctx.args);
    let key = key.as_deref().and_then(capture_key_from_prompt_name);
    let (template, note) = match selected_template(key) {
        Ok(t) => t,
        Err(effect) => return vec![effect],
    };
    let text = capture::expand(&template.body, &entered, now_when(), &taken_origin());
    // OC.11b: BEFORE the write, so a failed `WriteToFile`'s message is the one
    // left on screen. An echo after it would overwrite exactly the thing the
    // user needs to see — the trap `:org-roam-create-node` records.
    let dest = match CaptureDestination::of(&template) {
        Ok(dest) => dest,
        Err(effect) => return vec![effect],
    };
    let mut out = note;
    out.extend(capture_effects(&dest, text));
    out
}

/// The second hop of `<leader>or`: file the subtree at the cursor into the
/// target the picker chose.
///
/// The target arrives in `ctx.args` as the token `refile::encode` produced,
/// having crossed the boundary twice — out with the candidate, back with the
/// accept — so it is decoded as untrusted input rather than trusted because
/// this plugin emitted it. A malformed one refuses; refiling a subtree
/// somewhere nobody chose is worse than refiling it nowhere.
///
/// Same single `write-to-file` as archive, and for the same reason: the cut
/// runs only if the insert landed.
///
/// **The caret does not follow the subtree.** Org's refile leaves you where
/// you were, and the target file may not even be open. Jumping would turn a
/// filing action into a navigation one.
fn refile_to(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let Some(token) = submitted_text(&ctx.args) else {
        return vec![Effect::None];
    };
    let Some(refile::Decoded {
        path,
        before_line,
        level,
    }) = refile::decode(&token)
    else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: refile target could not be read".to_string(),
        })];
    };
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((text, (sl, sb, el, eb))) = archive::extract_subtree(&hl, ctx.cursor.line) else {
        return vec![Effect::None];
    };
    // A child of the target, as org files it: capture's rule, so the two
    // cannot disagree about where a subtree lands.
    let text = capture_target::relevel(&text, level);

    vec![Effect::WriteToFile(WriteToFilePayload {
        path,
        anchor: match before_line {
            Some(line) => FileAnchor::Line(line),
            None => FileAnchor::End,
        },
        text,
        cut: Some(Range {
            start: Position { line: sl, byte: sb },
            end: Position { line: el, byte: eb },
        }),
        // A refile target is an existing headline in an existing file —
        // the picker only offers what it walked.
        create_parents: false,
        // OC.9: NOT saved, for archive's reason and emacs's — `org-refile`
        // leaves its target modified too.
        save: false,
    })]
}

/// Insert a new sibling headline after the subtree at the cursor, and put the
/// caret on it ready to type.
///
/// `<leader><CR>`, org's `M-RET`.
///
/// **After the subtree, not after the headline line.** Both readings exist in
/// the wild (emacs's `org-insert-heading` vs `org-insert-heading-respect-content`
/// on `C-RET`), and the difference only shows on a headline that HAS children:
/// inserting immediately below the headline line puts the new sibling in front
/// of its own children, which reparents every one of them under it. That is a
/// silent restructure from a key that means "new heading", and this plugin
/// already refuses that class of surprise — `restar` declines a level-0 promote
/// for the same reason. Respect-content is the non-destructive reading.
///
/// Declines in a file's preamble: with no enclosing headline there is no level
/// to inherit, and guessing level 1 would make `<leader><CR>` mean something
/// different depending on where the cursor happens to be.
/// What the cursor is on, for the gestures that mean different things over
/// different structure.
///
/// OS.5 adds no variants; it adds a second verb over the same three.
enum AtPoint {
    CheckboxItem(list::Item),
    ListItem(list::Item),
    /// `(start line, level)` of the enclosing headline.
    Headline(u32, usize),
}

/// Which of the three the cursor is in, innermost first.
///
/// A list item wins over the headline that owns it — `<M-CR>` inside a list
/// means "another item", not "another heading", and the headline is always also
/// an answer, so asking it first would make the list arms unreachable.
///
/// `enclosing_item`, not `item_at`: acting from a continuation line is acting on
/// the item it belongs to. That is the whole reason the model distinguishes the
/// two.
fn at_point(doc: &Document, tree: Option<&TreeSnapshot>, line: u32) -> Option<AtPoint> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    if let Some(item) = lists.enclosing_item(line) {
        return Some(if item.checkbox.is_some() {
            AtPoint::CheckboxItem(item)
        } else {
            AtPoint::ListItem(item)
        });
    }
    let hl = headline::Headlines::new(tree, &l, doc.line_count());
    hl.enclosing(line)
        .map(|(start, level)| AtPoint::Headline(start, level))
}

/// Insert a sibling list item after the one at point, renumbering in the SAME
/// edit.
///
/// One edit rather than two because `u` must undo what felt like one keystroke.
/// The insert lands after `item_end` — the item's continuation lines and its
/// nested children included — for the reason the headline arm respects content:
/// dropping a sibling between a parent and its children reparents them, which is
/// a silent restructure from a key that means "new item".
///
/// The new box — when `with_box`, i.e. when `<M-S-CR>` asked for one — is
/// always empty. Copying `[X]` from the item above would tick a task nobody has
/// done.
fn meta_return_list(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    item: &list::Item,
    with_box: bool,
) -> Vec<Effect> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    let end = lists.item_end(item.line);
    // The whole list, because renumbering restarts each level at 1 across the
    // span it is given: handing it only the tail would renumber that tail from 1.
    let (ls, le) = lists.list_span(item.line).unwrap_or((item.line, end));
    let to = le.max(end);

    let bullet = match item.bullet {
        list::Bullet::Ordered { n, delim } => list::Bullet::Ordered { n: n + 1, delim },
        other => other,
    };
    // OS.5: the CALLER decides, because the box belongs to the CHORD, not to
    // the item under the cursor — `<M-CR>` never passes one, `<M-S-CR>` always
    // does. Either way a new box starts empty.
    let box_text = if with_box { "[ ] " } else { "" };
    let new_line = format!("{}{} {box_text}", " ".repeat(item.indent), bullet.render());
    let insert_at = end + 1;

    // The buffer as it will be. Renumbering must be computed against the text
    // AFTER the insert or the new item is not counted, and the line numbers
    // below it have all shifted by one.
    let after = |n: u32| -> Option<String> {
        match n.cmp(&insert_at) {
            std::cmp::Ordering::Less => doc.line(n),
            std::cmp::Ordering::Equal => Some(new_line.clone()),
            std::cmp::Ordering::Greater => doc.line(n - 1),
        }
    };
    // `None` for the tree DELIBERATELY: the snapshot describes the buffer before
    // the insert, so every line number in it is off by one past `insert_at`.
    // Renumbering needs only indent structure, which the fallback answers.
    let shifted = list::Lists::new(None, &after, doc.line_count() + 1);
    let changes = list::renumber(&shifted, (ls, to + 1));

    let mut out: Vec<String> = Vec::new();
    for n in ls..=(to + 1) {
        let Some(base) = after(n) else { break };
        let text = changes
            .iter()
            .find(|(i, _)| *i == n)
            .map(|(_, t)| t.clone())
            .unwrap_or(base);
        out.push(text);
    }

    let Some(last) = doc.line(to) else {
        return vec![Effect::None];
    };
    let cursor = Position {
        line: insert_at,
        byte: new_line.len() as u32,
    };
    replace_lines(ctx, ls, to, last.len() as u32, out.join("\n"), cursor)
}

fn meta_return(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    match at_point(doc, tree, ctx.cursor.line) {
        // NEVER a box, whichever kind of item is under the cursor. Emacs's
        // `org-meta-return` calls `org-insert-item` interactively, so the
        // `checkbox` argument is the prefix arg — nil — and
        // `org-list-insert-item` builds the bullet from `(and checkbox "[ ]")`.
        // The box tracks the CHORD, not the item.
        //
        // This used to pass the item's own shape, making `<M-CR>` and
        // `<M-S-CR>` "same kind" and "other kind". That symmetry is tidier than
        // org and wrong: on a checkbox list — where org users press this most —
        // it made `<M-CR>` do `<M-S-CR>`'s job and `<M-S-CR>` undo it.
        Some(AtPoint::CheckboxItem(item)) | Some(AtPoint::ListItem(item)) => {
            meta_return_list(ctx, doc, tree, &item, false)
        }
        Some(AtPoint::Headline(start, level)) => {
            meta_return_headline(ctx, doc, tree, start, level, None)
        }
        None => vec![Effect::None],
    }
}

/// `<M-S-CR>` — the variant of [`meta_return`]: the one that carries a state.
///
/// On an item you always get a checkbox, on a headline a TODO heading seeded
/// with the first configured keyword. Emacs's `org-insert-todo-heading` is one
/// command for both — `(org-insert-item 'checkbox)` first, falling through to
/// the heading path only when point is not in a list — which is why one action
/// serves all three arms rather than three actions serving one each. Its
/// docstring states the item half outright: "When called at a plain list item,
/// insert a new item with an unchecked check box."
///
/// An arm table, not a copy: every body here is [`meta_return`]'s, called with
/// one argument flipped.
fn insert_todo_heading(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    match at_point(doc, tree, ctx.cursor.line) {
        // ALWAYS a box, whichever kind of item is under the cursor — the
        // mirror of `meta_return`'s never. The box is the chord's meaning, so a
        // checkbox item begets another one rather than losing its box; the new
        // one is empty regardless, because copying `[X]` would tick a task
        // nobody has done.
        Some(AtPoint::CheckboxItem(item)) | Some(AtPoint::ListItem(item)) => {
            meta_return_list(ctx, doc, tree, &item, true)
        }
        Some(AtPoint::Headline(start, level)) => {
            meta_return_headline(ctx, doc, tree, start, level, Some(&first_todo_keyword()))
        }
        None => vec![Effect::None],
    }
}

/// `<leader>o-` / `<C-c>-` — cycle the bullets of the list at point.
///
/// The WHOLE list, not one item: a list with mixed bullets is not something org
/// produces, and cycling a single item would create one. `list::cycle_bullets`
/// carries the rule; this is the edit around it.
fn cycle_list_bullet(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    let Some(item) = lists.enclosing_item(ctx.cursor.line) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "not in a list".to_string(),
        })];
    };
    let Some(changes) = list::cycle_bullets(&lists, item.line) else {
        return vec![Effect::None];
    };
    let lo = changes.iter().map(|(n, _)| *n).min().unwrap_or(item.line);
    let hi = changes.iter().map(|(n, _)| *n).max().unwrap_or(item.line);
    let body: Vec<String> = (lo..=hi)
        .map(|n| {
            changes
                .iter()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .or_else(|| doc.line(n))
                .unwrap_or_default()
        })
        .collect();
    let Some(last) = doc.line(hi) else {
        return vec![Effect::None];
    };
    replace_lines(ctx, lo, hi, last.len() as u32, body.join("\n"), ctx.cursor)
}

/// `<leader>o_` — turn the line at point into a list item, or back into prose.
///
/// Un-itemising a checkbox item DROPS ITS BOX, so every cookie counting it is
/// wrong the instant the line changes. They are rewritten in the SAME edit --
/// the rule the toggle already follows, and the reason one `u` restores both.
fn toggle_item(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let at = ctx.cursor.line;
    let line = |n: u32| doc.line(n);
    let Some(text) = doc.line(at) else {
        return vec![Effect::None];
    };
    let Some(toggled) = list::toggle_item(&text) else {
        return vec![Effect::None];
    };

    // Ancestors are read BEFORE the edit -- afterwards the line may no longer be
    // an item, and the locator would not find the parents whose cookies it just
    // invalidated.
    let cb = checkbox::Checkboxes::new(tree, &line, doc.line_count());
    let parents = cb.ancestors(at);

    let mut rewritten: Vec<(u32, String)> = vec![(at, toggled)];
    for parent in parents {
        let Some(above) = line(parent.line()) else {
            continue;
        };
        // State from the buffer AS IT WILL BE, so the cookie counts the line's
        // new shape rather than the one it is replacing.
        let after = |n: u32| -> Option<String> {
            rewritten
                .iter()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .or_else(|| line(n))
        };
        let (done, total) = checkbox::tally_lines(&cb.child_item_lines(parent), after);
        if let Some(updated) = checkbox::update_cookie(&above, done, total) {
            if updated != above {
                rewritten.push((parent.line(), updated));
            }
        }
    }

    let top = rewritten.iter().map(|(i, _)| *i).min().unwrap_or(at);
    let body: Vec<String> = (top..=at)
        .map(|i| {
            rewritten
                .iter()
                .find(|(j, _)| *j == i)
                .map(|(_, t)| t.clone())
                .or_else(|| line(i))
                .unwrap_or_default()
        })
        .collect();
    let Some(last) = doc.line(at) else {
        return vec![Effect::None];
    };
    replace_lines(ctx, top, at, last.len() as u32, body.join("\n"), ctx.cursor)
}

/// `<C-t>` / `<C-d>` in Insert — restructure what is at point, or get out of the
/// way.
///
/// **The only org chords that decline**, and only over PROSE. Every other org
/// binding consumes its key because org owns the gesture; these two are SHARED
/// — vim's own shiftwidth indent lives underneath them, the `<C-a>` / `<C-x>`
/// argument moved into Insert mode. Over a paragraph, indentation is what the
/// user meant, so org returns `Effect::Declined` and the builtin runs.
///
/// **A HEADLINE is not prose, and declining over one CORRUPTS the buffer.** A
/// headline's level is its leading stars and its indentation is meaningless;
/// org does not indent headlines at all (`org-indent-mode` aligns them
/// visually, without touching the text). But a headline must begin at column 0,
/// so letting vim's indent run turns `* One` into `    * One` — which is no
/// longer a headline, and which [`list::parse_bullet`] then reads as a `Star`
/// list item, because an indented `*` IS a bullet. One keystroke silently
/// converts an outline node into a list item.
///
/// Measured, not reasoned: before this arm existed, `<C-t>` on `* One` produced
/// `"    * One"`. The test that was supposed to cover it asserted only that the
/// line did not start with `**`, which `"    * One"` satisfies — so the
/// corruption passed a green test. `ctrl_t_on_a_headline_demotes_it` and
/// `ctrl_t_never_indents_a_headline` replace it.
///
/// So on a headline these promote and demote, exactly as `<M-Left>` /
/// `<M-Right>` do — the headline alone, not the subtree, matching those keys'
/// unshifted meaning.
///
/// Declining is safe HERE and is not safe for `<leader>oh` and its peers, which
/// return `Effect::None` instead. A declined chord is re-resolved with org's
/// layer removed, and for a MULTI-KEY sequence that runs the trailing key alone
/// — `<leader>oh` would move the caret. `<C-t>` is a single key, so there is no
/// trailing key to leak.
///
/// Neither body is new: the item arm is OS.6's `meta_shift_item`, the headline
/// arm is `shift`, which `<leader>oh` / `ol` have always called.
fn insert_indent(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    delta: isize,
) -> Vec<Effect> {
    match at_point(doc, tree, ctx.cursor.line) {
        Some(AtPoint::CheckboxItem(item)) | Some(AtPoint::ListItem(item)) => {
            meta_shift_item(ctx, doc, tree, &item, delta, false)
        }
        // ONLY when the caret is on the headline LINE. `at_point`'s headline
        // arm answers for anything inside the subtree — which is right for
        // `<leader>oh`, whose documented meaning is "promote the headline I am
        // under" — but here it would make `<C-t>` in a paragraph promote the
        // heading above it instead of indenting the paragraph. Body prose is
        // prose.
        Some(AtPoint::Headline(start, _)) if start == ctx.cursor.line => {
            shift(ctx, doc, tree, delta, false)
        }
        // Prose, headline body included: indentation is what the user meant.
        _ => vec![Effect::Declined],
    }
}

/// `<M-Up>` / `<M-Down>` — move a subtree or a list item past its sibling.
///
/// On a headline this calls the existing [`move_subtree`], the body
/// `<leader>oK` / `oJ` already call. On a list item it swaps with the adjacent
/// SIBLING, carrying continuation lines and children.
///
/// The refusal that matters: a move stops at the sibling chain rather than
/// splicing the item into a neighbouring list (§5.6.6). At either end there is
/// no sibling to swap with, and the item stays put with an echo saying so.
fn meta_move(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    delta: isize,
) -> Vec<Effect> {
    match at_point(doc, tree, ctx.cursor.line) {
        Some(AtPoint::CheckboxItem(item)) | Some(AtPoint::ListItem(item)) => {
            meta_move_item(ctx, doc, tree, &item, delta)
        }
        Some(AtPoint::Headline(..)) => move_subtree(ctx, doc, tree, delta < 0),
        None => vec![Effect::None],
    }
}

fn meta_move_item(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    item: &list::Item,
    delta: isize,
) -> Vec<Effect> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    let (Some(moved), Some((from, to))) = (
        list::move_item(&lists, item.line, delta),
        list::move_span(&lists, item.line, delta),
    ) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: if delta < 0 {
                "already the first item in this list".to_string()
            } else {
                "already the last item in this list".to_string()
            },
        })];
    };

    // Where the item ended up. Down: past the block that was below it. Up: it
    // now starts where its previous sibling did. The caret must follow, or a
    // second `<M-Down>` would move whatever line the cursor was left sitting on.
    let moved_lines: Vec<&str> = moved.lines().collect();
    let new_line = if delta < 0 {
        from
    } else {
        let next_height = moved_lines.len() as u32 - (lists.item_end(item.line) - item.line + 1);
        item.line + next_height
    };

    // Renumbering is positional: `1. a` / `2. b` swapped is `1. b` / `2. a`,
    // not `2. b` / `1. a`. The numbers belong to the POSITIONS, not the items,
    // so the whole list is recounted after the swap.
    let (ls, le) = lists.list_span(item.line).unwrap_or((from, to));
    let swapped = |n: u32| -> Option<String> {
        if n >= from && n <= to {
            moved_lines.get((n - from) as usize).map(|t| t.to_string())
        } else {
            doc.line(n)
        }
    };
    // `tree: None` — the snapshot describes the buffer BEFORE the swap.
    let after = list::Lists::new(None, &swapped, doc.line_count());
    let renumbered = list::renumber(&after, (ls, le));

    let span_lo = ls.min(from);
    let span_hi = le.max(to);
    let mut out: Vec<String> = Vec::new();
    for n in span_lo..=span_hi {
        let Some(base) = swapped(n) else { break };
        out.push(
            renumbered
                .iter()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .unwrap_or(base),
        );
    }
    let Some(last) = doc.line(span_hi) else {
        return vec![Effect::None];
    };
    let cursor = Position {
        line: new_line,
        byte: ctx.cursor.byte,
    };
    replace_lines(
        ctx,
        span_lo,
        span_hi,
        last.len() as u32,
        out.join("\n"),
        cursor,
    )
}

/// Append `exit-visual` when the verb ran over a REGION.
///
/// Vim's convention, and the UX rule that follows it: an operator applied to a
/// selection returns to Normal. Leaving Visual up would point a live selection
/// at lines the edit has just rewritten, so the next keystroke would act on a
/// region that no longer describes what the user highlighted — and `u`, which
/// is lowercase-selection in Visual, would not even be undo.
///
/// Point-scoped firings are untouched: there is no selection to leave.
fn leaving_visual(ctx: &ActionContext, mut effects: Vec<Effect>) -> Vec<Effect> {
    if ctx.selection.is_some() && !matches!(effects.as_slice(), [Effect::None]) {
        effects.push(Effect::AppAction(AppEffect::ExitVisual));
    }
    effects
}

/// The line range a Visual/Select region covers, or `None` outside one.
///
/// OS.2 carries `ctx.selection` across the WIT boundary; before it, a plugin
/// action reached from a Visual chord saw strictly less than the same action
/// reached natively.
///
/// `None` is not an error state — it is the point-scoped path. Every verb below
/// collapses to "the thing at the cursor" when there is no region, so Normal
/// mode is the same code with a one-line range rather than a special case.
fn region_lines(ctx: &ActionContext) -> Option<(u32, u32)> {
    let sel = ctx.selection?;
    let (lo, hi) = if sel.start.line <= sel.end.line {
        (sel.start.line, sel.end.line)
    } else {
        (sel.end.line, sel.start.line)
    };
    Some((lo, hi))
}

/// The meta-arrows: one gesture carrying two verbs, chosen by what is at point.
///
/// On a headline this IS promote/demote — it calls [`shift`], the same body
/// `<leader>oh` / `ol` / `oH` / `oL` call, so there is exactly one promote
/// implementation and nothing to drift. On a list item it is outdent/indent.
/// They are the same operation on two structures, which is why org spells them
/// with one key, and why the refusals differ: a level-1 subtree refuses to
/// promote, a column-zero item refuses to outdent, and each says so in its own
/// terms.
///
/// `whole` selects the wider unit on both sides — subtree for a headline,
/// item-plus-children for a list item. That is the same split `<leader>ol` and
/// `<leader>oL` already make.
fn meta_shift(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    delta: isize,
    whole: bool,
) -> Vec<Effect> {
    let at = ctx.cursor.line;
    // OS.10: a region shifts every item it touches, uniformly and
    // all-or-nothing. A single line falls through to the point-scoped path
    // below — the region wrapper is not a special case, it is the general one.
    if let Some((lo, hi)) = region_lines(ctx) {
        if lo != hi {
            return meta_shift_region(ctx, doc, tree, (lo, hi), delta);
        }
    }
    match at_point(doc, tree, at) {
        Some(AtPoint::CheckboxItem(item)) | Some(AtPoint::ListItem(item)) => {
            meta_shift_item(ctx, doc, tree, &item, delta, whole)
        }
        // The existing body, unchanged and not copied.
        Some(AtPoint::Headline(..)) => shift(ctx, doc, tree, delta, whole),
        None => vec![Effect::None],
    }
}

/// Shift every item a region touches, in ONE edit.
///
/// All-or-nothing, and the echo names why: a partially-applied region is not a
/// state one `u` gets you out of, and applying to the items that happened to be
/// movable is the surprise §5.6.6 exists to prevent.
fn meta_shift_region(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    range: (u32, u32),
    delta: isize,
) -> Vec<Effect> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    let Some(changes) = list::shift_region(&lists, range, delta) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: if delta < 0 {
                "an item in the region is already at the outermost level".to_string()
            } else {
                "no list items in the region".to_string()
            },
        })];
    };
    let (lo, hi) = range;
    let body: Vec<String> = (lo..=hi)
        .map(|n| {
            changes
                .iter()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .or_else(|| doc.line(n))
                .unwrap_or_default()
        })
        .collect();
    let Some(last) = doc.line(hi) else {
        return vec![Effect::None];
    };
    replace_lines(ctx, lo, hi, last.len() as u32, body.join("\n"), ctx.cursor)
}

/// Re-indent the item at point, renumbering the list in the SAME edit.
///
/// The refusal is an echo, not silence: "nothing happened" is
/// indistinguishable from an unbound key, and this key IS bound.
fn meta_shift_item(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    item: &list::Item,
    delta: isize,
    with_children: bool,
) -> Vec<Effect> {
    let l = |n: u32| doc.line(n);
    let lists = list::Lists::new(tree, &l, doc.line_count());
    let Some(changes) = list::shift_item(&lists, item.line, delta, with_children) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: if delta < 0 {
                "already at the outermost level".to_string()
            } else {
                "no item above to nest under".to_string()
            },
        })];
    };

    // The whole list, because renumbering restarts each level at 1 across the
    // span it is given, and an indent MOVES an item between levels -- both the
    // level it left and the one it joined have to be recounted.
    let (ls, le) = lists
        .list_span(item.line)
        .unwrap_or((item.line, lists.item_end(item.line)));
    let shifted = |n: u32| -> Option<String> {
        changes
            .iter()
            .find(|(i, _)| *i == n)
            .map(|(_, t)| t.clone())
            .or_else(|| doc.line(n))
    };
    // `None` for the tree: the snapshot describes the buffer BEFORE the shift,
    // and an item that just changed level is exactly what renumbering must see
    // in its new place. Indent structure is all this needs.
    let after = list::Lists::new(None, &shifted, doc.line_count());
    let renumbered = list::renumber(&after, (ls, le));

    let mut out: Vec<String> = Vec::new();
    for n in ls..=le {
        let Some(base) = shifted(n) else { break };
        out.push(
            renumbered
                .iter()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .unwrap_or(base),
        );
    }
    let Some(last) = doc.line(le) else {
        return vec![Effect::None];
    };
    // The caret rides the item: its line is unchanged, but its column moved
    // with the indent, and leaving it behind would put it inside the bullet.
    let moved = changes
        .iter()
        .find(|(i, _)| *i == item.line)
        .map(|(_, t)| list::indent_of_public(t))
        .unwrap_or(item.indent);
    let cursor = Position {
        line: item.line,
        byte: (ctx.cursor.byte as i64 + moved as i64 - item.indent as i64).max(0) as u32,
    };
    replace_lines(ctx, ls, le, last.len() as u32, out.join("\n"), cursor)
}

/// `<leader>oi` — a heading one level DEEPER, after the existing children.
///
/// Respect-content for the same reason [`meta_return`] has it: inserting
/// immediately below the headline line would put the new child in front of its
/// own siblings. "Deeper" must not mean "in front of the nest".
///
/// Declines outside a headline. A subheading of a list item is meaningless, and
/// guessing a level from one would turn a shopping list into an outline. No
/// modifier gesture, because emacs gives it none either.
fn insert_subheading(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((start, level)) = hl.enclosing(ctx.cursor.line) else {
        return vec![Effect::None];
    };
    meta_return_headline(ctx, doc, tree, start, level + 1, None)
}

fn meta_return_headline(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    start: u32,
    level: usize,
    keyword: Option<&str>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    // `start` / `level` come from `at_point`, which already resolved the
    // enclosing headline to decide this arm. Re-deriving them here would be a
    // second answer to a question already asked.
    let end = hl.subtree_end(start);
    let Some(last) = doc.line(end) else {
        return vec![Effect::None];
    };
    let stars = "*".repeat(level);
    // OS.5: `<M-S-CR>` seeds the first configured keyword, `<M-CR>` seeds
    // nothing. The trailing space belongs to the prefix either way, so the
    // caret lands where the title starts rather than on top of it.
    let prefix = match keyword {
        Some(kw) => format!("{stars} {kw} "),
        None => format!("{stars} "),
    };
    // A zero-width range at the end of the subtree's last line: the newline is
    // part of the INSERTED text, so the line above keeps its own.
    let cursor = Position {
        line: end + 1,
        byte: prefix.len() as u32,
    };
    replace_lines(
        ctx,
        end,
        end,
        last.len() as u32,
        format!("{last}\n{prefix}"),
        cursor,
    )
}

/// Turn the line at the cursor into a headline, or a headline back into text.
///
/// `<leader>o*`, org's `org-toggle-heading`. The new headline takes the level of
/// the headline it lands under, so a body line under `** Two` becomes a `**`
/// sibling rather than a top-level heading — promoting a note out of its section
/// is not what the key means. With no enclosing headline it becomes level 1.
///
/// Declines on a blank line: there is nothing to promote and no stars to strip.
fn toggle_heading(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let at = ctx.cursor.line;
    let Some(text) = doc.line(at) else {
        return vec![Effect::None];
    };
    let level = hl.enclosing(at).map_or(1, |(_, lvl)| lvl);
    let Some(new) = headline::toggle_heading(&text, level) else {
        return vec![Effect::None];
    };
    // Clamp: stripping stars shortens the line, and a caret parked past the new
    // end would jump visibly on a key that only re-marks one line.
    let cursor = Position {
        line: at,
        byte: ctx.cursor.byte.min(new.len() as u32),
    };
    replace_lines(ctx, at, at, text.len() as u32, new, cursor)
}

/// Rewrite the enclosing headline's line through `f`.
///
/// Every `org-todo-mode` action is "find the headline I am under, change one
/// field, put the line back", so they share this. Note it operates on the
/// ENCLOSING headline, not the cursor's line: `<leader>ot` from inside a
/// subtree's body marks that subtree's headline, which is what org does and
/// what makes the key usable without navigating first.
/// HB.2 — cycle the keyword, routing a landing on a done state through the
/// repeat path.
///
/// `cycle_keyword` answers a LINE, not a keyword, so the target is read back
/// out of the line it produced. That is deliberate rather than lazy: the
/// cycling rules (sequence order, wrap, the `|` split) live in one place, and
/// re-deriving "what does NEXT cycle to" here would be a second copy to drift.
fn cycle_keyword_repeating(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    forward: bool,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((start, _)) = hl.enclosing(ctx.cursor.line) else {
        return vec![Effect::None];
    };
    let keywords = todo_keywords();
    let Some(head) = doc.line(start) else {
        return vec![Effect::None];
    };
    let Some(cycled) = todo::cycle_keyword(&head, &keywords, forward) else {
        return vec![Effect::None];
    };
    let want = todo::parse(&cycled, &keywords)
        .and_then(|h| h.keyword.map(|k| k.to_string()))
        .unwrap_or_default();
    set_keyword_repeating(ctx, doc, tree, &want)
}

/// HB.2 — set the headline's keyword, repeating the task when the keyword is
/// a done state and the task carries a repeater.
///
/// The gate is deliberately narrow: `complete_repeating` answers `None` for
/// anything that does not repeat, and then this is exactly the old
/// single-line rewrite. So a plain TODO is untouched by this slice, which is
/// what keeps a change to *every* completion from riding in on a habit fix.
///
/// **One edit over the whole subtree**, not three. A completion that shifted
/// the stamp but did not log, or logged but did not reset, is a worse state
/// than either end — and `u` has to take the completion back as one action,
/// not unpick it a line at a time.
fn set_keyword_repeating(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    want: &str,
) -> Vec<Effect> {
    let keywords = todo_keywords();
    let kws = todo::parse_todo_keywords(&todo_keyword_lines().join("\n"));
    let (_, done) = kws.split();
    // HB.2b: through the target, not through `doc`.
    //
    // An agenda excerpt is ONE line — the headline — so reading the subtree
    // from the active buffer there yields a single line with no planning line
    // under it, `complete_repeating` correctly finds nothing to repeat, and
    // the fallback writes a plain `DONE`. That is not a failure to repeat: it
    // *destroys the habit*, because the headline stops being scheduled and
    // the completion is never recorded. The whole subtree has to be read
    // from, and written back to, the document that actually holds it — which
    // for an agenda row is a multibuffer source the view owns and no buffer
    // store holds.
    let Some(target) = PlanTarget::resolve(ctx, doc, tree) else {
        return vec![Effect::None];
    };
    let Some(head) = target.line(target.headline, doc) else {
        return vec![Effect::None];
    };
    let from = todo::parse(&head, &keywords)
        .and_then(|h| h.keyword.map(|k| k.to_string()))
        .unwrap_or_default();
    let end = target.subtree_end(doc, tree);
    let now = clock_now();
    let cx = complete::Context {
        today: today_local(),
        now_stamp: &now.stamp(),
        keywords: &keywords,
        done_keywords: &done,
        log_into_drawer: option_or("log-into-drawer", "true").eq_ignore_ascii_case("true"),
    };
    let subtree = || {
        (target.headline..=end)
            .filter_map(|n| target.line(n, doc))
            .collect::<Vec<_>>()
    };
    let Some(change) = complete::change_state(&head, subtree, want, None, &kws, &cx) else {
        return vec![Effect::None];
    };

    let mut effects = if change.headline_only {
        // The overwhelmingly common case, and it must stay a single-line
        // edit: most keywords declare no flags at all, and rewriting a whole
        // subtree to change one word would make every `<leader>ot` a bigger
        // undo step than it is.
        let new_head = &change.lines[0];
        let cursor = Position {
            line: target.headline,
            byte: ctx.cursor.byte.min(new_head.len() as u32),
        };
        replace_lines_at(
            target.buffer,
            target.headline,
            target.headline,
            head.len() as u32,
            new_head.clone(),
            cursor,
        )
    } else {
        // **One edit over the whole subtree**, headline and log together, so
        // `u` takes the transition back in one step.
        let last_len = target.line(end, doc).map(|l| l.len()).unwrap_or(0) as u32;
        let cursor = if target.from_source || change.repeated.is_none() {
            // The edit lands in the source; the caret is in the VIEW and stays
            // where it is. Naming a source line here would move the caret to
            // a composed row that happens to share the number — the two
            // coordinate spaces are unrelated, which is the whole reason
            // `from_source` exists. (`plan_submit` passes `ctx.cursor` for the
            // same reason.)
            ctx.cursor
        } else {
            Position {
                line: target.headline,
                byte: ctx
                    .cursor
                    .byte
                    .min(change.lines.first().map(|l| l.len()).unwrap_or(0) as u32),
            }
        };
        replace_lines_at(
            target.buffer,
            target.headline,
            end,
            last_len,
            change.lines.join("\n"),
            cursor,
        )
    };
    if let Some((reset_to, d)) = &change.repeated {
        // Say what happened. A keyword that goes back to NEXT after you
        // pressed DONE looks like the key failed; without this line the
        // correct behaviour is indistinguishable from a bug, which is how
        // org's own newcomers meet repeaters.
        effects.push(Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: format!(
                "org: repeated — {reset_to} again, next {:04}-{:02}-{:02}",
                d.year, d.month, d.day
            ),
        }));
    }
    // TK.9: the state change lands NOW and the note follows, which is org's
    // order — escaping the prompt leaves the state changed and unnoted.
    if change.note_owed {
        effects.extend(note_prompt_for(&from, want));
    }
    effects
}

thread_local! {
    /// TK.9: the transition a note is being collected for.
    ///
    /// The submit arrives as a fresh context with only the typed text, and by
    /// then the headline already says the NEW state — so "which state did this
    /// come from" is no longer readable from the buffer. It has to be carried,
    /// and a `thread_local` is the whole of the synchronisation story here: one
    /// guest, one actor, calls serialised by the host's per-plugin channel.
    ///
    /// Cleared on submit and overwritten on each new prompt, so a dismissed
    /// prompt cannot make the NEXT note claim the wrong transition.
    static PENDING_NOTE: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// TK.9 — ask for the note a `(@)` state declared, having already changed it.
///
/// Org's order, and the reason for it: `org-todo` writes the new keyword and
/// then calls `org-add-log-setup`, so dismissing the note leaves the state
/// changed and unnoted. Holding the change until the note arrived would make a
/// keyword appear not to respond, which is the more surprising of the two.
fn note_prompt_for(from: &str, to: &str) -> Vec<Effect> {
    PENDING_NOTE.replace(Some((from.to_string(), to.to_string())));
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: format!("Note ({to}): "),
            initial: String::new(),
            on_submit_action: "org-todo-note-submit".to_string(),
            buffer_name: None,
            completion: None,
        },
    )]
}

/// The second hop: the note, written as the log line the transition owed.
///
/// An empty answer records the line with no note — a timestamp is still a
/// record, and org does the same when you store an empty note.
fn todo_note_submit(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let Some((from, to)) = PENDING_NOTE.take() else {
        // No prompt is outstanding. Nothing to attribute the note to, and
        // guessing a transition would file it under the wrong one.
        return vec![Effect::None];
    };
    let Some(text) = submitted_text(&ctx.args) else {
        return vec![Effect::None];
    };
    let Some(target) = PlanTarget::resolve(ctx, doc, tree) else {
        return vec![Effect::None];
    };
    let end = target.subtree_end(doc, tree);
    let mut lines: Vec<String> = (target.headline..=end)
        .filter_map(|n| target.line(n, doc))
        .collect();
    if lines.is_empty() {
        return vec![Effect::None];
    }
    let stamp = clock_now().stamp();
    let log = complete::noted_log_line(&to, &from, &stamp, &text);
    complete::insert_log(
        &mut lines,
        &log,
        option_or("log-into-drawer", "true").eq_ignore_ascii_case("true"),
    );
    let last_len = target.line(end, doc).map(|l| l.len()).unwrap_or(0) as u32;
    replace_lines_at(
        target.buffer,
        target.headline,
        end,
        last_len,
        lines.join("\n"),
        ctx.cursor,
    )
}

fn rewrite_headline(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    f: impl FnOnce(&str, &[String]) -> Option<String>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((start, _)) = hl.enclosing(ctx.cursor.line) else {
        return vec![Effect::None];
    };
    let (Some(text), keywords) = (doc.line(start), todo_keywords()) else {
        return vec![Effect::None];
    };
    let Some(new) = f(&text, &keywords) else {
        return vec![Effect::None];
    };
    if new == text {
        // No change: skip the edit rather than push a no-op onto the undo
        // stack. `u` after a key that did nothing must not "undo" it.
        return vec![Effect::None];
    }
    // The caret keeps its line. Its column is clamped because the headline can
    // shorten (dropping `TODO ` moves everything left by five).
    let cursor = if ctx.cursor.line == start {
        Position {
            line: start,
            byte: ctx.cursor.byte.min(new.len() as u32),
        }
    } else {
        ctx.cursor
    };
    replace_lines(ctx, start, start, text.len() as u32, new, cursor)
}

/// `<leader>o:` — prompt for tags, pre-filled with the current ones.
///
/// Two hops, because collecting text from the user is asynchronous: this
/// returns `OpenPrompt` naming `org-set-tags-submit`, the host runs the
/// minibuffer, and on submit dispatches that action with the typed string in
/// `ctx.args`. Escape dispatches nothing, so dismissing leaves the line alone.
fn set_tags_prompt(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let keywords = todo_keywords();
    // Read once per prompt, not per key: the host completes from the list.
    let completion = || {
        Some(lattice::plugin_host::types::PromptCompletion {
            values: tag_vocabulary::candidates(
                tag_vocabulary::declared(&line),
                &string_list("tag-alist"),
                tag_vocabulary::used(&line, &keywords),
            ),
            separators: ": ".to_string(),
        })
    };
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    let Some((start, _)) = hl.enclosing(ctx.cursor.line) else {
        // Above the first headline the tags are the file's.
        if !at_file_level(ctx, doc, tree) {
            return vec![Effect::None];
        }
        return vec![Effect::OpenPrompt(
            lattice::plugin_host::types::OpenPromptPayload {
                prompt: "File tags: ".to_string(),
                initial: filetags::current(&line),
                on_submit_action: "org-set-tags-submit".to_string(),
                buffer_name: None,
                completion: completion(),
            },
        )];
    };
    let initial = doc
        .line(start)
        .and_then(|t| todo::parse(&t, &keywords).map(|h| todo::tags_string(&h)))
        .unwrap_or_default();
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: "Tags: ".to_string(),
            initial,
            on_submit_action: "org-set-tags-submit".to_string(),
            buffer_name: None,
            completion: completion(),
        },
    )]
}

/// OA.23: where the row under the cursor came from, or `None`.
///
/// `Some` only in a MULTIBUFFER — the agenda. In an ordinary org file the
/// cursor is already in the source, so a caller wanting a path there has
/// `doc.path()`; this answering `none` is what tells the two apart, and the two
/// need telling apart because an edit in a file is a plain `ApplyEdit` on
/// `ctx.buffer_id` while an edit behind the agenda has to name a document the
/// view does not compose.
///
/// OA.23b: `buffer` is the id to EDIT — not the path. See
/// `source-location.buffer`: the path may also name the user's own open buffer,
/// which is a different document, and writing to the wrong one loses work.
fn row_source(ctx: &ActionContext) -> Option<host_services::SourceLocation> {
    host_services::excerpt_source(u64::from(ctx.buffer_id), ctx.cursor.line)
}

/// OA.30 — every agenda row on screen, paired with the source entry it shows.
///
/// A row is a line the view composes from a file; a header, a separator and a
/// blank line are not, and `excerpt-source` answering `none` is what tells them
/// apart. Walking the whole view costs one host call per line, which is why
/// only the three bulk chords do it — `m` asks about ONE line, the one under
/// the cursor.
fn agenda_rows(ctx: &ActionContext, doc: &Document) -> Vec<(u32, host_services::SourceLocation)> {
    (0..doc.line_count())
        .filter_map(|line| {
            host_services::excerpt_source(u64::from(ctx.buffer_id), line).map(|loc| (line, loc))
        })
        .collect()
}

/// Whether `loc` is marked.
fn is_marked(loc: &host_services::SourceLocation) -> bool {
    host_services::store_get(&agenda_marks::mark_key(&loc.path, loc.line)).is_some()
}

/// Mark or unmark `loc`. `Err` names why the store refused, which is worth
/// echoing — a mark that did not stick and says nothing looks like a dead key.
fn set_mark(loc: &host_services::SourceLocation, on: bool) -> Result<(), String> {
    let key = agenda_marks::mark_key(&loc.path, loc.line);
    if on {
        // A one-byte value rather than an empty one: presence is the whole
        // fact, and an empty value is the shape a corrupt entry also has.
        host_services::store_put(&key, &[1])
    } else {
        host_services::store_delete(&key)
    }
}

/// Forget every mark. Returns how many there were, for the echo.
fn clear_marks() -> usize {
    let keys = host_services::store_keys(agenda_marks::MARK_PREFIX);
    for key in &keys {
        let _ = host_services::store_delete(key);
    }
    keys.len()
}

/// OA.30 — `m`.
///
/// Steps down a line afterwards, as `org-agenda-bulk-mark` does: marking a run
/// of rows is what this key is for, and the cursor move is what makes it `mmm`.
/// `cursor-move` is clamped host-side, so the last row is simply the last row.
fn mark_toggle(ctx: &ActionContext) -> Vec<Effect> {
    let Some(loc) = row_source(ctx) else {
        // A header or a separator. `none` rather than `declined`: falling
        // through would run vim's `m`, which in a view whose line numbers the
        // next refresh invalidates records a mark that quietly means nothing.
        return vec![Effect::None];
    };
    let want = !is_marked(&loc);
    if let Err(e) = set_mark(&loc, want) {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: format!("org: could not record the mark — {e}"),
        })];
    }
    host_services::refresh_decorations();
    vec![Effect::CursorMove(Position {
        line: ctx.cursor.line + 1,
        byte: 0,
    })]
}

/// OA.30 — `*` (`toggle` false) and `~` (`toggle` true).
///
/// One walk of the view for both, because they differ only in what each row's
/// new state is computed from: `*` sets every row, `~` inverts each one.
fn mark_all(ctx: &ActionContext, doc: &Document, toggle: bool) -> Vec<Effect> {
    let rows = agenda_rows(ctx, doc);
    if rows.is_empty() {
        return vec![Effect::None];
    }
    for (_, loc) in &rows {
        let want = if toggle { !is_marked(loc) } else { true };
        let _ = set_mark(loc, want);
    }
    host_services::refresh_decorations();
    let n = host_services::store_keys(agenda_marks::MARK_PREFIX).len();
    vec![Effect::Echo(EchoPayload {
        level: EchoLevel::Info,
        text: format!("{} marked", agenda_marks::marked_count_label(n)),
    })]
}

/// OA.30 — `M`.
fn unmark_all() -> Vec<Effect> {
    let n = clear_marks();
    if n == 0 {
        // org says so out loud rather than doing nothing, and it is the right
        // answer: "no entry to unmark" tells you the marks you thought you had
        // are already gone.
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: "org: no marked rows".to_string(),
        })];
    }
    host_services::refresh_decorations();
    vec![Effect::Echo(EchoPayload {
        level: EchoLevel::Info,
        text: format!("{} unmarked", agenda_marks::marked_count_label(n)),
    })]
}

/// OA.30 — `x`, the bulk menu.
///
/// Refuses with nothing marked rather than acting on the row under the cursor.
/// Org falls back to marking point and proceeding, and that is the one piece of
/// its behaviour not copied here: `x` on an unmarked agenda would then rewrite
/// whichever entry the cursor happened to be on, which is a destructive edit
/// nobody asked for. The single-entry verbs are all bound already.
fn bulk_menu(ctx: &ActionContext, doc: &Document) -> Vec<Effect> {
    let marked = marked_rows(ctx, doc);
    if marked.is_empty() {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: nothing marked — `m` marks the row under the cursor".to_string(),
        })];
    }
    vec![Effect::OpenTransient(
        lattice::plugin_host::types::OpenTransientPayload {
            source: CAPTURE_TRANSIENT.to_string(),
            args: Args::String(ORG_TRANSIENT_AGENDA_BULK.to_string()),
        },
    )]
}

/// OA.30 — the marked rows of THIS view, in view order.
///
/// Marks are recorded against a source `path:line` and so survive `gr`, a
/// filter and a span change (that is the point of recording them that way).
/// What a bulk verb can act on is narrower: an entry the current view does not
/// show has no buffer to edit through, because `source-location.buffer` — the
/// document id an edit names — is something only a row on screen carries. So a
/// filtered-out mark is kept and skipped rather than acted on blind, which also
/// matches org, where a mark that leaves the view stops existing.
fn marked_rows(ctx: &ActionContext, doc: &Document) -> Vec<(u32, host_services::SourceLocation)> {
    agenda_rows(ctx, doc)
        .into_iter()
        .filter(|(_, loc)| is_marked(loc))
        .collect()
}

/// OA.30 — the menu's `t` row: one keyword, every marked entry.
///
/// Each entry is ONE single-line replace of its own headline, in the source
/// document the row came from. Not one big edit: the marked rows are in
/// different files as often as not, and even within one file they are not
/// contiguous. Single-line replaces also mean the line numbers cannot shift
/// underneath the ones still to come.
fn bulk_todo(ctx: &ActionContext, doc: &Document, want: &str) -> Vec<Effect> {
    let keywords = todo_keywords();
    let marked = marked_rows(ctx, doc);
    let mut effects = Vec::with_capacity(marked.len() + 2);
    let mut changed = 0usize;
    for (_, loc) in &marked {
        // Through the SOURCE document, not the file: an earlier verb in this
        // same batch may already have rewritten it, and reading the file would
        // not see that. See `host-services.source-line`.
        let Some(head) = host_services::source_line(loc.buffer, loc.line) else {
            continue;
        };
        let Some(new_head) = todo::set_keyword(&head, &keywords, want) else {
            continue;
        };
        if new_head == head {
            continue;
        }
        changed += 1;
        effects.extend(replace_lines_at(
            loc.buffer,
            loc.line,
            loc.line,
            head.len() as u32,
            new_head,
            // The entry's OWN line, not `ctx.cursor`. The cursor is a position
            // in the VIEW, and these edits land in source documents the view
            // composes — carrying it across would park each source buffer's
            // cursor at whatever row of the agenda happened to be focused.
            Position {
                line: loc.line,
                byte: 0,
            },
        ));
    }
    // Marks are dropped once the verb has run, which is org's default
    // (`org-agenda-persistent-marks` is nil). Keeping them would make a second
    // press of `x` act on the same rows again, and the second press is almost
    // always meant for a different set.
    clear_marks();
    host_services::refresh_decorations();
    effects.push(Effect::Echo(EchoPayload {
        level: EchoLevel::Info,
        text: if want.is_empty() {
            format!("{} cleared", agenda_marks::marked_count_label(changed))
        } else {
            format!(
                "{} \u{2192} {want}",
                agenda_marks::marked_count_label(changed)
            )
        },
    }));
    effects
}

/// OA.29 — the prompt each filter key asks with.
///
/// Named rather than derived from the action id's registered doc: the doc is a
/// sentence for `:describe-command` and a prompt is a label, and making one
/// serve as the other reads badly in whichever place it was not written for.
fn filter_prompt(opener: u32) -> &'static str {
    match opener {
        AGENDA_FILTER_TAG => "Filter by tag: ",
        AGENDA_FILTER_TAG_ADD => "Also filter by tag: ",
        AGENDA_FILTER_TITLE => "Filter by title: ",
        AGENDA_FILTER_BODY => "Filter by body: ",
        AGENDA_FILTER_CATEGORY => "Filter by category: ",
        AGENDA_FILTER_REGEXP => "Filter by regexp: ",
        _ => "Filter by file: ",
    }
}

/// OA.29 — the term `opener` builds, carrying `value`.
fn filter_term_of(opener: u32, value: String) -> agenda_args::FilterTerm {
    use agenda_args::FilterTerm;
    match opener {
        AGENDA_FILTER_TITLE => FilterTerm::Title(value),
        AGENDA_FILTER_BODY => FilterTerm::Body(value),
        AGENDA_FILTER_CATEGORY => FilterTerm::Category(value),
        AGENDA_FILTER_REGEXP => FilterTerm::Regexp(value),
        AGENDA_FILTER_FILE_PROMPT => FilterTerm::File(value),
        // Both tag keys. `\` differs from `st` in whether it clears first, not
        // in what it builds.
        _ => FilterTerm::Tag(value),
    }
}

/// OA.29 — an empty term of `opener`'s kind, for the discriminant comparison
/// that clears same-kind terms before adding the new one.
///
/// A value rather than a `FilterKind` enum: the kind IS the variant, and a
/// parallel enum would be a second spelling of `FilterTerm`'s shape that has to
/// be kept in step with it by hand.
fn filter_kind_of(opener: u32) -> agenda_args::FilterTerm {
    filter_term_of(opener, String::new())
}

/// OA.28 — what the view in `buffer` is showing, as this plugin's own arguments.
///
/// The one way a chord learns the span, day, filters and command it is about to
/// change ONE of. The host owns them (it routed them to `begin` and kept them);
/// asking is the only correct way to read them, because the seam a chord runs on
/// has its own memory and never saw the scan.
///
/// A buffer that is not the agenda answers an empty list, which parses to a
/// default view — the same thing a fresh agenda carries, so a chord fired
/// somewhere unexpected re-opens a plain agenda rather than misbehaving.
fn view_of(buffer: u32) -> agenda_args::ViewArgs {
    agenda_args::ViewArgs::parse(&host_services::view_args(u64::from(buffer)))
}

/// OA.25 — where `s` / `d` are about to write, whichever surface they fired on.
///
/// Both surfaces from one struct, which is the point: the two differ only in
/// which document holds the headline and how the line below it is read, and
/// resolving that difference ONCE here is what keeps the handlers from growing
/// an agenda branch each.
struct PlanTarget {
    /// The buffer the edit names.
    buffer: u32,
    /// The headline's line, in that buffer's coordinates.
    headline: u32,
    /// The line below it, or `None` at end of document.
    next: Option<String>,
    /// Whether `buffer` is a multibuffer SOURCE rather than the active buffer.
    /// Decides which document lines are read through — the two coordinate
    /// spaces are unrelated, so guessing from the id would be a coin flip.
    from_source: bool,
}

impl PlanTarget {
    /// `None` when there is no headline to plan against — the cursor is in a
    /// file's preamble, or on an agenda header row rather than an entry.
    fn resolve(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Option<Self> {
        Self::resolve_at(ctx.buffer_id, ctx.cursor, doc, tree)
    }

    /// [`Self::resolve`] for a seam that has the buffer and cursor but no
    /// [`ActionContext`] — an ex-command.
    fn resolve_at(
        buffer_id: u32,
        cursor: Position,
        doc: &Document,
        tree: Option<&TreeSnapshot>,
    ) -> Option<Self> {
        // The agenda first: `row_source` answering `Some` is what says this is
        // a composed view, and there the headline is the row, already located.
        if let Some(loc) = host_services::excerpt_source(u64::from(buffer_id), cursor.line) {
            return Some(PlanTarget {
                buffer: loc.buffer,
                headline: loc.line,
                // Read through the SOURCE document, not the file: an `s`
                // pressed twice must see the first one's line. See
                // `host-services.source-line`.
                next: host_services::source_line(loc.buffer, loc.line + 1),
                from_source: true,
            });
        }
        let line = |n: u32| doc.line(n);
        let hl = headline::Headlines::new(tree, &line, doc.line_count());
        let (start, _) = hl.enclosing(cursor.line)?;
        Some(PlanTarget {
            buffer: buffer_id,
            headline: start,
            next: doc.line(start + 1),
            from_source: false,
        })
    }

    /// One line of whichever document holds the headline.
    ///
    /// `doc` is a handle on the ACTIVE buffer, which in the agenda is the view
    /// rather than the source — so `doc.line(n)` there reads a composed row
    /// that happens to share a number with a source line. The two coordinate
    /// spaces are unrelated; only `from_source` tells them apart.
    fn line(&self, n: u32, doc: &Document) -> Option<String> {
        if self.from_source {
            host_services::source_line(self.buffer, n)
        } else {
            doc.line(n)
        }
    }

    /// The last line of the headline's subtree, in the target's coordinates.
    ///
    /// The two branches are not the same walk. In a file the tree-sitter
    /// structure is available and authoritative; behind the agenda there is no
    /// parse of the source and no line count either, so the end is found by
    /// reading until the document runs out. Both stop at the next same-or-
    /// shallower headline.
    fn subtree_end(&self, doc: &Document, tree: Option<&TreeSnapshot>) -> u32 {
        if self.from_source {
            headline::subtree_end_unbounded(|n| self.line(n, doc), self.headline)
        } else {
            let line = |n: u32| doc.line(n);
            headline::Headlines::new(tree, &line, doc.line_count()).subtree_end(self.headline)
        }
    }

    /// What is already on the planning line for `field`, for the prompt to
    /// open pre-filled — emacs opens `org-schedule` showing the current date,
    /// and retyping one you can see is the difference between changing a date
    /// and re-entering one.
    fn existing(&self, field: planning::Field) -> String {
        self.next
            .as_deref()
            .and_then(planning::parse)
            .and_then(|p| p.get(field).cloned())
            // The stamp without its brackets: `<2026-09-03 Thu>` is what org
            // writes, and what the prompt takes is a date expression.
            .map(|s| {
                s.trim_matches(|c| c == '<' || c == '>' || c == '[' || c == ']')
                    .to_string()
            })
            .unwrap_or_default()
    }
}

/// Today, in LOCAL time, as `org_date` wants it.
///
/// Local rather than UTC for `roam_file_stamp`'s reason: `+1d` resolved against
/// the UTC day schedules a task for the wrong date for anyone far enough east
/// or west, and a scheduling key that is off by one after 6pm is worse than no
/// key.
fn today_local() -> org_date::Date {
    let (year, month, day) =
        agenda::civil_from_epoch_day(epoch_day_from_local_secs(local_now_secs()));
    org_date::Date { year, month, day }
}

/// `<leader>os` / `<leader>od` — ask for a date. The first of two hops; the
/// answer arrives at [`plan_submit`].
///
/// An EMPTY answer removes the line, which is emacs' behaviour and the only
/// spelling of "unschedule" that does not need a second key. That is why the
/// prompt opens pre-filled: emptying a field you can see is a deliberate act,
/// where submitting an empty box you were never shown is an accident.
fn plan_prompt(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    field: planning::Field,
    on_submit: &str,
) -> Vec<Effect> {
    let Some(target) = PlanTarget::resolve(ctx, doc, tree) else {
        return vec![Effect::None];
    };
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: match field {
                planning::Field::Scheduled => "Schedule: ".to_string(),
                planning::Field::Deadline => "Deadline: ".to_string(),
            },
            initial: target.existing(field),
            on_submit_action: on_submit.to_string(),
            buffer_name: None,
            completion: None,
        },
    )]
}

/// The second hop: the typed date, turned into the one edit that rewrites the
/// whole planning line.
///
/// Re-resolves the target rather than carrying it across the prompt, because
/// there is nowhere to carry it — the host dispatches the submit with a fresh
/// context. That is also the honest thing: the buffer is what it is now.
fn plan_submit(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    field: planning::Field,
    args: &Args,
) -> Vec<Effect> {
    let Some(target) = PlanTarget::resolve(ctx, doc, tree) else {
        return vec![Effect::None];
    };
    let Some(typed) = submitted_text(args) else {
        return vec![Effect::None];
    };
    let value = if typed.trim().is_empty() {
        None
    } else {
        match org_date::parse(&typed, today_local()) {
            Ok(plan) => Some(plan.render()),
            // Echo rather than swallow: a date the parser did not understand
            // is a typo the user can fix, and a key that silently does nothing
            // teaches them the feature is broken.
            Err(message) => {
                return vec![Effect::Echo(lattice::plugin_host::types::EchoPayload {
                    level: lattice::plugin_host::types::EchoLevel::Error,
                    text: message,
                })];
            }
        }
    };

    match planning::plan_edit(target.headline, target.next.as_deref(), field, value) {
        planning::PlanEdit::Nothing => vec![Effect::None],
        planning::PlanEdit::Replace { line, len, text } => {
            replace_lines_at(target.buffer, line, line, len, text, ctx.cursor)
        }
        // Insert as a REPLACE of the headline line by itself plus the new
        // line. Anchoring on the headline rather than on `line` start-of-line
        // keeps it correct at end of document, where `line` does not exist yet
        // and a range naming it would be out of bounds.
        planning::PlanEdit::Insert { line: _, text } => {
            let Some(head) = target.line(target.headline, doc) else {
                return vec![Effect::None];
            };
            replace_lines_at(
                target.buffer,
                target.headline,
                target.headline,
                head.len() as u32,
                format!("{head}\n{text}"),
                ctx.cursor,
            )
        }
        // Delete the planning line by replacing the headline-plus-planning
        // span with the headline alone — one edit, and it cannot leave a blank
        // line behind the way deleting a line's content would.
        planning::PlanEdit::Delete { line, len } => {
            let Some(head) = target.line(target.headline, doc) else {
                return vec![Effect::None];
            };
            replace_lines_at(target.buffer, target.headline, line, len, head, ctx.cursor)
        }
    }
}

/// OE.2, hop 1 — `org-set-property`: ask for the name.
///
/// The entry is resolved BEFORE the prompt opens, so a cursor that is nowhere
/// near a headline says so at the keystroke rather than after the user has
/// typed two answers. `PlanTarget` is what resolves it, which is also what
/// gives the command the agenda for free: a row there is a headline in its
/// source file, and setting a property on it writes to that file.
fn set_property_prompt(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    if PropEntry::at(ctx.buffer_id, ctx.cursor, doc, tree).is_none() {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org: not inside a headline — a property goes on an entry".to_string(),
        })];
    }
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: "Property: ".to_string(),
            initial: String::new(),
            on_submit_action: "org-set-property-key".to_string(),
            buffer_name: None,
            completion: None,
        },
    )]
}

/// OE.2, hop 2 — the name was typed; ask for the value, carrying the name.
///
/// An empty name backs out silently: `<CR>` on an empty prompt is how a person
/// abandons this, and asking for the value of a property with no name would
/// make the escape hatch look like a second question.
fn set_property_value_prompt(args: &Args) -> Vec<Effect> {
    let key = submitted_text(args).unwrap_or_default().trim().to_string();
    if key.is_empty() {
        return vec![Effect::None];
    }
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: format!("{key}: "),
            initial: String::new(),
            on_submit_action: "org-set-property-value".to_string(),
            // The smuggle slot (OC.3a). The value hop reads it as the SECOND
            // argument, beside the text the user typed.
            buffer_name: Some(key),
            completion: None,
        },
    )]
}

/// OE.2, hop 3 — write it.
///
/// `args` is `[value, key]`: the typed text first, the name the previous hop
/// smuggled through `buffer-name` second. Re-resolves the entry rather than
/// carrying it, for `plan_submit`'s reason — there is nowhere to carry it, and
/// re-reading is the honest answer because the buffer is what it is now.
fn set_property_write(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    args: &Args,
) -> Vec<Effect> {
    let Some(key) = smuggled_name(args).filter(|k| !k.trim().is_empty()) else {
        // No key means the hop that carries it did not run — a bug rather than
        // a user action, and writing `::` into their drawer would be the worst
        // possible answer to it.
        return vec![Effect::None];
    };
    let value = submitted_text(args).unwrap_or_default().trim().to_string();
    // Above the first headline the entry is the file: its own drawer.
    let Some(entry) = PropEntry::at(ctx.buffer_id, ctx.cursor, doc, tree) else {
        return vec![Effect::None];
    };
    let key = key.trim();
    // Org's rule, whatever path the value came by: with allowed values and no
    // `:ETC`, nothing else is written.
    if let Some(allowed) = entry.allowed(key, doc) {
        if !allowed.admits(&value) {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Warn,
                text: format!(
                    "org: `{value}` is not an allowed value of {key} ({})",
                    allowed.values.join(" ")
                ),
            })];
        }
    }
    let line = |n: u32| entry.line(n, doc);
    let edit = entry.set(key, &value, doc);
    apply_property_edit(entry.buffer(), edit, &line, ctx.cursor)
}

/// The name was typed: offer the property's allowed values when it has them,
/// else ask for the value.
fn set_property_value_choice(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let key = submitted_text(&ctx.args)
        .unwrap_or_default()
        .trim()
        .to_string();
    if key.is_empty() {
        return vec![Effect::None];
    }
    let allowed = PropEntry::at(ctx.buffer_id, ctx.cursor, doc, tree)
        .and_then(|entry| entry.allowed(&key, doc));
    let Some(allowed) = allowed else {
        return set_property_value_prompt(&ctx.args);
    };
    let source = if allowed.etc {
        PROPERTY_VALUES_ETC_PICKER
    } else {
        PROPERTY_VALUES_PICKER
    };
    // Each value with its note beside it, `""` for none: the rows are built in
    // the picker's own call, which is handed these arguments and nothing else.
    let notes =
        crate::config_shape::read_option::<allowed_values::DeclaredNotes>("property-value-notes")
            .and_then(Result::ok)
            .unwrap_or_default();
    let mut args = vec![key.clone()];
    for value in allowed.values {
        let note = allowed_values::note_for(&notes, &key, &value)
            .unwrap_or_default()
            .to_string();
        args.push(value);
        args.push(note);
    }
    vec![Effect::OpenPicker(
        lattice::plugin_host::types::OpenPickerPayload {
            source: source.to_string(),
            args,
            root: None,
            fill_action: None,
            query: None,
        },
    )]
}

thread_local! {
    /// The property the open value picker sets.
    ///
    /// A row carries its key in its routing, but the create row is the
    /// picker's own and carries only the typed text, and `accept` is not
    /// handed the picker's arguments. So `init` keeps the key here for it:
    /// one picker is open at a time, and every open rewrites it.
    static VALUE_PICKER_KEY: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// The invocation that sets property `key` to `value` — the value hop's own
/// action, so a picked value passes the same allowed-value check a typed one
/// does.
fn set_property_command(value: String, key: String) -> lattice::plugin_host::types::CommandRef {
    use lattice::plugin_host::types::ArgValue;
    lattice::plugin_host::types::CommandRef {
        id: "org-set-property-value".to_string(),
        args: Args::List(vec![ArgValue::String(value), ArgValue::String(key)]),
    }
}

/// The value picker's rows: `args` is `[key, value, note, value, note…]`, as
/// [`set_property_value_choice`] packs them. A note is shown beside its value,
/// in the descriptive column, and is not matched against.
fn property_value_rows(
    args: &[String],
) -> Vec<exports::lattice::plugin_host::picker_source::CandidatePair> {
    use lattice::plugin_host::types::{
        Annotation, AnnotationCustom, CandidateData, CandidateKind, RawCandidate, RoutingPayload,
    };
    let [key, pairs @ ..] = args else {
        return Vec::new();
    };
    VALUE_PICKER_KEY.with(|k| *k.borrow_mut() = Some(key.clone()));
    pairs
        .chunks(2)
        .map(|pair| {
            let value = &pair[0];
            let note = pair.get(1).filter(|n| !n.is_empty());
            exports::lattice::plugin_host::picker_source::CandidatePair {
                candidate: RawCandidate {
                    insert_text: None,
                    text: value.clone(),
                    display: value.clone(),
                    source: Some(PROPERTY_VALUES_PICKER.to_string()),
                    kind: CandidateKind::Plain,
                    data: CandidateData::Plain,
                    annotations: note
                        .map(|note| {
                            vec![Annotation::Custom(AnnotationCustom {
                                text: note.clone(),
                                slot: "completion.annotation.doc".to_string(),
                            })]
                        })
                        .unwrap_or_default(),
                    display_spans: Vec::new(),
                },
                routing: RoutingPayload::InvokeCommand(set_property_command(
                    value.clone(),
                    key.clone(),
                )),
            }
        })
        .collect()
}

/// A chosen value row, or — for an `:ETC` set — the create row with what was
/// typed.
fn property_value_accept(
    routing: lattice::plugin_host::types::RoutingPayload,
) -> Result<lattice::plugin_host::types::PickerAcceptOutcome, String> {
    use lattice::plugin_host::types::{PickerAcceptOutcome, RoutingPayload};
    match routing {
        RoutingPayload::InvokeCommand(cmd) => Ok(PickerAcceptOutcome::InvokeCommand(cmd)),
        RoutingPayload::Create(value) => {
            let key = VALUE_PICKER_KEY
                .with(|k| k.borrow().clone())
                .ok_or_else(|| "org: the value picker lost its property".to_string())?;
            Ok(PickerAcceptOutcome::InvokeCommand(set_property_command(
                value.trim().to_string(),
                key,
            )))
        }
        _ => Err("org: the value picker got a routing token it did not emit".to_string()),
    }
}

/// Step a property of the entry at point through its allowed values.
///
/// `name` is the property to step; `None` means the property on the cursor's
/// line, which is what `S-<right>` / `S-<left>` act on. Off a property line
/// those keys `decline`, so they keep their meaning elsewhere; the
/// ex-commands say what is missing instead.
fn step_property(
    buffer_id: u32,
    cursor: Position,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
    name: Option<String>,
    forward: bool,
    decline: bool,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let name = match name.or_else(|| properties::property_at(&line, cursor.line)) {
        Some(name) => name,
        None if decline => return vec![Effect::Declined],
        None => {
            return roam_warn(
                "org: not on a property line — name the property: \
                 `:org-property-next-allowed-value NAME`",
            )
        }
    };
    let Some(entry) = PropEntry::at(buffer_id, cursor, doc, tree) else {
        return roam_warn("org: not inside an entry");
    };
    let Some(allowed) = entry.allowed(&name, doc) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Info,
            text: format!("org: {name} has no allowed values"),
        })];
    };
    let current = entry.get(&name, doc);
    let next = allowed.step(current.as_deref(), forward).to_string();
    let eline = |n: u32| entry.line(n, doc);
    let edit = entry.set(&name, &next, doc);
    apply_property_edit(entry.buffer(), edit, &eline, cursor)
}

/// A [`properties::PropertyEdit`] as the effect that makes it.
fn apply_property_edit(
    buffer: u32,
    edit: properties::PropertyEdit,
    line: &dyn Fn(u32) -> Option<String>,
    cursor: Position,
) -> Vec<Effect> {
    match edit {
        properties::PropertyEdit::Replace { at, text } => {
            let len = line(at).map(|l| l.len() as u32).unwrap_or(0);
            replace_lines_at(buffer, at, at, len, text, cursor)
        }
        properties::PropertyEdit::Insert { at, text } => {
            insert_lines_before(buffer, at, text, line, cursor)
        }
    }
}

/// Insert whole `text` before line `at`.
///
/// Anchored on the line ABOVE, as `plan_submit` anchors its insert: at end of
/// document the line being inserted before does not exist, and a range naming
/// it is out of bounds. At the top of the file there is no line above, so the
/// text goes in at the start of line 0 instead.
fn insert_lines_before(
    buffer: u32,
    at: u32,
    text: String,
    line: &dyn Fn(u32) -> Option<String>,
    cursor: Position,
) -> Vec<Effect> {
    if at == 0 {
        return replace_lines_at(buffer, 0, 0, 0, format!("{text}\n"), cursor);
    }
    let above = at - 1;
    let Some(prev) = line(above) else {
        return vec![Effect::None];
    };
    replace_lines_at(
        buffer,
        above,
        above,
        prev.len() as u32,
        format!("{prev}\n{text}"),
        cursor,
    )
}

/// Remove line `at` whole, newline included.
fn delete_line(
    buffer: u32,
    at: u32,
    line: &dyn Fn(u32) -> Option<String>,
    cursor: Position,
) -> Vec<Effect> {
    let Some(text) = line(at) else {
        return vec![Effect::None];
    };
    if at == 0 {
        // Join onto the next line's start, or empty the only line.
        return match line(1) {
            Some(_) => replace_lines_at(buffer, 0, 1, 0, String::new(), cursor),
            None => replace_lines_at(buffer, 0, 0, text.len() as u32, String::new(), cursor),
        };
    }
    let Some(prev) = line(at - 1) else {
        return vec![Effect::None];
    };
    replace_lines_at(buffer, at - 1, at, text.len() as u32, prev, cursor)
}

/// `#+filetags:` made `tags`: the file-level half of `:org-set-tags`.
fn set_filetags(ctx: &ActionContext, doc: &Document, tags: &str) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    match filetags::set(&line, tags) {
        filetags::FiletagsEdit::Replace { at, text } => {
            let len = line(at).map(|l| l.len() as u32).unwrap_or(0);
            replace_lines_at(ctx.buffer_id, at, at, len, text, ctx.cursor)
        }
        filetags::FiletagsEdit::Insert { at, text } => {
            insert_lines_before(ctx.buffer_id, at, text, &line, ctx.cursor)
        }
        filetags::FiletagsEdit::Delete { at } => delete_line(ctx.buffer_id, at, &line, ctx.cursor),
        filetags::FiletagsEdit::Unchanged => vec![Effect::None],
    }
}

/// Whether the cursor is above the first headline of an org file, where the
/// entry a property or tag command acts on is the file itself.
///
/// Only in a file: an agenda row is a headline in its source (so
/// [`PlanTarget`] answers there), and an agenda header or a non-org buffer has
/// no file-level entry to edit.
fn at_file_level(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> bool {
    at_file_level_at(ctx.buffer_id, ctx.cursor, doc, tree)
}

/// [`at_file_level`] for a seam with no [`ActionContext`].
fn at_file_level_at(
    buffer_id: u32,
    cursor: Position,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> bool {
    if host_services::excerpt_source(u64::from(buffer_id), cursor.line).is_some() {
        return false;
    }
    if !doc
        .path()
        .is_some_and(|p| p.to_ascii_lowercase().ends_with(".org"))
    {
        return false;
    }
    let line = |n: u32| doc.line(n);
    headline::Headlines::new(tree, &line, doc.line_count())
        .enclosing(cursor.line)
        .is_none()
}

/// The entry a property command acts on: a headline — in a file, or behind an
/// agenda row — or, above the first headline, the file itself.
enum PropEntry {
    Headline(PlanTarget),
    File { buffer: u32 },
}

impl PropEntry {
    fn at(
        buffer_id: u32,
        cursor: Position,
        doc: &Document,
        tree: Option<&TreeSnapshot>,
    ) -> Option<PropEntry> {
        if let Some(target) = PlanTarget::resolve_at(buffer_id, cursor, doc, tree) {
            return Some(PropEntry::Headline(target));
        }
        at_file_level_at(buffer_id, cursor, doc, tree)
            .then_some(PropEntry::File { buffer: buffer_id })
    }

    /// The buffer an edit to this entry names.
    fn buffer(&self) -> u32 {
        match self {
            PropEntry::Headline(target) => target.buffer,
            PropEntry::File { buffer } => *buffer,
        }
    }

    /// One line of the document that holds the entry.
    fn line(&self, n: u32, doc: &Document) -> Option<String> {
        match self {
            PropEntry::Headline(target) => target.line(n, doc),
            PropEntry::File { .. } => doc.line(n),
        }
    }

    fn get(&self, key: &str, doc: &Document) -> Option<String> {
        let line = |n: u32| self.line(n, doc);
        match self {
            PropEntry::Headline(target) => properties::entry_property(&line, target.headline, key),
            PropEntry::File { .. } => properties::file_property(&line, key),
        }
    }

    fn set(&self, key: &str, value: &str, doc: &Document) -> properties::PropertyEdit {
        let line = |n: u32| self.line(n, doc);
        match self {
            PropEntry::Headline(target) => {
                properties::set_entry_property(&line, target.headline, key, value)
            }
            PropEntry::File { .. } => properties::set_file_property(&line, key, value),
        }
    }

    /// `key`'s allowed values here, from the first source that declares them,
    /// in org's order: the entry and its ancestors, the file's drawer, a
    /// `#+PROPERTY:` line, `org.global-properties`.
    fn allowed(&self, key: &str, doc: &Document) -> Option<allowed_values::Allowed> {
        let line = |n: u32| self.line(n, doc);
        let all = format!("{key}_ALL");
        if let PropEntry::Headline(target) = self {
            let mut at = Some(target.headline);
            while let Some(h) = at {
                if let Some(spec) = properties::entry_property(&line, h, &all) {
                    return allowed_values::Allowed::parse(&spec);
                }
                at = headline::parent_headline(line, h);
            }
        }
        if let Some(spec) = properties::file_property(&line, &all) {
            return allowed_values::Allowed::parse(&spec);
        }
        if let Some(spec) = self.keyword_spec(key, doc) {
            return allowed_values::Allowed::parse(&spec);
        }
        string_list("global-properties")
            .iter()
            .find_map(|decl| allowed_values::spec_for(decl, key).map(str::to_string))
            .and_then(|spec| allowed_values::Allowed::parse(&spec))
    }

    /// The first `#+PROPERTY: KEY_ALL …` in the entry's file.
    ///
    /// A file is read in one call. Behind an agenda row the source is read a
    /// line at a time, which is the only reach this seam has into it.
    fn keyword_spec(&self, key: &str, doc: &Document) -> Option<String> {
        if let PropEntry::Headline(target) = self {
            if target.from_source {
                let mut n = 0;
                while let Some(text) = target.line(n, doc) {
                    if let Some(spec) = allowed_values::keyword_spec(&text, key) {
                        return Some(spec.to_string());
                    }
                    n += 1;
                }
                return None;
            }
        }
        let last = doc.line_count().checked_sub(1)?;
        let end = doc.line(last).map(|l| l.len() as u32).unwrap_or(0);
        let text = doc
            .get_text_range(Range {
                start: Position { line: 0, byte: 0 },
                end: Position {
                    line: last,
                    byte: end,
                },
            })
            .ok()?;
        text.lines()
            .find_map(|l| allowed_values::keyword_spec(l, key).map(str::to_string))
    }
}

/// The name the previous hop smuggled through `buffer-name` (OC.3a) — the
/// SECOND argument, where [`submitted_text`] reads the first.
fn smuggled_name(args: &Args) -> Option<String> {
    match args {
        Args::List(items) => items.get(1).and_then(|v| match v {
            lattice::plugin_host::types::ArgValue::String(s) => Some(s.clone()),
            lattice::plugin_host::types::ArgValue::Raw(s) => Some(s.clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// The submitted text, whichever `args` shape the host used to carry it.
fn submitted_text(args: &Args) -> Option<String> {
    match args {
        Args::String(s) => Some(s.clone()),
        Args::Char(c) => Some(c.to_string()),
        Args::List(items) => items.first().map(|v| match v {
            lattice::plugin_host::types::ArgValue::String(s) => s.clone(),
            lattice::plugin_host::types::ArgValue::Raw(s) => s.clone(),
            lattice::plugin_host::types::ArgValue::Char(c) => c.to_string(),
            other => format!("{other:?}"),
        }),
        // `none` is a submitted EMPTY prompt, which means "clear the tags" —
        // distinct from Escape, which dispatches nothing at all and so never
        // reaches this function.
        Args::None => Some(String::new()),
        Args::Bytes(_) => None,
    }
}

impl GrammarCallbacks for Component {
    fn apply_action(
        callback: u32,
        ctx: ActionContext,
        doc: &Document,
        // OT.4: the headline actions locate through the tree now — see
        // `headline::Headlines`. Everything that asks "which subtree am I in"
        // takes it; the ones that only rewrite a line the caller already
        // located (`restar`, `toggle_heading`'s rewrite half) do not.
        tree: Option<&TreeSnapshot>,
    ) -> Result<Vec<Effect>, String> {
        match callback {
            PROMOTE_HEADLINE => Ok(shift(&ctx, doc, tree, -1, false)),
            DEMOTE_HEADLINE => Ok(shift(&ctx, doc, tree, 1, false)),
            PROMOTE_SUBTREE => Ok(shift(&ctx, doc, tree, -1, true)),
            DEMOTE_SUBTREE => Ok(shift(&ctx, doc, tree, 1, true)),
            // OM.5: `<Tab>` is org's most overloaded key, and `Declined` is
            // what makes it composable rather than a host special case. On a
            // headline it cycles; anywhere else it DECLINES, and the
            // dispatcher re-resolves as if org-mode's layer were not there —
            // falling through to whatever `<Tab>` natively means (jump-list
            // forward). The host's `table-mode` binds `<Tab>` above this one
            // and declines outside a table, making the chain two hops with no
            // change here — it was `org-table-mode`'s binding until TB.2, and
            // moving it changed which crate declines, not the chain.
            CYCLE => Ok(cycle_at_cursor(&ctx, doc, tree)),
            // `<S-Tab>` is whole-buffer, so it does not decline: org's global
            // cycle is meaningful wherever the cursor is.
            CYCLE_GLOBAL => Ok(vec![Effect::AppAction(AppEffect::CycleFoldsGlobal)]),
            // OM.6.
            MOVE_SUBTREE_UP => Ok(move_subtree(&ctx, doc, tree, true)),
            MOVE_SUBTREE_DOWN => Ok(move_subtree(&ctx, doc, tree, false)),
            META_RETURN => Ok(meta_return(&ctx, doc, tree)),
            INSERT_TODO_HEADING => Ok(insert_todo_heading(&ctx, doc, tree)),
            META_LEFT => Ok(leaving_visual(&ctx, meta_shift(&ctx, doc, tree, -1, false))),
            META_RIGHT => Ok(leaving_visual(&ctx, meta_shift(&ctx, doc, tree, 1, false))),
            SHIFT_META_LEFT => Ok(leaving_visual(&ctx, meta_shift(&ctx, doc, tree, -1, true))),
            SHIFT_META_RIGHT => Ok(leaving_visual(&ctx, meta_shift(&ctx, doc, tree, 1, true))),
            META_UP => Ok(meta_move(&ctx, doc, tree, -1)),
            META_DOWN => Ok(meta_move(&ctx, doc, tree, 1)),
            INSERT_INDENT => Ok(insert_indent(&ctx, doc, tree, 1)),
            INSERT_OUTDENT => Ok(insert_indent(&ctx, doc, tree, -1)),
            CYCLE_LIST_BULLET => Ok(cycle_list_bullet(&ctx, doc, tree)),
            TOGGLE_ITEM => Ok(toggle_item(&ctx, doc, tree)),
            INSERT_SUBHEADING => Ok(insert_subheading(&ctx, doc, tree)),
            TOGGLE_HEADING => Ok(toggle_heading(&ctx, doc, tree)),
            ARCHIVE_SUBTREE => Ok(archive_subtree(&ctx, doc, tree)),
            REFILE => Ok(vec![Effect::OpenPicker(
                lattice::plugin_host::types::OpenPickerPayload {
                    source: REFILE_PICKER.to_string(),
                    args: Vec::new(),
                    root: None,
                    // PC.11: org opens every one of its pickers to ACT — the
                    // accept routes through the source's own outcome. Nothing
                    // here is waiting for a value, which is what `none` says.
                    fill_action: None,
                    query: None,
                },
            )]),
            REFILE_TO => Ok(refile_to(&ctx, doc, tree)),
            // OC.3: names the menu the `transient-source` seam registered.
            // The host resolves the name against the registry and calls this
            // plugin's `build` for the place it was opened from.
            CAPTURE_MENU => Ok(vec![capture_menu_open(&ctx.args, doc.path())]),
            CHOOSE_FILE => Ok(vec![choose_file_open(&arg_strings(&ctx.args), doc.path())]),
            CAPTURE => Ok(capture_open(&ctx, doc)),
            CAPTURE_SUBMIT => Ok(capture_submit(&ctx)),
            CAPTURE_QUESTION_SUBMIT => Ok(capture_question_submit(&ctx)),
            CAPTURE_FINALIZE => Ok(capture_finalize(ctx.buffer_id, doc)),
            CAPTURE_ABORT => Ok(capture_abort(ctx.buffer_id, doc)),
            CAPTURE_CLEANUP => Ok(capture_cleanup(&ctx)),
            CAPTURE_RESUME => Ok(capture_resume(&ctx)),
            ROAM_INSERT_NODE_REGION => Ok(leaving_visual(&ctx, roam_insert_region(&ctx, doc))),
            TOGGLE_CHECKBOX => Ok(leaving_visual(&ctx, toggle_checkbox(&ctx, doc, tree))),
            TOGGLE_CHECKBOX_SUBTREE => {
                Ok(leaving_visual(&ctx, toggle_checkbox_set(&ctx, doc, tree)))
            }
            // OE.3: the context dispatcher. Its arms call the two bodies
            // above rather than repeating them.
            CTRL_C_CTRL_C => Ok(ctrl_c_ctrl_c(&ctx, doc, tree)),
            OPEN_LINK => Ok(open_link(&ctx, doc, Effect::None)),
            FOLLOW_LINK => Ok(open_link(&ctx, doc, Effect::Declined)),
            TIMESTAMP_UP => Ok(step_timestamp(&ctx, doc, 1)),
            TIMESTAMP_DOWN => Ok(step_timestamp(&ctx, doc, -1)),
            // IM.7: flips `org.inline-images`. The option is global rather
            // than per-buffer because the producer is per-plugin, and a
            // per-buffer answer would mean the guest tracking buffer state it
            // has no other reason to hold.
            TOGGLE_INLINE_IMAGES => {
                let on = !inline_images_enabled();
                // `set_option` publishes `OptionChanged`, which is what
                // re-triggers the producer — so the images appear or vanish
                // without the user touching anything else.
                if !lattice::plugin_host::config::set_option(
                    "inline-images",
                    if on { "true" } else { "false" },
                ) {
                    return Err("org: could not set org.inline-images".to_string());
                }
                Ok(vec![Effect::Echo(
                    lattice::plugin_host::types::EchoPayload {
                        level: lattice::plugin_host::types::EchoLevel::Info,
                        text: format!("org: inline images {}", if on { "on" } else { "off" }),
                    },
                )])
            }
            // OM.7.
            TODO_SELECT => Ok(vec![Effect::OpenTransient(
                lattice::plugin_host::types::OpenTransientPayload {
                    source: CAPTURE_TRANSIENT.to_string(),
                    // The seam gives a guest ONE `id()`, so org's menus
                    // share a source and the args say which. OC.4
                    // established the shape for capture's two.
                    args: Args::String(ORG_TRANSIENT_TODO.to_string()),
                },
            )]),
            // OA.12: the agenda dispatcher, the same shape one menu over.
            AGENDA_MENU => Ok(vec![Effect::OpenTransient(
                lattice::plugin_host::types::OpenTransientPayload {
                    source: CAPTURE_TRANSIENT.to_string(),
                    args: Args::String(ORG_TRANSIENT_AGENDA.to_string()),
                },
            )]),
            // OA.18: the same seam, a different discriminator. The menu's rows
            // name actions that already exist — this handler opens a chooser
            // and owns no behaviour of its own, which is what keeps `gDd` and
            // the menu's `d` one code path rather than two.
            AGENDA_VIEW_MENU => Ok(vec![Effect::OpenTransient(
                lattice::plugin_host::types::OpenTransientPayload {
                    source: CAPTURE_TRANSIENT.to_string(),
                    args: Args::String(ORG_TRANSIENT_AGENDA_VIEW.to_string()),
                },
            )]),
            // OA.12: the chosen agenda rides the row's own args, and lands in
            // the SCAN-ARG slot rather than the argument one. The argument is
            // the root the host interprets; a command key sent there would
            // become a directory that does not exist (OA.11a).
            // OA.20: every span chord is the same move — take the view's own
            // arguments, change one, re-open. `reuse: true` means the same
            // buffer re-scans in place, so this is the whole implementation.
            AGENDA_LATER | AGENDA_EARLIER | AGENDA_TODAY | AGENDA_SPAN_DAY | AGENDA_SPAN_WEEK
            | AGENDA_SPAN_MONTH | AGENDA_SPAN_YEAR => {
                // OA.28: the view's OWN arguments, from the host. A guest-side
                // copy is not available here — `begin` wrote one on a different
                // seam — and reading a default meant `f` stepped one day from
                // today on every press, whatever span was on screen.
                let mut view = view_of(ctx.buffer_id);
                // OA.24: steps move the anchor DAY by one span. `begin`
                // resolves `anchor` on every scan, so it is always `Some`
                // here; the fallback is only for a chord pressed before any
                // agenda has been scanned, which cannot happen from a menu
                // that lives in the agenda buffer.
                let span_days = i64::from(view.span.unwrap_or(0).max(1));
                let anchor = view.anchor.unwrap_or_else(today_epoch_day);
                match callback {
                    AGENDA_LATER => view.anchor = Some(anchor + span_days),
                    AGENDA_EARLIER => view.anchor = Some(anchor - span_days),
                    // `.` resets the DAY, not the span: "take me back to
                    // today" is about where you are, not about how much you
                    // were looking at, and losing a week view to get home
                    // would make the key cost more than it gives.
                    AGENDA_TODAY => view.anchor = Some(today_epoch_day()),
                    // Changing the span re-anchors on today, unchanged from
                    // when the anchor was an offset. Keeping the day here
                    // would be defensible — "the week around the day I am
                    // reading" — but it is a different decision from the one
                    // this slice was asked for, and reversing it silently
                    // while changing the representation underneath is how a
                    // deliberate behaviour gets lost.
                    AGENDA_SPAN_DAY => {
                        view.span = Some(0);
                        view.anchor = Some(today_epoch_day());
                    }
                    AGENDA_SPAN_WEEK => {
                        view.span = Some(7);
                        view.anchor = Some(today_epoch_day());
                    }
                    AGENDA_SPAN_MONTH => {
                        view.span = Some(30);
                        view.anchor = Some(today_epoch_day());
                    }
                    _ => {
                        view.span = Some(365);
                        view.anchor = Some(today_epoch_day());
                    }
                }
                Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                    OpenProviderViewPayload {
                        provider: "agenda".to_string(),
                        argument: None,
                        scan_args: view.to_args(),
                    },
                ))])
            }
            // OA.21 / OA.29: every filter key prompts, and they all submit
            // through ONE action — the host's prompt seam carries text back,
            // not which key opened it, so the kind is remembered here.
            AGENDA_FILTER_TAG
            | AGENDA_FILTER_TAG_ADD
            | AGENDA_FILTER_TITLE
            | AGENDA_FILTER_BODY
            | AGENDA_FILTER_CATEGORY
            | AGENDA_FILTER_REGEXP
            | AGENDA_FILTER_FILE_PROMPT => {
                // The opener's own id IS the memory. It used to be a separate
                // `replacing: bool`, which was a second fact about one prompt;
                // with seven openers that would have become a second fact that
                // could disagree with the first.
                FILTER_PENDING.set(callback);
                // OA.28: the submit fires in the PROMPT buffer, which is not a
                // view. Remember the agenda this was pressed in — same seam,
                // one prompt at a time.
                FILTER_BUFFER.set(ctx.buffer_id);
                Ok(vec![Effect::OpenPrompt(
                    lattice::plugin_host::types::OpenPromptPayload {
                        prompt: filter_prompt(callback).to_string(),
                        initial: String::new(),
                        on_submit_action: "org-agenda-filter-submit".to_string(),
                        buffer_name: None,
                        completion: None,
                    },
                )])
            }
            AGENDA_FILTER_TAG_SUBMIT => {
                let answer = submitted_text(&ctx.args)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let opener = FILTER_PENDING.get();
                // OA.28: the agenda the prompt was opened from, not
                // `ctx.buffer_id` — that is the minibuffer, and asking it what
                // it is showing answers "nothing".
                let mut view = view_of(FILTER_BUFFER.get());
                // OA.29: every `s?` key REPLACES its own kind; `\` is the only
                // one that adds. So `sT ship` then `sT invoice` shows the
                // invoice rows rather than the empty intersection of two
                // half-remembered titles — pressing a filter key twice is how
                // a person corrects a typo, not how they compose a query.
                if opener != AGENDA_FILTER_TAG_ADD {
                    let kind = filter_kind_of(opener);
                    view.filters
                        .retain(|f| std::mem::discriminant(f) != std::mem::discriminant(&kind));
                }
                // An empty answer CLEARS that kind rather than filtering by
                // nothing: `st` then `<CR>` is how a person backs out, and a
                // filter on the empty string would match nothing (or
                // everything) and read as a broken agenda either way.
                if !answer.is_empty() {
                    // A regexp that does not compile is refused HERE, at the
                    // prompt, where the person who typed it is looking — rather
                    // than accepted and reported in the headerline after the
                    // view has already re-scanned and shown them nothing.
                    if opener == AGENDA_FILTER_REGEXP {
                        if let Err(e) = regex_lite::Regex::new(&answer) {
                            return Ok(vec![Effect::Echo(
                                lattice::plugin_host::types::EchoPayload {
                                    level: lattice::plugin_host::types::EchoLevel::Warn,
                                    text: format!(
                                        "org: {answer} is not a regexp ({})",
                                        e.to_string().lines().next().unwrap_or("").trim()
                                    ),
                                },
                            )]);
                        }
                    }
                    view.filters.push(filter_term_of(opener, answer));
                }
                Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                    OpenProviderViewPayload {
                        provider: "agenda".to_string(),
                        argument: None,
                        scan_args: view.to_args(),
                    },
                ))])
            }
            // OA.26 — jump from a row to the headline it came from.
            //
            // The most-used key in emacs' agenda, and the seam answers it
            // directly: `excerpt-source` gives the file and the LINE, which is
            // exactly `OpenBufferAt`'s payload. Nothing here needs the
            // composed coordinates the row is displayed at.
            AGENDA_GOTO => {
                let Some(loc) = row_source(&ctx) else {
                    // Not a row — a header, a separator, or a plain buffer
                    // someone bound this in. `Effect::None` rather than
                    // `Declined`: `<CR>` declining would re-run the builtin
                    // first-non-blank-of-next-line motion, which in a
                    // read-only view is a silent no-op that looks identical
                    // and in an editable one is a surprise.
                    return Ok(vec![Effect::None]);
                };
                Ok(vec![Effect::OpenBufferAt(
                    lattice::plugin_host::types::OpenBufferAtPayload {
                        path: Some(loc.path),
                        position: Position {
                            line: loc.line,
                            byte: 0,
                        },
                        force: false,
                        content: None,
                        activate_minor: None,
                    },
                )])
            }
            // OA.26 — `<`, restrict the agenda to the row's own file.
            //
            // OA.21 shipped the `file:` filter term and could not bind it:
            // the term needs a path, and a guest acting in a multibuffer had
            // no way to learn which file a row came from. That is the gap
            // OA.23 closed.
            //
            // REPLACES any existing file filter rather than adding to it.
            // `file:` terms are an OR, so accumulating them would widen the
            // view on a key whose whole name is "restrict" — press it twice on
            // two rows and you would be looking at more than when you started.
            AGENDA_FILTER_FILE => {
                let Some(loc) = row_source(&ctx) else {
                    return Ok(vec![Effect::None]);
                };
                // The NAME, not the path: `file:` matches on the file name
                // (see `agenda_args`), so a full path would match nothing and
                // read as a key that empties the agenda.
                let name = loc.path.rsplit('/').next().unwrap_or(&loc.path).to_string();
                let mut view = view_of(ctx.buffer_id);
                view.filters
                    .retain(|f| !matches!(f, agenda_args::FilterTerm::File(_)));
                view.filters.push(agenda_args::FilterTerm::File(name));
                Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                    OpenProviderViewPayload {
                        provider: "agenda".to_string(),
                        argument: None,
                        scan_args: view.to_args(),
                    },
                ))])
            }
            // OA.15: the same move every phase-6 chord makes — take the view's
            // own arguments, change one, re-open. The mode IS the argument, so
            // there is no second piece of state that could disagree with it,
            // and `gr` carries it forward for free.
            // OA.15b: `l` flips the MODE and nothing else.
            //
            // It does not re-open the view, and that is the slice's whole
            // shape. The mode is the single source of truth for whether log
            // rows are on; the `log=` scan argument is derived from it in the
            // lifecycle handler (`ON_AGENDA_LOG_MODE`). A chord that wrote the
            // argument *and* flipped the mode would be two writers of one
            // fact, which is the disagreement OA.16 chose the
            // mode-as-the-switch shape to prevent — and the drift would be
            // invisible, because both states look right in isolation.
            //
            // The same `Effect::ToggleMode` the auto-generated
            // `:org-agenda-log-mode` ex-command returns, so the chord and the
            // command are one switch rather than two paths that can differ.
            // OA.30 — the bulk marks. Thin arms over `agenda_marks`' helpers,
            // for the reason every agenda chord above is thin: the state is in
            // the plugin store and the paint is on another seam, so an arm that
            // did the work here would be the only place those two are joined.
            AGENDA_MARK => Ok(mark_toggle(&ctx)),
            AGENDA_UNMARK_ALL => Ok(unmark_all()),
            AGENDA_TOGGLE_ALL_MARKS => Ok(mark_all(&ctx, doc, true)),
            AGENDA_MARK_ALL => Ok(mark_all(&ctx, doc, false)),
            AGENDA_BULK_MENU => Ok(bulk_menu(&ctx, doc)),
            AGENDA_BULK_TODO_MENU => Ok(vec![Effect::OpenTransient(
                lattice::plugin_host::types::OpenTransientPayload {
                    source: CAPTURE_TRANSIENT.to_string(),
                    args: Args::String(ORG_TRANSIENT_AGENDA_BULK_TODO.to_string()),
                },
            )]),
            AGENDA_BULK_TODO => {
                // An empty argument is the menu's "(none)" row, exactly as
                // `TODO_SET` reads it — clearing a state in bulk is a state.
                let want = match &ctx.args {
                    Args::String(s) => s.clone(),
                    _ => String::new(),
                };
                Ok(bulk_todo(&ctx, doc, &want))
            }
            AGENDA_LOG_MODE => Ok(vec![Effect::ToggleMode(AGENDA_LOG_MODE_ID.to_string())]),
            AGENDA_FILTER_CLEAR => {
                // OA.28: the filter is dropped and NOTHING else — the span and
                // the day the reader walked to are carried through, because
                // they come back from the view rather than from a default.
                // Emacs' `org-agenda-filter-remove-all` leaves `org-agenda-span`
                // alone, and so does this.
                let mut view = view_of(ctx.buffer_id);
                view.filters.clear();
                Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                    OpenProviderViewPayload {
                        provider: "agenda".to_string(),
                        argument: None,
                        scan_args: view.to_args(),
                    },
                ))])
            }
            AGENDA_COMMAND => {
                // `[key, terms…]`: a custom command's key, then filter terms
                // in the agenda's own spelling (`file:acme.org`, `tag:work`).
                let mut scan_args = arg_strings(&ctx.args);
                if scan_args.is_empty() {
                    scan_args.push(String::new());
                }
                scan_args[0] = scan_args[0].trim().to_string();
                // A command with `choose` is about one file of its folder;
                // without one named, the chooser asks.
                let choose = agenda_custom_commands::read(agenda_span_days())
                    .ok()
                    .and_then(|set| set.by_key(&scan_args[0]).and_then(|c| c.choose.clone()));
                if let Some(dir) = choose {
                    match agenda_custom_commands::chosen_scan(&dir, &scan_args) {
                        agenda_custom_commands::ChosenScan::Open(args) => scan_args = args,
                        agenda_custom_commands::ChosenScan::Ask(dir) => {
                            return Ok(vec![choose_file_open(
                                &[dir, "org-agenda-command".to_string(), scan_args[0].clone()],
                                doc.path(),
                            )]);
                        }
                    }
                }
                Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                    OpenProviderViewPayload {
                        provider: "agenda".to_string(),
                        // No root override: a custom command says WHICH agenda,
                        // never WHERE. The files stay `org.agenda-files`, which
                        // is the only place a user has said where their org
                        // lives.
                        argument: None,
                        // ALWAYS the key slot, even empty. An empty key is the
                        // default agenda (`agenda_args`: `[""]`), but an empty
                        // LIST is "keep what the view shows" — the host's rule
                        // that makes `gr` a refresh. Sending `[]` for the
                        // built-in row turned `C-c a a` into a refresh of
                        // whatever custom view was already open.
                        scan_args,
                    },
                ))])
            }
            // The chosen state rides the row's own args (TR.2a).
            TODO_SET => {
                // An empty string is a real choice — the menu's "(none)"
                // row clears the state — so a missing arg and a cleared
                // state are deliberately the same thing here.
                let want = match &ctx.args {
                    Args::String(s) => s.clone(),
                    _ => String::new(),
                };
                Ok(set_keyword_repeating(&ctx, doc, tree, &want))
            }
            // HB.2: cycling INTO a done state repeats a repeating task, the
            // same as selecting it. Routing only `TODO_SET` would have left
            // `<leader>ot` — the key people actually use on a habit —
            // destroying it, which is the half-migration this whole slice is
            // about closing.
            TODO_CYCLE => Ok(cycle_keyword_repeating(&ctx, doc, tree, true)),
            TODO_CYCLE_BACK => Ok(cycle_keyword_repeating(&ctx, doc, tree, false)),
            PRIORITY_CYCLE => {
                let highest = highest_priority();
                Ok(rewrite_headline(&ctx, doc, tree, move |line, kw| {
                    todo::cycle_priority(line, kw, highest, true)
                }))
            }
            SET_TAGS => Ok(set_tags_prompt(&ctx, doc, tree)),
            // OR.10 — the dailies prompt's second hop. Escape dispatches
            // nothing, so a dismissed prompt creates no file; an empty submit
            // is the same answer, said out loud.
            ROAM_CAPTURE_TITLE_SUBMIT => Ok(roam_capture_title_submit(&ctx.args)),
            ROAM_DAILIES_GOTO_DATE_SUBMIT => {
                let Some(text) = submitted_text(&ctx.args) else {
                    return Ok(vec![Effect::None]);
                };
                Ok(match roam_dailies::parse(&text) {
                    Ok(date) => open_daily(date),
                    Err(error) => vec![Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: error,
                    })],
                })
            }
            TODO_NOTE_SUBMIT => Ok(todo_note_submit(&ctx, doc, tree)),
            // OE.2: three hops, one command. See `set_property_prompt`.
            SET_PROPERTY => Ok(set_property_prompt(&ctx, doc, tree)),
            SET_PROPERTY_KEY => Ok(set_property_value_choice(&ctx, doc, tree)),
            SHIFT_RIGHT => Ok(step_property(
                ctx.buffer_id,
                ctx.cursor,
                doc,
                tree,
                None,
                true,
                true,
            )),
            SHIFT_LEFT => Ok(step_property(
                ctx.buffer_id,
                ctx.cursor,
                doc,
                tree,
                None,
                false,
                true,
            )),
            SET_PROPERTY_VALUE => Ok(set_property_write(&ctx, doc, tree, &ctx.args)),
            SET_TAGS_SUBMIT => {
                let Some(tags) = submitted_text(&ctx.args) else {
                    return Ok(vec![Effect::None]);
                };
                if at_file_level(&ctx, doc, tree) {
                    return Ok(set_filetags(&ctx, doc, &tags));
                }
                Ok(rewrite_headline(&ctx, doc, tree, move |line, kw| {
                    todo::set_tags(line, kw, &tags)
                }))
            }
            // OA.25. All four go through the same two functions; only the
            // field differs, which is the point of resolving the surface in
            // `PlanTarget` rather than in each arm.
            SCHEDULE => Ok(plan_prompt(
                &ctx,
                doc,
                tree,
                planning::Field::Scheduled,
                "org-schedule-submit",
            )),
            DEADLINE => Ok(plan_prompt(
                &ctx,
                doc,
                tree,
                planning::Field::Deadline,
                "org-deadline-submit",
            )),
            SCHEDULE_SUBMIT => Ok(plan_submit(
                &ctx,
                doc,
                tree,
                planning::Field::Scheduled,
                &ctx.args,
            )),
            DEADLINE_SUBMIT => Ok(plan_submit(
                &ctx,
                doc,
                tree,
                planning::Field::Deadline,
                &ctx.args,
            )),
            // OB.4: babel owns its ids; see `babel` for why none is here.
            cb if babel::is_action(cb) => babel::apply_action(cb, &ctx, doc, tree),
            cb if export::is_action(cb) => export::apply_action(cb, &ctx, doc, tree),
            other => Err(format!("org: unknown action callback {other}")),
        }
    }

    // Org contributes no motions, operators or ex-commands yet; the text
    // objects land at OM.4. An `err` here is logged and the contribution
    // no-ops, so an unreachable callback can never wedge the keystroke path.
    /// The headline motions (OM.4).
    ///
    /// A motion must return SOMEWHERE, so "no headline that way" resolves to
    /// the cursor's own line rather than an `err`: an `err` is logged and the
    /// contribution no-ops, which is right for a broken motion and wrong for
    /// `]]` at the last headline. Staying put is what `}` does at the end of a
    /// buffer.
    ///
    /// `count` repeats the step, so `3]]` walks three headlines — applied by
    /// stepping rather than by multiplying, since headlines are not evenly
    /// spaced. A count that runs off the end stops at the last one.
    fn apply_motion(
        callback: u32,
        ctx: MotionContext,
        doc: &Document,
        // OT.4: `]]` / `[[` / `g{` walk the tree's sections — so they step over
        // a `* TODO` line inside a source block rather than landing on it, and
        // `g{` finds the parent as a node's ancestor instead of re-deriving
        // "the nearest shallower headline" from star counts.
        tree: Option<&TreeSnapshot>,
    ) -> Result<MotionResult, String> {
        let line = |n: u32| doc.line(n);
        let hl = headline::Headlines::new(tree, &line, doc.line_count());
        let count = ctx.count.max(1);
        let mut at = ctx.from.line;
        for _ in 0..count {
            let next = match callback {
                NEXT_HEADLINE => hl.next(at),
                PREV_HEADLINE => hl.prev(at),
                PARENT_HEADLINE => hl.parent(at),
                other => return Err(format!("org: unknown motion callback {other}")),
            };
            match next {
                Some(target) => at = target,
                // Ran out part-way through a count: stop where we got to
                // rather than abandoning the whole motion.
                None => break,
            }
        }
        Ok(MotionResult {
            target: Position { line: at, byte: 0 },
            // Charwise: `d]]` should delete to the start of the next headline,
            // not swallow the headline's own line.
            linewise: false,
        })
    }
    /// CM.1 (lattice 0.10): `apply-operator` receives `borrow<document>`, the
    /// handle its four sibling callbacks already had. Org contributes no
    /// operators — its editing verbs are actions and text objects — so this
    /// stays a stub; the parameters are the trait's, not a need of org's. The
    /// parse tree arrived in plugin API 0.5.0, as the other callbacks had it.
    fn apply_operator(
        _c: u32,
        _ctx: OperatorContext,
        _doc: &Document,
        _tree: Option<&TreeSnapshot>,
    ) -> Result<Vec<Effect>, String> {
        Err("org: no operators".into())
    }
    /// The headline / subtree text objects (OM.4b).
    ///
    /// `inner` vs `around` follows vim's own distinction rather than inventing
    /// one: *around* takes the structural marker with it, *inner* leaves it.
    /// So `ah` is the whole headline line and `ih` its title without the stars;
    /// `ar` is a subtree headline-and-all, `ir` its body with the headline left
    /// standing. `dir` empties a section, `dar` removes it.
    ///
    /// An `err` here is logged and the contribution no-ops, leaving the
    /// operator with nothing to act on — which is the right outcome for `dar`
    /// with the cursor in a file's preamble.
    fn apply_text_object(
        callback: u32,
        ctx: TextObjectContext,
        doc: &Document,
        tree: Option<&TreeSnapshot>,
    ) -> Result<Range, String> {
        let line = |n: u32| doc.line(n);
        // OT.4: ask the grammar which section the cursor is in. The text path
        // matches `*` at the start of a line, so a headline written as example
        // inside a `#+BEGIN_SRC` block resolves as real and `dar` deletes a span
        // that is not a subtree. Whether a line is inside a block is not on the
        // line, so no line matcher can fix that — the tree simply knows.
        let hl = headline::Headlines::new(tree, &line, doc.line_count());
        let (start, stars) = hl
            .enclosing(ctx.at.line)
            .ok_or("org: no headline at or above the cursor")?;
        // The headline's own text, needed for the end-of-line byte on several
        // of the objects below. Read once, after the locator has agreed which
        // line it is.
        let head = line(start).ok_or("org: headline vanished mid-read")?;

        let range = match callback {
            // The headline's title: after the stars and their space, to the
            // end of the line.
            INNER_HEADLINE => Range {
                start: Position {
                    line: start,
                    byte: (stars + 1) as u32,
                },
                end: Position {
                    line: start,
                    byte: head.len() as u32,
                },
            },
            // The whole headline line, stars included.
            AROUND_HEADLINE => Range {
                start: Position {
                    line: start,
                    byte: 0,
                },
                end: Position {
                    line: start,
                    byte: head.len() as u32,
                },
            },
            // The subtree's BODY — everything under the headline, the
            // headline itself left standing. `dir` empties a section.
            INNER_SUBTREE => {
                // OT.4: the section node's own extent IS the subtree, so the
                // tree answers directly where the text path reconstructs it by
                // scanning for the next same-or-shallower headline.
                let end = hl.subtree_end(start);
                if end == start {
                    // A childless headline has no inner subtree; an empty
                    // range at its end is the honest answer, and `dir` on it
                    // deletes nothing rather than eating the headline.
                    Range {
                        start: Position {
                            line: start,
                            byte: head.len() as u32,
                        },
                        end: Position {
                            line: start,
                            byte: head.len() as u32,
                        },
                    }
                } else {
                    Range {
                        start: Position {
                            line: start + 1,
                            byte: 0,
                        },
                        end: Position {
                            line: end,
                            byte: line(end).map(|l| l.len()).unwrap_or(0) as u32,
                        },
                    }
                }
            }
            // The whole subtree, headline and all. `dar` removes a section.
            AROUND_SUBTREE => {
                // OT.4: the section node's own extent IS the subtree, so the
                // tree answers directly where the text path reconstructs it by
                // scanning for the next same-or-shallower headline.
                let end = hl.subtree_end(start);
                Range {
                    start: Position {
                        line: start,
                        byte: 0,
                    },
                    end: Position {
                        line: end,
                        byte: line(end).map(|l| l.len()).unwrap_or(0) as u32,
                    },
                }
            }
            other => return Err(format!("org: unknown text-object callback {other}")),
        };
        Ok(range)
    }
    /// AG.1: `:org-agenda [root]`.
    ///
    /// The root rides as a plain string so the PROVIDER owns the parse — the
    /// ex-command must not learn the provider's vocabulary, which is the same
    /// split the host's `:agenda` kept before this moved.
    fn parse_ex_args(callback: u32, rest: String, _bang: bool) -> Result<Args, String> {
        match callback {
            // OC.7: the clock's four take nothing. Anything typed after the
            // command is a mistake worth naming rather than ignoring.
            CLOCK_PARSE => {
                if rest.trim().is_empty() {
                    Ok(Args::None)
                } else {
                    Err("org: this command takes no arguments".to_string())
                }
            }
            // OR.6: the whole rest of the line is the new note's title,
            // verbatim. Not split on whitespace: a title has spaces in it, and
            // the picker's create row passes what the user typed.
            // OR.10: `-goto-date` takes a date OPTIONALLY. Absent means "ask
            // me", which is what makes the same command serve `<leader>ondD`.
            // The date is VALIDATED here rather than in the handler so a typo
            // is refused by the `:` line — where the text is still on screen
            // and editable — instead of by an echo after it has scrolled away.
            ROAM_DAILIES_DATE_PARSE => {
                let trimmed = rest.trim();
                if trimmed.is_empty() {
                    Ok(Args::None)
                } else {
                    roam_dailies::parse(trimmed).map(|_| Args::String(trimmed.to_string()))
                }
            }
            ROAM_CREATE_PARSE => {
                let trimmed = rest.trim();
                if trimmed.is_empty() {
                    Err("org-roam: a new note needs a title".to_string())
                } else {
                    Ok(Args::String(trimmed.to_string()))
                }
            }
            AGENDA_PARSE => {
                let trimmed = rest.trim();
                Ok(if trimmed.is_empty() {
                    Args::None
                } else {
                    Args::String(trimmed.to_string())
                })
            }
            cb if babel::is_ex_parse(cb) => babel::parse_ex_args(cb, &rest),
            cb if export::is_ex_parse(cb) => export::parse_ex_args(cb, &rest),
            other => Err(format!("org: unknown ex-command parse callback {other}")),
        }
    }

    fn apply_ex_command(
        callback: u32,
        ctx: ExCommandContext,
        doc: &Document,
        tree: Option<&TreeSnapshot>,
    ) -> Result<Vec<Effect>, String> {
        match callback {
            // OC.7: the clock. `ctx` carries the cursor and the buffer id since
            // OC.10, and `doc` / `tree` arrived with them — which is the whole
            // reason these can be ex-commands at all.
            CLOCK_IN => Ok(clock_in(ctx.cursor, ctx.buffer_id, doc, tree)),
            CLOCK_OUT => Ok(clock_stop(ctx.cursor, ctx.buffer_id, doc, tree, false)),
            CLOCK_CANCEL => Ok(clock_stop(ctx.cursor, ctx.buffer_id, doc, tree, true)),
            CLOCK_RESUME => Ok(clock_resume(ctx.buffer_id, doc, tree)),
            CLOCK_GOTO => Ok(clock_goto()),
            // OR.4: ring the doorbell; the event store walks. See
            // `EV_ROAM_SYNC` for why this is not done here.
            // OR.6: open the picker. The host owns the picker; this names it.
            // OR.7c: open the insert picker. No cursor is needed HERE — the
            // row that gets chosen fires `ROAM_INSERT_LINK`, which runs on
            // this same seam and has one.
            //
            // CD.6: the origin is recorded HERE, where the cursor and the
            // buffer are known, for the create row to find.
            ROAM_INSERT_NODE => Ok(roam_insert_open(
                capture_drafts::Caller {
                    buffer: ctx.buffer_id,
                    path: doc.path(),
                    at: capture_drafts::Span::at(ctx.cursor.line, ctx.cursor.byte),
                    on_commit: None,
                },
                None,
            )),
            // OR.7c: the link the picker resolved, inserted at the cursor.
            //
            // The link arrives whole rather than as an id, because the picker
            // had the node in hand and re-deriving the title here would mean
            // consulting the index for something already known — and would
            // silently insert a link with no description if the index had been
            // re-synced between the open and the accept.
            ROAM_INSERT_LINK => {
                let Args::String(link) = &ctx.args else {
                    return Ok(vec![Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: "org-roam: insert-link got no link".to_string(),
                    })]);
                };
                Ok(vec![insert_at_cursor(&ctx, link)])
            }
            // OR.7c / CD.6: the create row.
            //
            // With templates configured this is the ordinary roam create — the
            // chooser, the questions, a draft — and the LINK is the draft's
            // to write, when it commits, into the buffer the picker was opened
            // from. Without templates it stays one step: write the stub and
            // link it now, as before.
            ROAM_CREATE_AND_INSERT => Ok(roam_create_and_insert(&ctx, doc)),
            // CD.5: an ex-command, so it is applied here rather than in
            // `apply_action`.
            CAPTURE_DRAFTS => Ok(capture_drafts_open()),
            ROAM_FIND_NODE => Ok(vec![Effect::OpenPicker(
                lattice::plugin_host::types::OpenPickerPayload {
                    source: roam_find::FIND_NODE_PICKER.to_string(),
                    args: Vec::new(),
                    root: None,
                    // PC.11: org opens every one of its pickers to ACT — the
                    // accept routes through the source's own outcome. Nothing
                    // here is waiting for a value, which is what `none` says.
                    fill_action: None,
                    query: None,
                },
            )]),
            // OR.6: mint an id, write the note, open it.
            //
            // This is the grammar seam, which is the whole reason `new-uuid` is
            // host-side (OR.3): a guest minting through `wasi:random` would work
            // on the picker path and take the plugin down here. And the write is
            // an `Effect`, not a `std::fs::write`, for the same structural
            // reason — the sync linker cannot serve WASI at all.
            // OR.8 — `:org-roam-id-create`. The grammar seam, and the second
            // consumer of OR.3's host-side `new-uuid` for its reason: a guest
            // minting through `wasi:random` would work on the picker path and
            // take the plugin down here, because the sync linker serves no WASI.
            ROAM_ID_CREATE => Ok(id_create(&ctx, doc, tree)),
            // OR.9 — resolve the node at point HERE, on the grammar seam, and
            // hand its id to the picker as an argument.
            //
            // The picker seam has no cursor and no document: `init` receives
            // args and a `picker-context`, not the buffer you were in. So the
            // ex-command is the only place that can answer "which node am I
            // in", and the id crosses as the argument it resolved.
            ROAM_BACKLINKS => Ok(backlinks_at_point(&ctx, doc)),
            ROAM_CAPTURE => Ok(roam_capture(&ctx, doc)),
            PROPERTY_NEXT_ALLOWED | PROPERTY_PREVIOUS_ALLOWED => {
                let name = match &ctx.args {
                    Args::String(n) if !n.trim().is_empty() => Some(n.trim().to_string()),
                    _ => None,
                };
                Ok(step_property(
                    ctx.buffer_id,
                    ctx.cursor,
                    doc,
                    tree,
                    name,
                    callback == PROPERTY_NEXT_ALLOWED,
                    false,
                ))
            }
            ROAM_CREATE_NODE => {
                let title = match &ctx.args {
                    Args::String(t) if !t.trim().is_empty() => t.trim().to_string(),
                    _ => {
                        return Ok(vec![Effect::Echo(EchoPayload {
                            level: EchoLevel::Warn,
                            text: "org-roam: a new note needs a title".to_string(),
                        })]);
                    }
                };
                let Some(dir) = roam_scan::roam_directory() else {
                    return Ok(vec![Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: "org-roam: set `org.roam-directory` first".to_string(),
                    })]);
                };
                // OR.11b: with templates configured, ASK which one — the second
                // hop writes the note. Without any, write the stub as before: a
                // user who has never configured a template must not meet a
                // one-row menu, and note creation predates this option.
                //
                // Before the id is minted, so the hop that discards this call's
                // work does not mint one first. An `:ID:` is cheap but it is
                // also the one value here that must be unique per NOTE, and
                // minting two per note invites the reading that either is the
                // note's.
                // CT.8: only `Unset` falls through to the stub. Any other error
                // means the user DID configure templates and none can be used —
                // writing the stub then creates a note from a template they did
                // not choose, with nothing to say why. That was the old
                // behaviour: every read error looked like "no templates".
                match roam_templates::read() {
                    Err(capture_templates::TemplateError::Unset) => {}
                    Err(e) => {
                        return Ok(vec![Effect::Echo(EchoPayload {
                            level: EchoLevel::Warn,
                            text: e.message_for(capture_templates::TemplateList::Roam),
                        })]);
                    }
                    Ok(_) => return Ok(roam_create_from_capture(&ctx, doc, &title)),
                }
                Ok(roam_create_stub(&dir, &title))
            }
            // OR.11a + OR.11b — the second hop: the chosen template becomes a
            // note.
            ROAM_CREATE_FROM_TEMPLATE => Ok(roam_create_from_template(&ctx)),
            PLAN_DAY | PLAN_WEEK | REVIEW | REPORT => Ok(WORKFLOWS
                .iter()
                .find(|w| w.0 == callback)
                .map(|(_, _, _, profile, prompt)| {
                    vec![Effect::InvokeCommand(
                        lattice::plugin_host::types::CommandRef {
                            id: "llm".to_string(),
                            args: Args::String(format!("{profile} {prompt}")),
                        },
                    )]
                })
                .unwrap_or_default()),
            ROAM_SYNC => {
                if roam_scan::roam_directory().is_none() {
                    return Ok(vec![Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: roam_scan::not_configured(),
                    })]);
                }
                host_services::emit_event(EV_ROAM_SYNC, &[]);
                Ok(vec![Effect::Echo(EchoPayload {
                    level: EchoLevel::Info,
                    text: "org-roam: re-scanning\u{2026}".to_string(),
                })])
            }
            // OR.10 — the journal. Today, and the two days either side of it,
            // are the same call with a different shift.
            ROAM_DAILIES_TODAY => Ok(open_daily(roam_dailies::Date::from_now(&clock_now()))),
            ROAM_DAILIES_YESTERDAY => Ok(open_daily(
                roam_dailies::Date::from_now(&clock_now()).shifted(-1),
            )),
            ROAM_DAILIES_TOMORROW => Ok(open_daily(
                roam_dailies::Date::from_now(&clock_now()).shifted(1),
            )),
            // With a date, go. Without one, ask — which is the whole reason
            // `<leader>ondD` can bind this command rather than needing an
            // action of its own.
            ROAM_DAILIES_GOTO_DATE => Ok(match &ctx.args {
                Args::String(text) if !text.trim().is_empty() => match roam_dailies::parse(text) {
                    // Already validated at parse time; re-checked because the
                    // action seam (the prompt's second hop) reaches the same
                    // helper without going through `parse_ex_args`.
                    Ok(date) => open_daily(date),
                    Err(error) => vec![Effect::Echo(EchoPayload {
                        level: EchoLevel::Warn,
                        text: error,
                    })],
                },
                _ => vec![Effect::OpenPrompt(
                    lattice::plugin_host::types::OpenPromptPayload {
                        prompt: "Journal date (YYYY-MM-DD): ".to_string(),
                        // Pre-filled with today, so the common edit is two
                        // keystrokes on the day rather than typing a date out.
                        initial: roam_dailies::Date::from_now(&clock_now()).title(),
                        on_submit_action: "org-roam-dailies-goto-date-submit".to_string(),
                        buffer_name: None,
                        completion: None,
                    },
                )],
            }),
            // The agenda view is generic host machinery: it builds the
            // multibuffer, walks the files and asks every registered
            // `scanned-excerpt-source` for rows. This plugin does not open it — it rings
            // the doorbell by the provider's name and supplies its own rows
            // through the seam, exactly as before. Only the trigger moved.
            AGENDA_APPLY => Ok(vec![Effect::AppAction(AppEffect::OpenProviderView(
                OpenProviderViewPayload {
                    provider: "agenda".to_string(),
                    argument: match &ctx.args {
                        Args::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                        _ => None,
                    },
                    // OA.11a: `:org-agenda` runs the DEFAULT agenda, so it
                    // names the empty command — explicitly. An empty list
                    // would mean "keep what the view shows", and `:org-agenda`
                    // from a custom view would just refresh that view.
                    scan_args: vec![String::new()],
                },
            ))]),
            cb if babel::is_ex_command(cb) => babel::apply_ex_command(cb, &ctx, doc, tree),
            cb if export::is_ex_command(cb) => export::apply_ex_command(cb, &ctx, doc, tree),
            other => Err(format!("org: unknown ex-command callback {other}")),
        }
    }
}

export!(Component);

/// IM.7 — org's inline-image producer.
///
/// Scans the buffer for `[[file:…]]` links alone on their line and reports one
/// media block per image. The HOST resolves each path against the buffer's
/// directory, reads the file's intrinsic size, decides how many rows it
/// reserves and draws it — this guest only says *what* and *where*.
impl MediaProducer for Component {
    fn media_blocks(ctx: DecorationContext, text: String) -> Result<Vec<MediaBlock>, String> {
        if !inline_images_enabled() {
            // A typed `err`, not an empty list. Empty would mean "I scanned and
            // found none", which the host caches as the answer; this says "I
            // produced nothing this trigger" and the host keeps what it had.
            return Err("org: inline images disabled".to_string());
        }
        if ctx.line_count == 0 {
            return Err("org: empty buffer".to_string());
        }
        Ok(text
            .lines()
            .enumerate()
            .filter_map(|(i, line)| links::image_link(line, i as u32))
            .map(|link| MediaBlock {
                anchor_line: link.line,
                path: link.path,
                alt: link.description,
                // `Contain` — never upscale. An icon stretched across the pane
                // is worse than the icon.
                fit: MediaFit::Contain,
            })
            .collect())
    }
}

/// OM.11 — refile's target list, as a picker source.
///
/// A second seam for this plugin and a deliberately narrow one: it walks and
/// reads the filesystem and never touches the buffer, which is the exact
/// opposite of the grammar seam's shape. The two never meet — `init` runs off
/// the keystroke path in the plugin's own task, and the only thing that
/// crosses back into the editing path is an opaque token.
///
/// Why a source of its own rather than the native `files` picker: `files`
/// accepts by OPENING the chosen file. Refile needs the choice routed back
/// into org's own action, which is what `picker-accept-outcome::invoke-command`
/// is for.
/// The chooser picker's rows: one per `.org` file directly in `args[0]`, each
/// running `args[1]` with `args[2..]` and the file's path.
fn choose_file_candidates(
    args: &[String],
) -> Result<Vec<exports::lattice::plugin_host::picker_source::CandidatePair>, String> {
    let [dir, guess, command, rest @ ..] = args else {
        return Err("org-choose-file: give a folder and the command to run".to_string());
    };
    let folder = chooser::folder(dir);
    let walked =
        host_services::walk(&folder).map_err(|e| format!("org: cannot list {dir}: {e}"))?;
    let mut files = chooser::choices(&folder, walked);
    // The guess first, so `<CR>` takes it.
    if let Some(at) = files.iter().position(|f| f == guess) {
        let first = files.remove(at);
        files.insert(0, first);
    }
    if files.is_empty() {
        return Err(format!("org: no .org files in {dir}"));
    }
    Ok(files
        .into_iter()
        .map(|path| {
            let label = chooser::label(&path).to_string();
            let mut run_with: Vec<lattice::plugin_host::types::ArgValue> = rest
                .iter()
                .cloned()
                .map(lattice::plugin_host::types::ArgValue::String)
                .collect();
            run_with.push(lattice::plugin_host::types::ArgValue::String(path));
            exports::lattice::plugin_host::picker_source::CandidatePair {
                candidate: lattice::plugin_host::types::RawCandidate {
                    insert_text: None,
                    text: label.clone(),
                    display: label,
                    source: Some(CHOOSE_FILE_PICKER.to_string()),
                    kind: lattice::plugin_host::types::CandidateKind::Plain,
                    data: lattice::plugin_host::types::CandidateData::Plain,
                    annotations: Vec::new(),
                    display_spans: Vec::new(),
                },
                routing: lattice::plugin_host::types::RoutingPayload::InvokeCommand(
                    lattice::plugin_host::types::CommandRef {
                        id: command.clone(),
                        args: Args::List(run_with),
                    },
                ),
            }
        })
        .collect())
}

impl PickerSource for Component {
    fn init(
        source: String,
        ctx: lattice::plugin_host::types::PickerContext,
        args: Vec<String>,
    ) -> Result<Vec<exports::lattice::plugin_host::picker_source::CandidatePair>, String> {
        if source == CHOOSE_FILE_PICKER {
            return choose_file_candidates(&args);
        }
        if source == PROPERTY_VALUES_PICKER || source == PROPERTY_VALUES_ETC_PICKER {
            return Ok(property_value_rows(&args));
        }
        // OR.6/OR.9: three sources now share this body. Route first.
        if source == roam_backlinks::BACKLINKS_PICKER {
            return Ok(roam_backlinks::init(&args)?
                .into_iter()
                .map(|(candidate, routing)| {
                    exports::lattice::plugin_host::picker_source::CandidatePair {
                        candidate,
                        routing,
                    }
                })
                .collect());
        }
        if source == capture_drafts::DRAFTS_PICKER {
            return Ok(capture_draft_rows()
                .into_iter()
                .map(|(candidate, routing)| {
                    exports::lattice::plugin_host::picker_source::CandidatePair {
                        candidate,
                        routing,
                    }
                })
                .collect());
        }
        if source == roam_find::FIND_NODE_PICKER {
            return Ok(roam_find::init()?
                .into_iter()
                .map(|(candidate, routing)| {
                    exports::lattice::plugin_host::picker_source::CandidatePair {
                        candidate,
                        routing,
                    }
                })
                .collect());
        }
        if source == roam_insert::INSERT_NODE_PICKER {
            return Ok(roam_insert::init()?
                .into_iter()
                .map(|(candidate, routing)| {
                    exports::lattice::plugin_host::picker_source::CandidatePair {
                        candidate,
                        routing,
                    }
                })
                .collect());
        }
        // `org-refile-targets`' `:maxlevel`, as a picker argument rather than
        // an option: the picker world has no `config` seam, and an argument is
        // per-invocation anyway — `:picker org-refile 5` when you know the
        // heading is deep.
        let max_level = args
            .first()
            .and_then(|a| a.parse::<usize>().ok())
            .unwrap_or(DEFAULT_REFILE_MAX_LEVEL);

        let files = lattice::plugin_host::host_services::walk(&ctx.workspace_root)?;
        let mut pairs = Vec::new();
        for path in files {
            if !path.ends_with(".org") {
                continue;
            }
            // One unreadable file must not fail the picker — the agenda's rule
            // (`scan` returns a `result` and an `err` skips that file), because
            // it is the same failure class. A granted prefix that WASI refused
            // to preopen lands here too, degraded rather than fatal.
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            // OT.8: the outline comes from `parse-file`, so a headline written
            // as an example inside a `#+BEGIN_SRC` block is not offered as a
            // refile destination — and, worse than being offered, is not
            // offered with an insertion line pointing into a code block.
            //
            // The text is still read here. `parse-file` returns structure and
            // no node text, and the labels are headline titles — the same
            // "structure from the tree, characters from the text" split the
            // agenda seam settled with a benchmark (D3).
            //
            // One unparseable file must not fail the picker, so `none` falls
            // back to the text outline rather than skipping the file.
            let lines: Vec<&str> = text.lines().collect();
            let outline = match lattice::plugin_host::tree_sitter::parse_file(&path) {
                Some(snapshot) => {
                    let mut out = Vec::new();
                    headline::outline(&snapshot.root(), &mut out);
                    out
                }
                None => headline::outline_text(&lines),
            };
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            for target in refile::targets_from(&path, &name, &lines, &outline, max_level) {
                pairs.push(
                    exports::lattice::plugin_host::picker_source::CandidatePair {
                        candidate: lattice::plugin_host::types::RawCandidate {
                            insert_text: None,
                            text: target.label.clone(),
                            display: target.label.clone(),
                            source: Some(REFILE_PICKER.to_string()),
                            kind: lattice::plugin_host::types::CandidateKind::Plain,
                            data: lattice::plugin_host::types::CandidateData::Plain,
                            annotations: Vec::new(),
                            // PS.1: unstyled deliberately. A refile target is a
                            // `parent/child/grandchild` PATH, not one headline's
                            // text, so painting it as a title would style the
                            // separators too and claim a structure the row does
                            // not have.
                            display_spans: Vec::new(),
                        },
                        // The routing token IS the invocation. The picker never
                        // interprets it; it hands back whichever one the user
                        // chose, and `accept` below only has to unwrap it.
                        routing: lattice::plugin_host::types::RoutingPayload::InvokeCommand(
                            lattice::plugin_host::types::CommandRef {
                                id: "org-refile-to".to_string(),
                                args: Args::String(refile::encode(&target)),
                            },
                        ),
                    },
                );
            }
        }
        Ok(pairs)
    }

    fn accept(
        source: String,
        _ctx: lattice::plugin_host::types::PickerContext,
        routing: lattice::plugin_host::types::RoutingPayload,
    ) -> Result<lattice::plugin_host::types::PickerAcceptOutcome, String> {
        if source == roam_backlinks::BACKLINKS_PICKER {
            return roam_backlinks::accept(routing);
        }
        if source == roam_insert::INSERT_NODE_PICKER {
            return roam_insert::accept(routing);
        }
        if source == roam_find::FIND_NODE_PICKER {
            return roam_find::accept(routing);
        }
        if source == PROPERTY_VALUES_PICKER || source == PROPERTY_VALUES_ETC_PICKER {
            return property_value_accept(routing);
        }
        if source == capture_drafts::DRAFTS_PICKER {
            return match routing {
                lattice::plugin_host::types::RoutingPayload::InvokeCommand(cmd) => {
                    Ok(lattice::plugin_host::types::PickerAcceptOutcome::InvokeCommand(cmd))
                }
                _ => Err("org: the drafts picker got a routing token it did not emit".to_string()),
            };
        }
        match routing {
            lattice::plugin_host::types::RoutingPayload::InvokeCommand(cmd) => {
                Ok(lattice::plugin_host::types::PickerAcceptOutcome::InvokeCommand(cmd))
            }
            // A routing token this source did not emit. Refusing is right:
            // acting on someone else's token would refile a subtree somewhere
            // nobody chose.
            _ => Err("org: refile got a routing token it did not emit".to_string()),
        }
    }
}

/// OM.8 — toggle the checkbox on the cursor's line, and bring every ancestor
/// cookie up to date.
///
/// **One edit spanning the whole affected range**, not one per line. Ticking
/// `milk` under `* Shopping [1/3]` changes two lines, and a single `u` must
/// put both back — a half-undone list showing `[2/3]` above one ticked box is
/// a worse state than either end.
///
/// Consumes the key rather than declining when there is no checkbox: it is
/// reached through `C-c C-c`, whose whole job is to act on what is at point,
/// and there is nothing beneath it here to fall through to.
/// OX.2 — `C-c C-x C-b`: drive every box it reaches to ONE state.
///
/// Org's `org-toggle-checkbox`, and a different verb from `C-c C-c`:
///
/// | | `C-c C-c` | `C-c C-x C-b` |
/// |---|---|---|
/// | one item | toggles it | toggles it |
/// | a region | — | drives all to one |
/// | a headline | dispatches on the headline | drives the whole subtree to one |
///
/// The reference state is org's: `[ ]` if the first box it finds is ticked,
/// else `[X]`. Taken from the FIRST box rather than from the cursor line,
/// because on a headline the cursor is not on a box at all.
///
/// **This is the escape hatch OX.1 requires.** A parent's box is derived from
/// its children and therefore cannot be ticked directly; without a way to set
/// the children en masse, a long list could only be completed one line at a
/// time. Org has exactly this key for exactly this reason.
///
/// Items with NO box are left alone. Org adds boxes only under `C-u`, and
/// putting one on every bullet in a subtree because the user wanted to tick
/// three would be a much larger edit than the key implies.
fn toggle_checkbox_set(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let cb = checkbox::Checkboxes::new(tree, &line, doc.line_count());

    // The span: a region, else the subtree under the headline the cursor is
    // in, else just this line. Org's three cases, in org's order.
    let (lo, hi) = match region_lines(ctx).filter(|(lo, hi)| lo != hi) {
        Some(span) => span,
        None => {
            let hl = headline::Headlines::new(tree, &line, doc.line_count());
            match hl.enclosing(ctx.cursor.line) {
                // On or under a headline, the whole subtree — which is what
                // makes this reach a list the cursor is not inside.
                Some((start, _)) => (start, hl.subtree_end(start)),
                None => (ctx.cursor.line, ctx.cursor.line),
            }
        }
    };

    let boxes: Vec<u32> = (lo..=hi).filter(|&n| cb.item_at(n).is_some()).collect();
    let Some(&first) = boxes.first() else {
        return vec![Effect::None];
    };
    // Org's reference: unticked unless the first box is already ticked.
    let reference = match cb.item_at(first).map(|i| i.state) {
        Some(checkbox::Check::On) => checkbox::Check::Off,
        _ => checkbox::Check::On,
    };

    let mut rewritten: Vec<(u32, String)> = Vec::new();
    for n in &boxes {
        let Some(text) = line(*n) else { continue };
        if let Some(set) = checkbox::set_state(&text, reference) {
            if set != text {
                rewritten.push((*n, set));
            }
        }
    }
    if rewritten.is_empty() {
        return vec![Effect::None];
    }
    // Derivation and cookies are the toggle's, reached through the same helper
    // so the two verbs cannot drift about what a parent's box means.
    derive_and_recount(&cb, &line, *boxes.last().unwrap_or(&first), &mut rewritten);
    write_rewritten(ctx, &line, rewritten)
}

fn toggle_checkbox(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let at = ctx.cursor.line;
    // OT.6: the tree decides what is a list item. A `- [ ] example` line
    // between `#+BEGIN_SRC` and `#+END_SRC` is block text, and indentation
    // cannot say so — the text path both toggles it and counts it into the
    // enclosing cookie.
    let cb = checkbox::Checkboxes::new(tree, &line, doc.line_count());

    // OX.3: ONE box, the one at point.
    //
    // This took a region until the `<C-Space>` binding was retired. OS.10 had
    // it flip every box in a Visual region from its OWN state, reasoning that
    // "`<C-Space>` means toggle, and forcing a mixed region to all-ticked
    // would be a different verb wearing the same key". That reasoning was
    // sound and the chord it defended was not org's — org's region verb is
    // `C-c C-x C-b`, which drives every box to one state
    // (`toggle_checkbox_set`). With no Visual binding left, the region branch
    // here was reachable from nothing.
    let (Some(text), Some(item)) = (doc.line(at), cb.item_at(at)) else {
        return vec![Effect::None];
    };
    let Some(flipped) = checkbox::set_state(&text, checkbox::toggled(item.state)) else {
        return vec![Effect::None];
    };
    let mut rewritten: Vec<(u32, String)> = vec![(at, flipped)];

    derive_and_recount(&cb, &line, at, &mut rewritten);
    write_rewritten(ctx, &line, rewritten)
}

/// OX.1 — recompute every line whose box or cookie is a FUNCTION of what just
/// changed, deepest first.
///
/// `anchor` is the deepest line the edit touched; its ancestors are what the
/// change can reach. The lines ALREADY rewritten come first and that is not
/// incidental: one of them may be a PARENT, and org recomputes every parent in
/// the list rather than only those above the edit
/// (`org-list-struct-fix-box` walks `parent-list` sorted by decreasing
/// indentation). That is what makes a parent's box read-only — you set it, and
/// it is immediately recomputed from children that did not move.
///
/// Deepest-first for org's reason: a parent's new box is an input to ITS
/// parent's box and to the grandparent's cookie. The other order would compute
/// each level from the pre-edit state one below it.
///
/// Shared by both toggle verbs so they cannot drift about what a parent's box
/// means.
fn derive_and_recount(
    cb: &checkbox::Checkboxes,
    line: &impl Fn(u32) -> Option<String>,
    anchor: u32,
    rewritten: &mut Vec<(u32, String)>,
) {
    let already: Vec<u32> = rewritten.iter().map(|(n, _)| *n).rev().collect();
    let parents: Vec<checkbox::Parent> = already
        .iter()
        .filter_map(|&n| cb.as_parent(n))
        .chain(cb.ancestors(anchor))
        .collect();
    for parent in parents {
        // Structure from the locator, state from the buffer AS IT WILL BE —
        // the toggled lines included, or a cookie lags one keypress behind the
        // box it counts. Read through `after` rather than `line` so a deeper
        // pass's rewrite is visible to a shallower one, and take the LAST
        // rewrite of a line for the same reason the write-out does.
        let after = |n: u32| -> Option<String> {
            rewritten
                .iter()
                .rev()
                .find(|(i, _)| *i == n)
                .map(|(_, t)| t.clone())
                .or_else(|| line(n))
        };
        let Some(before) = after(parent.line()) else {
            continue;
        };
        let child_lines = cb.child_item_lines(parent);
        let mut text = before.clone();
        // The box, from the children. `None` leaves it alone — a parent whose
        // children carry no boxes keeps whatever the user wrote. A headline
        // has no box for `set_state` to rewrite and falls through to its
        // cookie.
        let states = child_lines
            .iter()
            .filter_map(|&n| after(n).as_deref().and_then(checkbox::parse_item))
            .map(|i| i.state);
        if let Some(derived) = checkbox::derive_state(states) {
            if let Some(with_box) = checkbox::set_state(&text, derived) {
                text = with_box;
            }
        }
        // Then the cookie, over the SAME text — a line can carry both
        // (`- [-] parent [1/2]`), and computing them into separate strings
        // would have the second discard the first.
        let (done, total) = checkbox::tally_lines(&child_lines, after);
        if let Some(updated) = checkbox::update_cookie(&text, done, total) {
            text = updated;
        }
        if text != before {
            rewritten.push((parent.line(), text));
        }
    }
}

/// OX.1 — write a set of line rewrites out as ONE edit.
///
/// One edit rather than several so a single `u` reverses the whole thing: a
/// half-undone list showing `[2/3]` above one ticked box is worse than either
/// end state.
///
/// **The LAST rewrite of a line wins, not the first.** A line can be written
/// twice in one pass — the user toggles a parent, and the derivation then
/// recomputes that same line from children that did not move. Taking the first
/// returned the toggle and discarded the derivation, which is precisely the
/// "a parent cannot be ticked directly" rule failing to hold.
fn write_rewritten(
    ctx: &ActionContext,
    line: &impl Fn(u32) -> Option<String>,
    rewritten: Vec<(u32, String)>,
) -> Vec<Effect> {
    let Some(top) = rewritten.iter().map(|(i, _)| *i).min() else {
        return vec![Effect::None];
    };
    let Some(bottom) = rewritten.iter().map(|(i, _)| *i).max() else {
        return vec![Effect::None];
    };
    let Some(last_text) = line(bottom) else {
        return vec![Effect::None];
    };
    let body: Vec<String> = (top..=bottom)
        .map(|i| {
            rewritten
                .iter()
                .rev()
                .find(|(j, _)| *j == i)
                .map(|(_, t)| t.clone())
                .or_else(|| line(i))
                .unwrap_or_default()
        })
        .collect();

    replace_lines(
        ctx,
        top,
        bottom,
        last_text.len() as u32,
        body.join(
            "
",
        ),
        ctx.cursor,
    )
}

/// OE.3 — `C-c C-c`, emacs' `org-ctrl-c-ctrl-c`: act on the thing at point.
///
/// The most-pressed key in org, and the one surface where a key's meaning is
/// the CONTEXT rather than the chord. Two arms here; the rest live on the
/// modes that own what they act on (`focused-surface.md`'s sibling argument:
/// a guest cannot invoke a registered command, so `table-mode` binds this
/// chord itself and declines outside a table — OE.4).
///
/// | Context | Does |
/// |---|---|
/// | Checkbox item | toggle it, updating every ancestor cookie |
/// | Headline | set tags |
/// | Anything else | say so |
///
/// **The arms CALL the bodies, they do not reimplement them.**
/// `toggle_checkbox` and `set_tags_prompt` are the same functions the other
/// entry points reach — `set_tags_prompt` is also `<C-c><C-q>`'s, and
/// `toggle_checkbox` is reached only from here since OX.3 retired
/// `<C-Space>`. Two spellings of one verb that could drift is the thing this
/// file avoids everywhere else.
///
/// **No statistics-cookie arm**, and the slice plan said there would be one.
/// Emacs spells that `C-c #` (`org-update-statistics-cookies`), and a cookie
/// lives on a headline or on a parent list item — both of which already have
/// an arm here, and the toggle already rewrites every ancestor's cookie as a
/// side effect. A third arm would have been inventing a binding org does not
/// have.
///
/// **The fallback is a message, not silence.** Emacs answers `C-c C-c can do
/// nothing useful at this location`; a key that does nothing is
/// indistinguishable from one that is unbound, which is the failure class
/// this codebase keeps paying for.
fn ctrl_c_ctrl_c(ctx: &ActionContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let line = |n: u32| doc.line(n);
    let at = ctx.cursor.line;

    // A checkbox first: `item_at` already requires a real `[ ]` box, so a
    // plain bullet falls through rather than toggling nothing.
    let cb = checkbox::Checkboxes::new(tree, &line, doc.line_count());
    if cb.item_at(at).is_some() {
        return toggle_checkbox(ctx, doc, tree);
    }

    // Then the headline — the line ITSELF, not the subtree it encloses.
    // `enclosing` answers for every line under a headline, and `C-c C-c` in
    // the body of an entry is not "set the entry's tags" in emacs either.
    let hl = headline::Headlines::new(tree, &line, doc.line_count());
    if hl.enclosing(at).is_some_and(|(start, _)| start == at) {
        return set_tags_prompt(ctx, doc, tree);
    }

    vec![Effect::Echo(EchoPayload {
        level: EchoLevel::Warn,
        text: "org: C-c C-c has nothing to do here".to_string(),
    })]
}

/// OM.9 — step the timestamp component under the cursor.
///
/// **This one DECLINES**, and it is the only action in the plugin that
/// should. `<C-a>` / `<C-x>` are vim's increment / decrement: a genuinely
/// SHARED chord with a real meaning to fall through to. Off a timestamp the
/// user means the builtin, and `Effect::Declined` re-resolves to it —
/// so `<C-a>` on `count: 41` still gives `42` inside an org buffer.
///
/// Contrast every `<leader>o…` action, which consumes: those are org's alone
/// and have nothing beneath them, and declining would run their trailing key
/// as an unrelated command.
///
/// A single-key chord, so the fall-through resolves cleanly — the multi-key
/// hazard that made `<leader>oJ` run vim's `J` does not arise here.
fn step_timestamp(ctx: &ActionContext, doc: &Document, delta: i64) -> Vec<Effect> {
    let Some(text) = doc.line(ctx.cursor.line) else {
        return vec![Effect::Declined];
    };
    let Some(stamp) = timestamp::stamp_at(&text, ctx.cursor.byte as usize) else {
        return vec![Effect::Declined];
    };
    let part = timestamp::part_at(&text, &stamp, ctx.cursor.byte as usize);
    let updated = timestamp::step(&text, &stamp, part, delta);
    if updated == text {
        return vec![Effect::Declined];
    }
    replace_lines(
        ctx,
        ctx.cursor.line,
        ctx.cursor.line,
        text.len() as u32,
        updated,
        ctx.cursor,
    )
}

/// OM.10 — open the link under the cursor.
///
/// Four destinations: a file opens as a buffer, a URL goes to the system
/// handler, an internal `[[*Headline]]` moves the cursor, and an `id:`
/// reference reports that there is no index to resolve it against.
///
/// `on_miss` is what to answer when the cursor is not inside a link, and
/// it is a parameter because the two chords bound to this need opposite
/// answers — see [`FOLLOW_LINK`].
///
/// The internal case searches THIS buffer only, which is what org means by
/// `*Headline`, and matches the title exactly — a fuzzy match that jumped to
/// the wrong heading would be worse than not jumping. A reference that
/// resolves to nothing echoes rather than moving the cursor somewhere
/// arbitrary.
fn open_link(ctx: &ActionContext, doc: &Document, on_miss: Effect) -> Vec<Effect> {
    let Some(text) = doc.line(ctx.cursor.line) else {
        return vec![on_miss];
    };
    let Some(link) = links::link_at(&text, ctx.cursor.byte as usize) else {
        return vec![on_miss];
    };
    match link.target {
        links::Target::File(path) => vec![Effect::OpenBufferAt(
            lattice::plugin_host::types::OpenBufferAtPayload {
                path: Some(links::resolve_against_buffer(doc.path().as_deref(), &path)),
                position: Position { line: 0, byte: 0 },
                force: false,
                content: None,
                activate_minor: None,
            },
        )],
        // The host decides what "open" means for a URI — this guest neither
        // spawns a process nor touches the network.
        links::Target::Uri(uri) => vec![Effect::OpenExternalUri(uri)],
        links::Target::Headline(title) => {
            let line = |n: u32| doc.line(n);
            let keywords = todo_keywords();
            match links::find_headline(line, doc.line_count(), &title, &keywords) {
                Some(target) => vec![Effect::CursorMove(Position {
                    line: target,
                    byte: 0,
                })],
                None => vec![Effect::Echo(lattice::plugin_host::types::EchoPayload {
                    level: lattice::plugin_host::types::EchoLevel::Warn,
                    text: format!("org: no headline named \"{title}\""),
                })],
            }
        }
        // OR.8: resolved through the index OL.1 was waiting for.
        links::Target::Id(id) => follow_id(&id),
    }
}

/// OR.8 — `:org-roam-id-create`: give the headline at point an `:ID:`.
///
/// **Already has one ⇒ a no-op with a message, not an error and not a second
/// drawer.** Running this twice is something a user does, and org cannot read a
/// headline carrying two `:PROPERTIES:` blocks — so the check is
/// [`roam_index::id_drawer_insert`]'s job and it answers `None` here.
///
/// The insert is ONE edit at the start of a line, which is what keeps it
/// composable with the existing drawer case: an entry that already has a
/// drawer without an `:ID:` gets the line added inside it rather than a second
/// drawer opened above it.
///
/// The new node does not appear in the index until the file is SAVED and the
/// watcher sees it — the same rule §5.2 sets for a created note, and the reason
/// an abandoned edit never enters the index.
/// OR.7c: where a NEW roam note lives — `<dir>/<stamp>-<slug>.org`.
///
/// Extracted when `:org-roam-create-and-insert` became the second caller.
/// Copying the four lines would have been shorter and is exactly the shape
/// that drifts: two commands that name the same note differently produce two
/// files for one title, and nothing about either looks wrong on its own.
fn roam_new_note_path(dir: &str, title: &str) -> String {
    let slug = roam_find::slug(title);
    let stamp = roam_file_stamp();
    let name = if slug.is_empty() {
        // A title of pure punctuation still gets a file, named by its
        // timestamp alone — refusing would be the picker declining a title the
        // user deliberately typed.
        format!("{stamp}.org")
    } else {
        format!("{stamp}-{slug}.org")
    };
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// OR.7c: put `text` where the caret is.
///
/// An insert is a `Replace` over an EMPTY range, which is how every other
/// insert in this file is written (`id_create`'s drawer, the checkbox toggles).
///
/// **The caret is left before the inserted text, not after it**, and that is
/// the one thing here worth arguing about. Org-roam leaves you after the link
/// so you can keep typing the sentence, and that is what this does: the edit
/// applies at the cursor and the host advances it past the insertion, which is
/// the ordinary behaviour of an insert at a point. Passing `cursor: None` is
/// what asks for that — naming a position would PIN the caret and undo it.
fn insert_at_cursor(ctx: &ExCommandContext, text: &str) -> Effect {
    Effect::ApplyEdit(lattice::plugin_host::types::ApplyEditPayload {
        target: ctx.buffer_id,
        edit: Edit {
            range: Range {
                start: ctx.cursor,
                end: ctx.cursor,
            },
            kind: EditKind::Replace(text.to_string()),
        },
        cursor: None,
    })
}

fn id_create(ctx: &ExCommandContext, doc: &Document, tree: Option<&TreeSnapshot>) -> Vec<Effect> {
    let warn = |text: String| {
        vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text,
        })]
    };
    let read = |n: u32| doc.line(n);
    let view = headline::Headlines::new(tree, &read, doc.line_count());
    let Some((line, _)) = view.enclosing(ctx.cursor.line) else {
        return warn("org-roam: not inside a headline — `:ID:` goes on an entry".to_string());
    };
    let id = match host_services::new_uuid() {
        Ok(id) => id,
        // Refuses rather than degrades, for `:org-roam-create-node`'s reason:
        // an `:ID:` is written into the user's file and outlives the session,
        // so an empty one is worse than none.
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    let Some((at, drawer)) = roam_index::id_drawer_insert(&read, line, &id) else {
        return warn("org-roam: this entry already has an `:ID:`".to_string());
    };
    vec![Effect::ApplyEdit(
        lattice::plugin_host::types::ApplyEditPayload {
            target: ctx.buffer_id,
            edit: Edit {
                range: Range {
                    start: Position { line: at, byte: 0 },
                    end: Position { line: at, byte: 0 },
                },
                // `edit-kind` has one arm — an insert is a Replace over an
                // empty range, which is how every other insert here is written.
                kind: EditKind::Replace(drawer),
            },
            // The caret stays on the headline it just identified. Following the
            // drawer down would move the user off the thing they acted on.
            cursor: Some(Position { line, byte: 0 }),
        },
    )]
}

/// OR.10 — open one day's journal entry, creating it if it is not there.
///
/// ## Existence is answered by `read-file`, not guessed
///
/// The roam index would be the tempting source — it has walked the corpus and
/// knows every file it saw. It is the wrong one: the index lags the filesystem
/// by a watcher debounce, so a journal created seconds ago reads as absent, and
/// "absent" here means *append the header again* to a file that already has
/// one. `host-services.read-file` is the fresh answer and, per its own doc
/// comment, is reachable from this seam precisely because a guest's WASI view
/// is not.
///
/// A read that fails for a reason other than absence — a revoked `fs:read`
/// grant, a permission bit — lands on the create path. That is deliberate: the
/// create path APPENDS (`FileAnchor::End`), so the worst case is a duplicated
/// header at the end of a file the user can see and delete, rather than
/// anything lost. Guessing the other way and refusing to open would make an
/// unreadable journal unreachable.
///
/// ## A new daily is a node, because the corpus's are
///
/// All eight dailies in the reference corpus carry a file-level `:ID:`, which
/// emacs's *default* dailies template does not write — the user's own template
/// does. Writing one matters beyond matching: without an id a journal entry
/// cannot be linked to, and linking a day to what happened on it is most of
/// what a journal is for. So this reuses `new_node_text`, which is the same
/// body `:org-roam-create-node` writes and the same one OR.4's extraction reads
/// back.
fn open_daily(date: roam_dailies::Date) -> Vec<Effect> {
    let Some(path) = roam_dailies::path(&date) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: roam_scan::not_configured(),
        })];
    };
    if host_services::read_file(&path).is_ok() {
        return vec![Effect::OpenBuffer(
            lattice::plugin_host::types::OpenBufferPayload {
                path: Some(path),
                force: false,
            },
        )];
    }
    let id = match host_services::new_uuid() {
        Ok(id) => id,
        // Refuses rather than degrades, for `:org-roam-create-node`'s reason:
        // an `:ID:` is written into the user's file and outlives the session,
        // so an empty one is worse than no entry.
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    // ONE effect and no trailing echo, for `:org-roam-create-node`'s reason:
    // `WriteToFile` reports its own failure by setting the message, and an
    // `Echo` after it would overwrite exactly that — so a refused write would
    // look like a successful one. The opened buffer IS the feedback.
    vec![Effect::WriteToFile(WriteToFilePayload {
        path,
        anchor: lattice::plugin_host::types::FileAnchor::End,
        text: roam_find::new_node_text(&id, &date.title()),
        cut: None,
        // The ONE site that asks. `daily/` is named by an option with a
        // default and is never typed by the user, so it is part of the
        // layout org owns — and without it the very first
        // `:org-roam-dailies-today` on a fresh corpus fails, which is
        // the one use where the feature has to work.
        create_parents: true,
        // OC.9: not saved, for `org-roam-create-node`'s reason — the daily
        // opens in front of the user to be written in.
        save: false,
    })]
}

/// `<Tab>` — cycle whatever fold the cursor is ON.
///
/// ## Any fold, not only a headline
///
/// This used to fire only on a headline and decline everywhere else, so
/// `<Tab>` on a `:PROPERTIES:` drawer or a `#+BEGIN_SRC` line fell through to
/// the builtin and did nothing org-ish. That was a gap rather than a policy:
/// `queries/folds.scm` has always captured `(drawer)`, `(property_drawer)`,
/// `(block)`, `(dynamic_block)`, `(list)`, `(table)` and `(latex_env)`
/// alongside `(section)`, and the host's `do_cycle_fold_at_cursor` matches the
/// innermost fold with `|_| true` — it never cared what kind it was. Only this
/// gate did.
///
/// ## The rule is "starts here", not "is inside"
///
/// A fold cycles when the cursor is on the line that OPENS it, which is emacs's
/// rule and preserves the one OT.4 argued for: inside a source block the block
/// began on an earlier line, so this declines and `<Tab>` keeps its native
/// meaning where a user is editing code. On the `#+BEGIN_SRC` line itself it
/// now folds, which is what was missing.
///
/// ## Two conditions beyond the kind
///
/// **Multi-line**, because the fold pipeline drops single-line captures
/// ("nothing to hide"). Without this check the guest would claim a fold the
/// host cannot find, and `do_cycle_fold_at_cursor` falls back to the GLOBAL
/// cycle when it finds nothing — so a `<Tab>` on an unfoldable line would fold
/// the entire buffer. A wrong answer that big is worse than declining.
///
/// **Probed at the first non-blank column**, not column 0: a node that starts
/// after indentation does not contain column 0, so the walk would land in
/// whatever encloses it and miss the drawer entirely. That is OT.6's lesson,
/// which cost every indented checkbox list once.
fn cycle_at_cursor(
    ctx: &ActionContext,
    doc: &Document,
    tree: Option<&TreeSnapshot>,
) -> Vec<Effect> {
    let read = |n: u32| doc.line(n);
    let here = ctx.cursor.line;

    // Mirrors `queries/folds.scm`. The two lists must agree: a kind here that
    // the query does not capture claims a fold the host cannot find (and gets
    // the global cycle), and a kind the query captures but this omits is a fold
    // `<Tab>` silently refuses to touch — the bug being fixed.
    const FOLDABLE: [&str; 8] = [
        "section",
        "block",
        "dynamic_block",
        "drawer",
        "property_drawer",
        "list",
        "table",
        "latex_env",
    ];

    if let Some(snapshot) = tree {
        let text = read(here).unwrap_or_default();
        let col = (text.len() - text.trim_start().len()) as u32;
        let kinds: Vec<String> = FOLDABLE.iter().map(|k| (*k).to_string()).collect();
        if let Some(node) = snapshot.enclosing(
            Position {
                line: here,
                byte: col,
            },
            &kinds,
        ) {
            let range = node.byte_range();
            let opens_here = range.start.line == here;
            let multi_line = tree::last_content_line(&range) > range.start.line;
            if opens_here && multi_line {
                return vec![Effect::AppAction(AppEffect::CycleFoldAtCursor)];
            }
        }
        return vec![Effect::Declined];
    }

    // No tree — the text fallback can only recognise a headline, which is what
    // this did for every kind before. Degraded rather than wrong.
    let hl = headline::Headlines::new(tree, &read, doc.line_count());
    if hl.is_headline(here) {
        vec![Effect::AppAction(AppEffect::CycleFoldAtCursor)]
    } else {
        vec![Effect::Declined]
    }
}

/// OR.9 — open the backlinks picker for the node the cursor is in.
///
/// Resolving the node happens here rather than in the picker because the
/// picker seam has neither a cursor nor the document — `init` gets args and a
/// `picker-context`. So this reads the buffer, finds the innermost node
/// containing the cursor, and passes its id across as the picker's argument.
///
/// **Not in a node is a message, not an empty picker.** "Nothing links here"
/// and "you are not in a note" look identical in an empty list and have
/// entirely different fixes — `find_node`'s unconfigured case makes the same
/// distinction for the same reason.
fn backlinks_at_point(ctx: &ExCommandContext, doc: &Document) -> Vec<Effect> {
    let read = |n: u32| doc.line(n);
    let Some(id) = roam_backlinks::node_id_at(&read, doc.line_count(), ctx.cursor.line) else {
        return vec![Effect::Echo(EchoPayload {
            level: EchoLevel::Warn,
            text: "org-roam: not inside a node — no `:ID:` on this entry or its file".to_string(),
        })];
    };
    vec![Effect::OpenPicker(
        lattice::plugin_host::types::OpenPickerPayload {
            source: roam_backlinks::BACKLINKS_PICKER.to_string(),
            args: vec![id],
            // PC.1: org's pickers build their candidate sets from org's own
            // configuration (`org.roam-directory`, the refile targets) and
            // never read the picker's workspace root, so there is nothing here
            // to override. `none` is exactly today's behaviour.
            root: None,
            // PC.11: nor is anything waiting for a value — the backlinks
            // picker acts on its accept rather than answering a caller.
            fill_action: None,
            query: None,
        },
    )]
}

/// OR.8 — follow an `[[id:…]]` link through the roam index.
///
/// One exact-key `get` (`roam_index::node`), never a walk of `nodes` — this is
/// the keystroke path, and the separate `n/<id>` key exists precisely so that
/// `<CR>` costs a lookup rather than a 90 KB decode.
///
/// **Three failures, three different messages**, because they send the reader
/// to three different places: roam is not configured (set the option), the
/// index is empty (run `:org-roam-sync`), or the id is genuinely absent (the
/// link is broken). OL.1's single "no id index" message could not distinguish
/// a broken link from an absent feature, which is the reason it said so
/// explicitly rather than saying "cannot open".
///
/// Jumps to file AND line, so a headline node lands on its headline rather than
/// at the top of a file it shares with other nodes — 19% of the reference
/// corpus is headline nodes, and every one of them would otherwise arrive in
/// the wrong place.
fn follow_id(id: &str) -> Vec<Effect> {
    let warn = |text: String| {
        vec![Effect::Echo(lattice::plugin_host::types::EchoPayload {
            level: lattice::plugin_host::types::EchoLevel::Warn,
            text,
        })]
    };
    if roam_scan::roam_directory().is_none() {
        return warn(format!(
            "org: [[id:{id}]] needs a note directory — set `org.roam-directory`"
        ));
    }
    match roam_index::node(id) {
        Some(node) => vec![Effect::OpenBufferAt(
            lattice::plugin_host::types::OpenBufferAtPayload {
                path: Some(node.file),
                position: Position {
                    line: node.line,
                    byte: 0,
                },
                force: false,
                content: None,
                activate_minor: None,
            },
        )],
        None if roam_index::is_empty() => warn(format!(
            "org: the roam index is empty, so [[id:{id}]] cannot be resolved — run `:org-roam-sync`"
        )),
        None => warn(format!("org: no note with id {id}")),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// OC.3 — the capture menu
// ─────────────────────────────────────────────────────────────────────────────

/// The name `Effect::OpenTransient` addresses this menu by, and what the host
/// registers it under (it comes from `id()` below, so the host never learns it
/// statically).
const CAPTURE_TRANSIENT: &str = "org-capture";

/// The capture menu: one row per template, keyed the way the template says.
///
/// This is what makes a nine-template set usable. Before it, capture could
/// offer exactly one template, because a chord carries no way to say WHICH —
/// the whole reason `plugin-transients.md` exists.
///
/// **Built per open, never cached.** A menu row's set comes from
/// `org.capture-templates`, and `:set` must take effect on the next `<leader>oc`.
/// The seam calls `build` per open for exactly this reason.
///
/// **Each row carries the template's key in its own args** — the per-row slot
/// TR.2a added. One action, N rows, and the key you pressed is what decides
/// which template runs. Without it org would need one registered command per
/// template, and templates are an option read at capture time, not at load.
/// TK.6 — the TODO state menu, one row per configured keyword.
///
/// **Built per open, never cached**, for the same reason the capture menu is:
/// the rows come from `org.todo-keywords`, and a `:set` must take effect on
/// the next press. Unlike the per-keyword COLOURS — which resolve at load
/// because `register-element` drains once — this side of the option is live.
///
/// A keyword with no `(k)` still appears, reachable by motion. A menu that
/// cannot reach a state the file already contains is worse than a menu with a
/// gap in its shortcuts, and dropping it would make the menu disagree with the
/// buffer.
/// OA.12 — the agenda dispatcher: one row per configured agenda, plus the
/// built-in one.
///
/// **Built per open, never cached**, for the capture and TODO menus' reason:
/// the rows come from `org.agenda-custom-commands`, and a `:set` must take
/// effect on the next press.
///
/// **The built-in agenda is always a row**, and always first. It is what
/// `<leader>oa` opened before OA.13 moved that chord to this menu, so a
/// dispatcher without it would take a working agenda away from every user who
/// has configured no commands — which is nearly all of them. It sends an empty
/// key, which `agenda_custom_commands::resolve` already reads as "no command
/// named".
///
/// **An unconfigured user still gets a menu**, rather than an error. This is
/// the one place org's menus differ from `todo_menu`, which errs when there are
/// no keywords, and the difference is not an oversight: a TODO menu with no
/// states can do nothing at all, whereas an agenda dispatcher with no custom
/// commands can still open the agenda. A menu that refuses to open when it has
/// a working row is worse than a short menu.
/// `org.agenda-span`, falling back to the compiled-in default when unset or
/// not a number.
fn agenda_span_days() -> u32 {
    option_or("agenda-span", DEFAULT_AGENDA_SPAN)
        .trim()
        .parse::<u32>()
        .unwrap_or_else(|_| {
            DEFAULT_AGENDA_SPAN
                .parse()
                .expect("the compiled-in default parses")
        })
}

fn agenda_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        Args as WitArgs, TransientAction, TransientGroup, TransientItem, TransientItemKind,
        TransientSpec,
    };

    let span = agenda_span_days();
    // An unusable set costs the ROWS it describes, never the menu: the built-in
    // agenda is still reachable, and the footer says what went wrong. Erring
    // here would mean a typo in one command's `when` left you unable to open
    // any agenda at all.
    let parsed = agenda_custom_commands::read(span);

    let mut items: Vec<TransientItem> = Vec::new();
    // `a` rather than `<Space>`: emacs's `C-c a a` is the built-in agenda, and
    // this menu is reached by the same `a`, so the second press repeating it is
    // the muscle memory people arrive with.
    items.push(TransientItem {
        key: vec!["a".to_string()],
        label: "Agenda".to_string(),
        description: "the built-in blocks".to_string(),
        kind: TransientItemKind::Action(TransientAction {
            command: "org-agenda-command".to_string(),
            args: WitArgs::String(String::new()),
        }),
    });

    let mut footer = None;
    match &parsed {
        Ok(set) => {
            for c in &set.commands {
                items.push(TransientItem {
                    key: vec![c.key.clone()],
                    label: c.description.clone(),
                    description: format!(
                        "{} block{}",
                        c.sections.len(),
                        if c.sections.len() == 1 { "" } else { "s" }
                    ),
                    kind: TransientItemKind::Action(TransientAction {
                        command: "org-agenda-command".to_string(),
                        args: WitArgs::String(c.key.clone()),
                    }),
                });
            }
            // What the set could not use is named in the FOOTER rather than
            // dropped in silence — the capture menu's rule, and this is the one
            // place a missing row is noticeable, because the user is looking at
            // the menu and counting.
            if !set.skipped.is_empty() {
                footer = Some(format!("skipped: {}", set.skipped.join("; ")));
            }
        }
        // `Unset` is the ordinary case and says nothing; a broken set says so
        // here, which is the one channel that reaches the user BEFORE they have
        // opened an agenda. The section-title notice only lands after.
        Err(e) => footer = e.notice(),
    }

    // A menu with no way out is a trap. `q` is the transient's own convention.
    items.push(TransientItem {
        key: vec!["q".to_string()],
        label: "quit".to_string(),
        description: String::new(),
        kind: TransientItemKind::Dismiss,
    });

    Ok(TransientSpec {
        title: "Agenda".to_string(),
        groups: vec![TransientGroup {
            label: String::new(),
            items,
        }],
        footer,
    })
}

/// OA.18 — the view dispatch: how the open agenda is being SHOWN.
///
/// Emacs' `org-agenda-view-mode-dispatch`, whose letters this reuses exactly —
/// `d`ay, `w`eek, `m`onth, `y`ear, `l`og, `r`eport. A hand that has typed
/// `v d` in emacs types `gD d` here and gets the same view.
///
/// **Fixed rows, and the only menu of org's that reads no option.** Every row
/// names an action that is already registered, so the menu adds no behaviour
/// and cannot drift from the chords: the `d` here and `f` / `b` / `.` next to
/// it are one code path. That is also why it cannot fail — there is no
/// `Err` arm, unlike the capture and TODO menus, which err when what they
/// enumerate is unconfigured.
///
/// **Two groups, because the rows answer different questions.** How much time
/// am I looking at, versus what extra content is on. Emacs runs them together
/// in one prompt line; a menu has room to say which is which.
///
/// **No row shows its own on/off state**, and that is deliberate rather than
/// unfinished. Log mode's state is derivable here (OA.28's `view-args` carries
/// the `log=` argument), the clock
/// report's is not — it is a NATIVE mode and the guest has no query for mode
/// state at all. One row reporting state beside one that cannot is worse than
/// neither reporting it: the silent row reads as "off". Emacs shows no state
/// either.
///
/// **The clock-report row names a HOST action**, `scan-view-clockreport-mode`'s
/// own toggle. Not org's to re-declare: the report is generic over any scan
/// view that reports clock spans (OA.16), and a second org-side toggle would be
/// a second writer of one switch.
/// OA.30 — `x`: what to do to the marked rows.
///
/// ONE verb today. Org's own prompt offers nine (`$` archive, `A` archive to
/// sibling, `t` todo, `+`/`-` tag, `s` schedule, `d` deadline, `r` refile,
/// `S` scatter, `f` function), and the eight not here are not stubs on the
/// menu: a row that opens nothing is the class of bug this tree keeps paying
/// for (OA.18's missing time-grid row says the same). They are follow-ups, and
/// each needs the single-entry verb to be reachable from a row's SOURCE
/// document first — which `t` is and the rest are not yet.
///
/// The footer names how many rows are marked. It reads the count from the
/// plugin store rather than being told: a transient is built on its own seam,
/// with its own memory, and the store is the one thing all three seams of this
/// feature can see.
fn agenda_bulk_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        Args as WitArgs, TransientAction, TransientGroup, TransientItem, TransientItemKind,
        TransientSpec,
    };

    let marked = host_services::store_keys(agenda_marks::MARK_PREFIX).len();
    Ok(TransientSpec {
        title: "Bulk action".to_string(),
        groups: vec![TransientGroup {
            label: String::new(),
            items: vec![
                TransientItem {
                    key: vec!["t".to_string()],
                    label: "todo".to_string(),
                    description: "set one TODO state on every marked entry".to_string(),
                    kind: TransientItemKind::Action(TransientAction {
                        command: "org-agenda-bulk-todo-menu".to_string(),
                        args: WitArgs::None,
                    }),
                },
                TransientItem {
                    key: vec!["q".to_string()],
                    label: "quit".to_string(),
                    description: String::new(),
                    kind: TransientItemKind::Dismiss,
                },
            ],
        }],
        footer: Some(format!(
            "{} marked",
            agenda_marks::marked_count_label(marked)
        )),
    })
}

fn agenda_view_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        Args as WitArgs, TransientAction, TransientGroup, TransientItem, TransientItemKind,
        TransientSpec,
    };

    let row = |key: &str, label: &str, description: &str, command: &str| TransientItem {
        key: vec![key.to_string()],
        label: label.to_string(),
        description: description.to_string(),
        kind: TransientItemKind::Action(TransientAction {
            command: command.to_string(),
            // The rows carry no arguments: each names a distinct action, so
            // there is nothing for a parameter to choose between. The capture
            // menu's per-row args exist because its rows differ only by
            // template key.
            args: WitArgs::None,
        }),
    };

    Ok(TransientSpec {
        title: "Agenda view".to_string(),
        groups: vec![
            TransientGroup {
                label: "Span".to_string(),
                items: vec![
                    row("d", "day", "one day", "org-agenda-day-view"),
                    row("w", "week", "seven days", "org-agenda-week-view"),
                    row("m", "month", "thirty days", "org-agenda-month-view"),
                    row("y", "year", "a year", "org-agenda-year-view"),
                ],
            },
            TransientGroup {
                label: "Display".to_string(),
                items: vec![
                    row(
                        "l",
                        "log mode",
                        "what you did, not what you planned",
                        "org-agenda-log-mode",
                    ),
                    row(
                        "r",
                        "clock report",
                        "clocked time, totalled up the outline",
                        lattice_clock_report_toggle(),
                    ),
                    TransientItem {
                        // A menu with no way out is a trap. `q` is the
                        // transient's own convention.
                        key: vec!["q".to_string()],
                        label: "quit".to_string(),
                        description: String::new(),
                        kind: TransientItemKind::Dismiss,
                    },
                ],
            },
        ],
        footer: None,
    })
}

/// The host's clock-report toggle, named in one place.
///
/// A string literal that has to agree with
/// `lattice_multibuffer::providers::clock_report::TOGGLE_ACTION` — the guest
/// compiles to wasm and cannot depend on the host crate, so this is a wire
/// value like every callback id above it. Isolated in a function so the one
/// place it is written is the one place a test can pin it.
const fn lattice_clock_report_toggle() -> &'static str {
    "action:scan-view-clockreport-toggle"
}

/// OR.11a + OR.11b — open the note the chosen template describes, as a draft.
///
/// The second hop of `:org-roam-create-node`, and a THIRD hop when the template
/// asks questions.
///
/// ## The buffer, not a write
///
/// This wrote the file directly until OR.11b, which is why `%?`, `%^{…}` and
/// `%a` all expanded to nothing: each of them needs a surface, and there was
/// none. It now opens the same capture buffer `<leader>oc` opens — `org-mode`
/// major, `org-capture-mode` minor, `C-c C-c` to file and `C-c C-k` to throw
/// away — with the destination remembered rather than a template.
///
/// **`C-c C-k` leaves nothing behind, and that falls out rather than being
/// cleaned up.** The file is written on finalize, so an abort has nothing to
/// undo — including the minted id, which is simply discarded. That is emacs's
/// behaviour for an aborted roam capture and the property the direct write
/// could not have.
///
/// ## Both placeholder syntaxes, in one order
///
/// `${…}` first — `roam_capture::expand_fields` interpolates the node being
/// made — then `capture::expand_for_buffer` interpolates the capture context
/// and reports where `%?` was. That order is the safe one: a title containing a
/// literal `%U` is inserted as TEXT rather than being re-read as a placeholder,
/// so user data never becomes template syntax.
fn roam_create_from_template(ctx: &ExCommandContext) -> Vec<Effect> {
    use lattice::plugin_host::types::ArgValue;
    let (title, key, minted) = match &ctx.args {
        Args::List(items) => match items.as_slice() {
            [ArgValue::String(t), ArgValue::String(k)] => (t.trim().to_string(), k.clone(), None),
            // CD.6: a create-and-insert minted its id before the chooser, and
            // its caller waits under it.
            [ArgValue::String(t), ArgValue::String(k), ArgValue::String(id)] => {
                (t.trim().to_string(), k.clone(), Some(id.clone()))
            }
            _ => return roam_warn("org-roam: a template needs a title and a key"),
        },
        _ => return roam_warn("org-roam: a template needs a title and a key"),
    };
    roam_create(title, key, minted)
}

/// Create a note titled `title` through the template `key`: its questions,
/// then its draft. `minted` is the id a caller is already waiting under.
fn roam_create(title: String, key: String, minted: Option<String>) -> Vec<Effect> {
    let id = match minted.map(Ok).unwrap_or_else(host_services::new_uuid) {
        Ok(id) => id,
        // Refuses rather than degrades, for `:org-roam-create-node`'s reason:
        // an `:ID:` outlives the session, so an empty one is worse than no note.
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    // OR.17's order, which is emacs's: questions first, then the buffer, asked
    // ONE AT A TIME rather than through a fields menu (see `capture_open` and
    // `org-capture.md` §5). A template with no `%^{…}` goes straight to the
    // draft — nothing to ask.
    match roam_draft(&title, &key, &id, &[], "") {
        Err(effect) => effect,
        Ok(draft) if draft.asks_questions => {
            // `draft.body` already has `${…}` interpolated (OR.11b's order:
            // node fields first, so a title containing a literal `%^{…}`
            // cannot conjure a question out of user data), so the questions
            // extracted from it are exactly the ones left to ask.
            let questions = capture_flow::questions(&draft.body);
            // The caller, if any, is claimed by id when the draft opens.
            start_question_flow(QuestionFlowKind::Roam { title, key, id }, questions, None)
        }
        Ok(draft) => draft.open(),
    }
}

/// A roam note resolved far enough to know where it goes and what it says.
struct RoamDraft {
    key: String,
    /// The minted node id — CD.6's token for claiming a waiting caller.
    id: String,
    title: String,
    dest: CaptureDestination,
    body: String,
    answers: Vec<String>,
    entered: String,
    /// Whether the body still holds `%^{…}` the user has not been asked.
    asks_questions: bool,
    /// Files into the existing node `id` rather than creating one.
    into_node: bool,
}

impl RoamDraft {
    fn open(self) -> Vec<Effect> {
        if self.into_node {
            // No caller waits on an existing node, and nothing to show once it
            // is filed: the capture was started from inside the node, which is
            // where the user is returned to.
            return open_capture_buffer(
                DraftSpec {
                    prefix: "org-roam-capture",
                    label: format!("roam: into {}", self.title),
                    key: self.key,
                    title: self.title,
                    caller: None,
                    open_on_commit: None,
                },
                self.dest,
                &self.body,
                &self.answers,
                &self.entered,
                "",
            );
        }
        // CD.6 / CD.7: a create started from a buffer that wants it back left
        // its caller under this id. Any other create finds nothing, has no
        // caller, and shows the note once it is filed (org-roam's
        // `find-file` finalize).
        let caller = claim_pending(&self.id).map(|p| p.caller);
        let open_on_commit = caller.is_none().then(|| self.dest.target.resolved_file());
        open_capture_buffer(
            DraftSpec {
                prefix: "org-roam-capture",
                label: format!("roam: {}", self.title),
                key: self.key,
                title: self.title,
                caller,
                open_on_commit,
            },
            self.dest,
            &self.body,
            &self.answers,
            &self.entered,
            // No origin: a roam create is fired from the picker or the command
            // line, not from a buffer you want a link back to. Empty is what
            // `%a` means when there is nothing to point at — the same answer
            // capture gives for a capture fired from a pathless buffer.
            "",
        )
    }
}

/// Resolve a roam note: its directory, template, filename and expanded body.
///
/// Shared by both hops so the menu and the submit cannot disagree about any of
/// them. The template is re-READ here rather than carried, so a `:set` between
/// the hops takes effect; only the id is pinned by the caller, because only the
/// id cannot be re-derived from the title.
///
/// OR.14: when the template names a `body_file` instead of an inline `body`,
/// the read happens HERE — `roam_templates::resolve_body` needs the node
/// (`${…}` may appear in the file's PATH, same as it does in `file`), and the
/// node does not exist before this point. A missing or unreadable file is a
/// skip: `resolve_body`'s `Err` becomes a `roam_warn`, so a bad template
/// stops the create with a message rather than filing an empty note.
fn roam_draft(
    title: &str,
    key: &str,
    id: &str,
    answers: &[String],
    entered: &str,
) -> Result<RoamDraft, Vec<Effect>> {
    let title = title.trim();
    if title.is_empty() {
        return Err(roam_warn("org-roam: a new note needs a title"));
    }
    let Some(dir) = roam_scan::roam_directory() else {
        return Err(roam_warn("org-roam: set `org.roam-directory` first"));
    };
    let set = match roam_templates::read() {
        Ok(set) => set,
        // CT.8: the menu was built from this same read, so an error here means
        // the option changed between the open and the pick. Say which.
        Err(e) => {
            return Err(roam_warn(
                &e.message_for(capture_templates::TemplateList::Roam),
            ))
        }
    };
    let Some(template) = set.by_key(key) else {
        // The menu built its rows from this same set, so a key that is not in
        // it means the option changed between the open and the pick. Saying so
        // beats writing a note from a template the user is no longer looking at.
        return Err(roam_warn(&format!("org-roam: no template `{key}`")));
    };
    // A `node` template has no file of its own to make a note in.
    if template.target.is_node() {
        return Err(roam_warn(&format!(
            "org-roam: `{key}` files into the note at point; use `:org-roam-capture {key}` there"
        )));
    }
    let slug = roam_find::slug(title);
    // CD.7: the back-reference, when a create inside a capture parked one and
    // the option is on. The body is built with a sentinel in its place, so
    // whether the template placed it — in `body`, `body-file` or `head` — can
    // be read off the result.
    let reference = peek_pending(id).and_then(|p| p.reference).filter(|_| {
        option_or("roam-capture-reference-origin", "true").eq_ignore_ascii_case("true")
    });
    let node = roam_capture::Node {
        title,
        slug: &slug,
        id,
        origin: if reference.is_some() {
            capture_drafts::ORIGIN_SENTINEL
        } else {
            ""
        },
    };
    // The PATH never carries the reference: a link is not a filename.
    let path_node = roam_capture::Node {
        origin: "",
        ..node.clone()
    };
    let body = match roam_templates::resolve_body(template, &node, |path| {
        host_services::read_file(path).map_err(|_| ())
    }) {
        Ok(body) => body,
        Err(message) => return Err(roam_warn(&format!("org-roam: {message}"))),
    };
    // CT.8: the target path, filled and made absolute — org-roam's order.
    let path = roam_templates::target_path(template.target.file(), &path_node, now_when(), &dir);
    // Whether this capture CREATES the file decides whether the head and the
    // `:ID:` are written — org-roam's `new-file-p`. A read that fails is a file
    // that does not exist yet, which is the ordinary case for a new note.
    let is_new_file = host_services::read_file(&path).is_err();
    let body = roam_templates::draft_text(template, &node, &body, id, is_new_file);
    let body = match &reference {
        None => body,
        Some(link) if body.contains(capture_drafts::ORIGIN_SENTINEL) => {
            body.replace(capture_drafts::ORIGIN_SENTINEL, link)
        }
        Some(link) => {
            let mut body = body;
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&format!("Reference: {link}\n"));
            body
        }
    };
    // The seed's body, `${…}` filled over the same node. The seed is validated
    // to exist when the set was read, so a miss here is the option changing
    // between hops — refused, as a missing `key` is above.
    let seed = match template.seed.as_deref() {
        None => None,
        Some(seed_key) => {
            let Some(seed) = set.by_key(seed_key) else {
                return Err(roam_warn(&format!(
                    "org-roam: no template `{seed_key}` (the `seed` of `{key}`)"
                )));
            };
            match roam_templates::resolve_body(seed, &node, |path| {
                host_services::read_file(path).map_err(|_| ())
            }) {
                Ok(text) => Some(text),
                Err(message) => return Err(roam_warn(&format!("org-roam: {message}"))),
            }
        }
    };
    Ok(RoamDraft {
        asks_questions: answers.is_empty()
            && entered.is_empty()
            && !capture_flow::questions(&body).is_empty(),
        key: key.to_string(),
        id: id.to_string(),
        title: title.to_string(),
        dest: CaptureDestination::roam(template, path, seed.as_deref()),
        body,
        answers: answers.to_vec(),
        entered: entered.to_string(),
        into_node: false,
    })
}

/// A new note from the built-in stub, written and opened: what creating a note
/// does when no roam template is configured.
fn roam_create_stub(dir: &str, title: &str) -> Vec<Effect> {
    let id = match host_services::new_uuid() {
        Ok(id) => id,
        // The one place this seam refuses rather than degrades — an
        // `:ID:` is written into the user's file and outlives the
        // session, so an empty one is worse than no note.
        Err(error) => {
            return vec![Effect::Echo(EchoPayload {
                level: EchoLevel::Error,
                text: format!("org-roam: cannot mint an id: {error}"),
            })];
        }
    };
    let path = roam_new_note_path(dir, title);
    // TWO effects, in order, and deliberately no trailing echo.
    //
    // `WriteToFile` can fail — an unresolvable path, a denied
    // `fs:write` grant — and it reports that by setting the
    // message. An `Echo` applied after it would overwrite exactly
    // that, so a refused write would look like a successful one and
    // the user would go hunting for a note that was never made. The
    // new buffer IS the feedback when it works.
    //
    // `WriteToFile` RESOLVES the path to a buffer, so the note
    // becomes a live unsaved buffer rather than only a file on
    // disk. That is org-roam-capture's own model — a new note is a
    // draft you finalize — and it is also why an abandoned draft
    // never enters the index: the watcher sees it when it lands on
    // disk, which is when the user saves.
    //
    // `WriteToFile` is deliberately non-focusing — archive,
    // refile and capture-relocation all rely on it NOT stealing
    // focus when they move text into a file the user isn't
    // looking at (see `cross-file-writes.md` §2). The stub-create
    // path is not one of those callers: it exists to open a new
    // note for the user to start typing into, so it must ALSO
    // focus what it just wrote. `OpenBufferAt` does that, named
    // explicitly by the same `path` `WriteToFile` resolves — the
    // host applies effects in order (`handle_effect`), so the
    // file exists on disk (and its buffer in the registry) before
    // `OpenBufferAt` looks it up by path. Nothing here is
    // inferred from "whatever was just opened", which is the
    // hazard `cross-file-writes.md` §1 actually warns about.
    vec![
        Effect::WriteToFile(WriteToFilePayload {
            path: path.clone(),
            anchor: lattice::plugin_host::types::FileAnchor::End,
            text: roam_find::new_node_text(&id, &title),
            cut: None,
            // The roam directory is a path the user configured; if it
            // does not exist that is worth saying, not papering over.
            create_parents: false,
            // OC.9: not saved. This is create-AND-OPEN, not a
            // commit — the buffer lands in front of the user to
            // write the note in, so it is a file they are looking
            // at and `:w` is theirs to press. (Roam CAPTURE is a
            // different path and does go through `write_at`.)
            save: false,
        }),
        Effect::OpenBufferAt(lattice::plugin_host::types::OpenBufferAtPayload {
            path: Some(path),
            position: Position { line: 0, byte: 0 },
            force: false,
            content: None,
            activate_minor: None,
        }),
    ]
}

/// `:org-roam-capture [key]` — capture through a roam template, template first.
///
/// Without a key, the menu of every roam template; its rows come back here
/// with one. A `kind = "node"` template files into the node at point: the
/// innermost entry with an `:ID:`, or the file's own node, resolved as
/// `:org-roam-backlinks` resolves it. The id and the file are carried to the
/// draft, and the write finds the id again when it files. Any other template
/// makes a new note, so its title is asked next. With no templates configured
/// the title is asked straight away and the built-in stub is written, as
/// `:org-roam-create-node` writes it.
fn roam_capture(ctx: &ExCommandContext, doc: &Document) -> Vec<Effect> {
    let key = match &ctx.args {
        Args::String(k) if !k.trim().is_empty() => Some(k.trim().to_string()),
        _ => None,
    };
    if roam_scan::roam_directory().is_none() {
        return roam_warn(&roam_scan::not_configured());
    }
    let set = match roam_templates::read() {
        Ok(set) => set,
        Err(capture_templates::TemplateError::Unset) => {
            return match key {
                None => roam_title_prompt("", "Title: "),
                Some(key) => roam_warn(&format!(
                    "org-roam: no template `{key}`: `org.roam-capture-templates` is unset"
                )),
            };
        }
        Err(e) => return roam_warn(&e.message_for(capture_templates::TemplateList::Roam)),
    };
    let Some(key) = key else {
        return vec![Effect::OpenTransient(
            lattice::plugin_host::types::OpenTransientPayload {
                source: CAPTURE_TRANSIENT.to_string(),
                args: Args::String(ORG_TRANSIENT_ROAM_CAPTURE.to_string()),
            },
        )];
    };
    let Some(template) = set.by_key(&key) else {
        return roam_warn(&format!("org-roam: no template `{key}`"));
    };
    if !template.target.is_node() {
        let label = if template.description.is_empty() {
            key.clone()
        } else {
            template.description.clone()
        };
        return roam_title_prompt(&key, &format!("Title ({label}): "));
    }
    let read = |n: u32| doc.line(n);
    let Some(id) = roam_backlinks::node_id_at(&read, doc.line_count(), ctx.cursor.line) else {
        return roam_warn("org-roam: not inside a node — no `:ID:` on this entry or its file");
    };
    let Some(file) = doc.path() else {
        return roam_warn("org-roam: this buffer has no file to capture into");
    };
    let buffer = ctx.buffer_id;
    match roam_node_draft(&key, &id, &file, buffer, &[]) {
        Err(effect) => effect,
        Ok(draft) if draft.asks_questions => {
            let questions = capture_flow::questions(&draft.body);
            start_question_flow(
                QuestionFlowKind::RoamNode {
                    key,
                    id,
                    file,
                    buffer,
                },
                questions,
                None,
            )
        }
        Ok(draft) => draft.open(),
    }
}

/// Ask the new note's title; the submit carries `key` beside it.
///
/// An empty `key` is the built-in stub, when no template is configured.
fn roam_title_prompt(key: &str, prompt: &str) -> Vec<Effect> {
    vec![Effect::OpenPrompt(
        lattice::plugin_host::types::OpenPromptPayload {
            prompt: prompt.to_string(),
            initial: String::new(),
            on_submit_action: "org-roam-capture-title-submit".to_string(),
            buffer_name: (!key.is_empty()).then(|| key.to_string()),
            completion: None,
        },
    )]
}

/// The title prompt's submit: `args` is `[title, key]`, the key smuggled by
/// [`roam_title_prompt`]. No key is the built-in stub.
fn roam_capture_title_submit(args: &Args) -> Vec<Effect> {
    let Some(title) = submitted_text(args)
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
    else {
        return roam_warn("org-roam: a new note needs a title");
    };
    match smuggled_name(args).filter(|k| !k.trim().is_empty()) {
        Some(key) => roam_create(title, key, None),
        None => match roam_scan::roam_directory() {
            Some(dir) => roam_create_stub(&dir, &title),
            None => roam_warn(&roam_scan::not_configured()),
        },
    }
}

/// `:org-roam-capture`'s menu: every roam template, each row dispatching
/// `:org-roam-capture <key>`.
fn roam_capture_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        TransientAction, TransientGroup, TransientItem, TransientItemKind, TransientSpec,
    };
    let set =
        roam_templates::read().map_err(|e| e.message_for(capture_templates::TemplateList::Roam))?;
    let mut items: Vec<TransientItem> = set
        .templates
        .iter()
        .map(|t| TransientItem {
            key: vec![t.key.clone()],
            label: if t.description.is_empty() {
                t.key.clone()
            } else {
                t.description.clone()
            },
            // The one difference a row has to show: whether choosing it asks
            // for a title or files where the cursor is.
            description: if t.target.is_node() {
                "into this note".to_string()
            } else {
                String::new()
            },
            kind: TransientItemKind::Action(TransientAction {
                command: "org-roam-capture".to_string(),
                args: Args::String(t.key.clone()),
            }),
        })
        .collect();
    items.push(TransientItem {
        key: vec!["q".to_string()],
        label: "quit".to_string(),
        description: String::new(),
        kind: TransientItemKind::Dismiss,
    });
    Ok(TransientSpec {
        title: "Roam capture".to_string(),
        groups: vec![TransientGroup {
            label: String::new(),
            items,
        }],
        footer: (!set.skipped.is_empty()).then(|| format!("skipped: {}", set.skipped.join("; "))),
    })
}

/// A capture into the existing node `id` in `file`, resolved far enough to open.
///
/// `${title}` and `${id}` are the node's own. The title comes from the index —
/// one exact-key read — and falls back to the file's name when the index has
/// not caught up with a node made moments ago.
fn roam_node_draft(
    key: &str,
    id: &str,
    file: &str,
    buffer: u32,
    answers: &[String],
) -> Result<RoamDraft, Vec<Effect>> {
    let set = match roam_templates::read() {
        Ok(set) => set,
        Err(e) => {
            return Err(roam_warn(
                &e.message_for(capture_templates::TemplateList::Roam),
            ))
        }
    };
    let Some(template) = set.by_key(key) else {
        return Err(roam_warn(&format!("org-roam: no template `{key}`")));
    };
    let title = roam_index::node(id)
        .map(|node| node.title)
        .unwrap_or_else(|| file_stem_of(file));
    let slug = roam_find::slug(&title);
    let node = roam_capture::Node {
        title: &title,
        slug: &slug,
        id,
        origin: "",
    };
    let body = match roam_templates::resolve_body(template, &node, |path| {
        host_services::read_file(path).map_err(|_| ())
    }) {
        Ok(body) => body,
        Err(message) => return Err(roam_warn(&format!("org-roam: {message}"))),
    };
    let mut dest = CaptureDestination::roam(template, file.to_string(), None);
    dest.target = dest.target.into_node(file.to_string(), id.to_string());
    dest.node_buffer = Some(buffer);
    Ok(RoamDraft {
        asks_questions: answers.is_empty() && !capture_flow::questions(&body).is_empty(),
        key: key.to_string(),
        id: id.to_string(),
        title,
        dest,
        body,
        answers: answers.to_vec(),
        entered: String::new(),
        into_node: true,
    })
}

/// `/notes/20260802-book.org` → `20260802-book`.
fn file_stem_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_string()
}

fn roam_warn(text: &str) -> Vec<Effect> {
    vec![Effect::Echo(EchoPayload {
        level: EchoLevel::Warn,
        text: text.to_string(),
    })]
}

/// OR.11b — the roam template chooser, opened for one node.
///
/// Each row carries the TITLE as well as its key, because the menu is the only
/// place that knows both and the create action needs both. Carrying the title
/// through the menu rather than stashing it guest-side is what makes two
/// concurrent creates impossible to confuse — the same reason TR.3a gave a
/// transient open its own arguments.
///
/// (This paragraph sat, orphaned, above `roam_note_filename` until CT.8
/// removed that function — rustdoc had been attaching it to the wrong item.)
fn roam_template_menu(
    title: &str,
    id: Option<&str>,
) -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        ArgValue, Args as WitArgs, TransientAction, TransientGroup, TransientItem,
        TransientItemKind, TransientSpec,
    };
    // CT.8: a set that failed to load is an `err` — the menu stays shut and the
    // reason is echoed, rather than opening empty.
    let set =
        roam_templates::read().map_err(|e| e.message_for(capture_templates::TemplateList::Roam))?;
    // A `node` template files into an existing note, so it has no place in a
    // menu that makes one.
    let mut items: Vec<TransientItem> = set
        .templates
        .iter()
        .filter(|t| !t.target.is_node())
        .map(|t| TransientItem {
            key: vec![t.key.clone()],
            // A row with no description is labelled by its key — the menu is
            // keyed, and a blank label reads as a broken row.
            label: if t.description.is_empty() {
                t.key.clone()
            } else {
                t.description.clone()
            },
            description: String::new(),
            kind: TransientItemKind::Action(TransientAction {
                command: "org-roam-create-from-template".to_string(),
                args: WitArgs::List(
                    [Some(title), Some(t.key.as_str()), id]
                        .into_iter()
                        .flatten()
                        .map(|s| ArgValue::String(s.to_string()))
                        .collect(),
                ),
            }),
        })
        .collect();
    if items.is_empty() {
        return Err(
            "org-roam: every roam template files into an existing note; \
                    none makes a new one"
                .to_string(),
        );
    }
    // A menu with no way out is a trap, and here the escape matters more than
    // usual: dismissing must leave NO note, which it does — the write is the
    // second hop and dismissing never reaches it.
    items.push(TransientItem {
        key: vec!["q".to_string()],
        label: "quit".to_string(),
        description: String::new(),
        kind: TransientItemKind::Dismiss,
    });
    Ok(TransientSpec {
        title: format!("New note: {title}"),
        groups: vec![TransientGroup {
            label: String::new(),
            items,
        }],
        // The templates the set could not use are named here rather than
        // dropped in silence — the one place a missing row is noticeable is
        // the menu the user is looking at.
        footer: (!set.skipped.is_empty()).then(|| format!("skipped: {}", set.skipped.join("; "))),
    })
}

fn todo_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    todo_keyword_menu("TODO state", "org-todo-set")
}

/// OA.30 — `x` then `t`: the same keyword rows, aimed at the marked set.
///
/// Built by the SAME function as the single-entry menu, which is the point:
/// the keys are derived from the configured keywords, so two builders would
/// mean `d` could be DONE in one menu and DELEGATED in the other depending on
/// which had been written more recently.
fn agenda_bulk_todo_menu() -> Result<lattice::plugin_host::types::TransientSpec, String> {
    todo_keyword_menu("Bulk: TODO state", "org-agenda-bulk-todo")
}

/// One row per configured TODO keyword, each dispatching `command` with the
/// keyword as its argument.
fn todo_keyword_menu(
    title: &str,
    command: &str,
) -> Result<lattice::plugin_host::types::TransientSpec, String> {
    use lattice::plugin_host::types::{
        Args as WitArgs, TransientAction, TransientGroup, TransientItem, TransientItemKind,
        TransientSpec,
    };

    let kws = todo::parse_todo_keywords(&todo_keyword_lines().join("\n"));
    if kws.all.is_empty() {
        // An `err` echoes with the plugin named and the menu stays shut,
        // which says more than an empty menu does.
        return Err("org: no TODO keywords configured".to_string());
    }

    // Keys the option did not give, filled from the keyword itself so every
    // row is reachable by a key rather than only by motion. Lower-cased
    // initial first, then any unused letter of the word — deterministic, so
    // the same configuration always produces the same menu.
    let mut taken: Vec<char> = kws.all.iter().filter_map(|k| k.key).collect();
    taken.push('q');

    let mut items: Vec<TransientItem> = Vec::with_capacity(kws.all.len() + 2);
    for k in &kws.all {
        let key = k.key.or_else(|| {
            k.name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .find(|c| !taken.contains(c))
                .inspect(|c| taken.push(*c))
        });
        items.push(TransientItem {
            key: key.map(|c| vec![c.to_string()]).unwrap_or_default(),
            label: k.name.clone(),
            description: if k.done {
                "done".to_string()
            } else {
                String::new()
            },
            kind: TransientItemKind::Action(TransientAction {
                command: command.to_string(),
                args: WitArgs::String(k.name.clone()),
            }),
        });
    }

    // Clearing the state is a state. Emacs' fast-select spells it SPC, and a
    // menu that can set every keyword but not remove one is a one-way door.
    items.push(TransientItem {
        key: vec!["<Space>".to_string()],
        label: "(none)".to_string(),
        description: "clear the state".to_string(),
        kind: TransientItemKind::Action(TransientAction {
            command: command.to_string(),
            args: WitArgs::String(String::new()),
        }),
    });
    items.push(TransientItem {
        key: vec!["q".to_string()],
        label: "quit".to_string(),
        description: String::new(),
        kind: TransientItemKind::Dismiss,
    });

    Ok(TransientSpec {
        title: title.to_string(),
        groups: vec![TransientGroup {
            label: String::new(),
            items,
        }],
        footer: None,
    })
}

/// OR.7 — the completion seam. One source: org-roam nodes, offered only
/// inside an `[[…]]` link in an org buffer (`roam_complete` decides both,
/// from the `language` + `line-before-cursor` the context carries).
///
/// The host runs `generate` off the keystroke path and feeds the result
/// through its own native matcher / ranker / annotator — the seam is a
/// GENERATOR by design, because `matches` and `annotate` run per candidate on
/// the synchronous keystroke pipeline and crossing them would fire hundreds
/// of boundary calls per keystroke (paramount #1).
/// MV.3 — the agenda, declared by the plugin whose feature it is.
///
/// Before this, `*agenda*`, the provider name, the reuse policy and the view's
/// modes were constants in `lattice-multibuffer`'s own agenda provider: org
/// supplied the ROWS and the host owned everything about the view. Now org owns
/// its identity and the host owns the machinery — the bounded walk, the
/// read-and-parse-once handoff, the stable sort across files, the group-run
/// computation and the progress headerline, none of which is org-specific and
/// all of which is measured.
///
/// `input: scan` because the agenda's answer genuinely requires reading every
/// candidate file's contents. Its rows still arrive through
/// `scanned-excerpt-source`; the host reads each file once and hands over text
/// AND tree, so this guest needs no filesystem capability for the agenda at all.
/// A `pull` view would have to discover and read the files itself.
///
/// `view_mode: None` deliberately — `org-agenda-mode` reaches the view through
/// the SOURCE's `view-mode` export, which is where it has always come from and
/// still works. Naming it here as well would activate it twice.
impl exports::lattice::plugin_host::multibuffer_view_source::Guest for Component {
    /// Never called for the agenda: a `scan` view's rows come from the host's
    /// walk through `scanned-excerpt-source`, not from here. An error rather
    /// than an empty result, because reaching this would mean the host drove a
    /// scan view down the pull path — a wiring fault worth seeing, not an empty
    /// agenda worth shrugging at.
    fn build(
        view: String,
        _args: Vec<String>,
    ) -> Result<lattice::plugin_host::types::MultibufferViewResult, String> {
        Err(format!(
            "org: `{view}` is a scan view; its rows come from the scan seam, not `build`"
        ))
    }
}

// AT.7: the `llm-tools` seam. The answers are `llm_tools`'s; this side only
// gathers what they read through the host.
impl exports::lattice::plugin_host::llm_tools::Guest for Component {
    fn tools() -> Vec<lattice::plugin_host::types::LlmTool> {
        llm_tools::tools()
            .into_iter()
            .map(|t| lattice::plugin_host::types::LlmTool {
                name: t.name.to_string(),
                description: t.description.to_string(),
                input_schema: t.input_schema,
                kind: if t.proposes {
                    lattice::plugin_host::types::LlmToolKind::Propose
                } else {
                    lattice::plugin_host::types::LlmToolKind::Read
                },
            })
            .collect()
    }

    fn call(
        name: String,
        args: String,
    ) -> Result<lattice::plugin_host::types::LlmToolResult, String> {
        let keywords = agenda::Keywords::from_spec(&todo_keyword_lines().join("\n"));
        let org = HostOrg {
            keywords: keywords.clone(),
        };
        let answer = llm_tools::call(&org, &keywords, today_epoch_day(), &name, &args)?;
        Ok(lattice::plugin_host::types::LlmToolResult {
            text: answer.text,
            proposals: answer
                .proposals
                .into_iter()
                .map(|p| lattice::plugin_host::types::ProposedEdit {
                    path: p.path,
                    old_string: p.old,
                    new_string: p.new,
                })
                .collect(),
        })
    }

    // AT.9: the workflows of design §7. The host filters them as it would a
    // project's profile file, so a key a plugin may not set never lands.
    fn profiles() -> Vec<lattice::plugin_host::types::LlmProfile> {
        llm_tools::profiles()
            .into_iter()
            .map(|p| lattice::plugin_host::types::LlmProfile {
                name: p.name.to_string(),
                description: p.description.to_string(),
                settings: vec![
                    ("system".to_string(), p.system),
                    ("tools".to_string(), p.tools.to_string()),
                ],
            })
            .collect()
    }
}

/// AT.7: what the assistant's tools read, through the host.
struct HostOrg {
    keywords: agenda::Keywords,
}

impl llm_tools::Org for HostOrg {
    fn corpus(&self, tags_search: bool) -> llm_tools::Corpus {
        let (files, problems) = org_corpus(&self.keywords, tags_search);
        llm_tools::Corpus { files, problems }
    }

    /// Under org's grant, made read-only on this seam's store; `~` expanded
    /// as the option paths are.
    fn read(&self, path: &str) -> Result<String, String> {
        lattice::plugin_host::host_services::read_file(&crate::roam_scan::expand_tilde(path))
    }

    /// The index the event store writes; this store only reads it (the host
    /// keys the store by plugin, so every org instance sees the one index).
    fn roam_nodes(&self) -> Vec<roam::Node> {
        roam_index::all_nodes()
    }

    fn roam_node(&self, id: &str) -> Option<roam::Node> {
        roam_index::node(id)
    }

    fn roam_backlinks(&self, id: &str) -> Vec<String> {
        roam_index::backlinks(id)
    }

    fn shown(&self, path: &str) -> String {
        shown_path(path)
    }

    fn real_path(&self, path: &str) -> String {
        crate::roam_scan::expand_tilde(path)
    }

    /// The capture keys' own path: the template, its body resolved, its
    /// questions answered, `capture_effects` deciding where the text lands.
    /// Only the user's templates: the `org.capture-file` fallback is the keys'
    /// legacy path, and filing a model's text through it would put notes
    /// somewhere the user may have stopped looking.
    fn capture(
        &self,
        key: &str,
        text: &str,
        answers: &[String],
    ) -> Result<llm_tools::Captured, String> {
        let echo = |e: Effect| match e {
            Effect::Echo(p) => p.text.trim_start_matches("org: ").to_string(),
            _ => "the template could not be read".to_string(),
        };
        let set = capture_templates::read().map_err(|e| match e {
            capture_templates::TemplateError::Unset => {
                "capture: the user has no capture templates (org.capture-templates)".to_string()
            }
            e => format!("capture: {}", e.message().trim_start_matches("org: ")),
        })?;
        let Some(template) = set.by_key(key).cloned() else {
            let known: Vec<String> = set
                .templates
                .iter()
                .map(|t| format!("`{}` ({})", t.key, t.description))
                .collect();
            return Err(format!(
                "template: no capture template is keyed `{key}`; the templates are {}",
                known.join(", ")
            ));
        };
        let template =
            resolve_template_body(template).map_err(|e| format!("capture: {}", echo(e)))?;
        let asked = capture_flow::questions(&template.body);
        if answers.len() != asked.len() {
            return Err(if asked.is_empty() {
                format!("answers: template `{key}` asks no questions; give none")
            } else {
                format!(
                    "answers: template `{key}` asks {}: {}; give that many answers, in this order",
                    asked.len(),
                    asked.join(", ")
                )
            });
        }
        if text.is_empty() && asked.is_empty() {
            return Err("text: give the text to capture".to_string());
        }
        let mut dest =
            CaptureDestination::of(&template).map_err(|e| format!("capture: {}", echo(e)))?;
        let mut notes = Vec::new();
        if dest.clock_in {
            // A clock the model starts is the user's time misrecorded.
            dest.clock_in = false;
            notes.push(
                "The template clocks in on capture; the assistant does not start the user's \
                 clock."
                    .to_string(),
            );
        }
        let body = capture::expand_with(&template.body, text, answers, now_when(), "");
        let mut writes = Vec::new();
        for effect in capture_effects(&dest, body) {
            match effect {
                Effect::WriteToFile(w) => {
                    let anchor = match w.anchor {
                        FileAnchor::Start => llm_tools::Anchor::Start,
                        FileAnchor::End => llm_tools::Anchor::End,
                        FileAnchor::Line(n) => llm_tools::Anchor::Line(n),
                        // Capture inserts; it never replaces a file, and the
                        // assistant's anchors cannot say so. Refused rather
                        // than passed on as an insert it is not.
                        FileAnchor::Whole => {
                            notes.push(
                                "Capture would have replaced a whole file; nothing was written."
                                    .to_string(),
                            );
                            continue;
                        }
                    };
                    writes.push((w.path, anchor, w.text));
                }
                Effect::Echo(p) => notes.push(p.text.trim_start_matches("org: ").to_string()),
                _ => {}
            }
        }
        Ok(llm_tools::Captured {
            writes,
            notes,
            described: template.description,
        })
    }

    /// The same clock and options the keys write with.
    fn change_env(&self) -> llm_tools::ChangeEnv {
        llm_tools::ChangeEnv {
            now_stamp: clock_now().stamp(),
            log_into_drawer: option_or("log-into-drawer", "true").eq_ignore_ascii_case("true"),
            todo: todo::parse_todo_keywords(&todo_keyword_lines().join("\n")),
        }
    }
}

/// A path as a ref spells it: `~` for the home directory.
fn shown_path(path: &str) -> String {
    let home = crate::roam_scan::expand_tilde("~");
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && home != "~" => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// AT.7: the org files the assistant's tools read — `org.agenda-files`, else
/// `org.directory` — each with its agenda rows, plus a line for each root or
/// file that could not be read.
///
/// The tree path when the host can parse the file (`parse-file` needs the
/// `tree-sitter` capability and reads under the same grant as `read-file`),
/// the text path otherwise, exactly as the agenda view chooses.
/// `tags_search` is the view's `admit_tag_only`.
fn org_corpus(
    keywords: &agenda::Keywords,
    tags_search: bool,
) -> (Vec<llm_tools::OrgFile>, Vec<String>) {
    use lattice::plugin_host::{host_services, tree_sitter};
    let mut roots = agenda_files_user();
    if roots.is_empty() {
        roots.push(crate::roam_scan::expand_tilde(
            option_or("directory", "~/org").trim(),
        ));
    }
    roots.extend(agenda_files_contributed());
    let mut problems = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    for root in roots {
        if crate::roam_scan::is_org(&root) {
            paths.insert(root);
            continue;
        }
        match host_services::walk(&root) {
            Ok(found) => paths.extend(found.into_iter().filter(|p| crate::roam_scan::is_org(p))),
            Err(e) => problems.push(format!("{root}: {e}")),
        }
    }
    let mut files = Vec::new();
    for path in paths {
        let text = match host_services::read_file(&path) {
            Ok(text) => text,
            Err(e) => {
                problems.push(format!("{path}: {e}"));
                continue;
            }
        };
        let rows = match tree_sitter::parse_file(&path) {
            Some(snapshot) => agenda::scan_tree(&snapshot.root(), &text, keywords, tags_search),
            None => agenda::scan_file(&text, keywords, tags_search),
        };
        files.push(llm_tools::OrgFile {
            shown: shown_path(&path),
            text,
            rows,
        });
    }
    (files, problems)
}

impl exports::lattice::plugin_host::completion_source::Guest for Component {
    fn spec() -> lattice::plugin_host::types::CompletionSourceSpec {
        roam_complete::spec()
    }

    fn generate(
        ctx: lattice::plugin_host::types::GenerateContext,
    ) -> Result<Vec<lattice::plugin_host::types::RawCandidate>, String> {
        // `Ok` with an empty list, never `Err`, when the source simply does
        // not apply: an `Err` is logged host-side as a broken source, and
        // "the cursor is not in a link" is the normal case, not a fault.
        Ok(roam_complete::generate(&ctx))
    }
}

/// OA.30 — which rows of a buffer carry a bulk mark.
///
/// The producer half of the marks. It runs OFF the render path, on a trigger,
/// and the host caches what it returns; the renderer only ever reads that
/// cache. `refresh-decorations` is what re-arms the trigger, and without it
/// this would answer once per agenda and then be frozen — a mark is guest
/// state over a read-only buffer whose text never changes, which is exactly
/// the blind spot that host call exists to cover.
///
/// The resolution runs view-ward, not mark-ward: a mark names a source
/// `path:line`, so for each LINE on screen this asks what it shows and looks
/// that up. The other direction is not available — nothing maps a source
/// entry back to the row displaying it — and this direction is also the one
/// that stays correct across a refresh, since it re-derives from whatever the
/// view is showing now.
impl exports::lattice::plugin_host::decorations::Guest for Component {
    fn gutter_decorations(
        ctx: lattice::plugin_host::types::DecorationContext,
    ) -> Result<Vec<lattice::plugin_host::types::GutterDecoration>, String> {
        // The overwhelmingly common case, and it must not cost a walk: with
        // nothing marked there is nothing to paint in ANY buffer, and this
        // producer is asked about every buffer in the editor, on every edit.
        // One store read answers it.
        //
        // OB.6: a running block's sign — nothing unless a block in THIS
        // buffer is running, which costs one store listing to find out.
        let mut signs = babel::jobs::running_signs(ctx.buffer_id);
        if host_services::store_keys(agenda_marks::MARK_PREFIX).is_empty() {
            return Ok(signs);
        }
        signs.extend((0..ctx.line_count).filter_map(|line| {
            // `none` for a header, a separator, or any buffer that is not a
            // composed view — which is how this producer stays inert
            // everywhere but the agenda without asking what kind of buffer
            // it is in.
            let loc = host_services::excerpt_source(ctx.buffer_id, line)?;
            host_services::store_get(&agenda_marks::mark_key(&loc.path, loc.line))?;
            Some(lattice::plugin_host::types::GutterDecoration::Sign(
                lattice::plugin_host::types::GutterSign {
                    line,
                    // The NAMESPACED name: `define-sign` prefixed it with
                    // the plugin's id, and a placement naming the bare one
                    // resolves to nothing and is silently skipped.
                    name: agenda_marks::MARK_THEME_ELEMENT.to_string(),
                },
            ))
        }));
        Ok(signs)
    }
}

impl exports::lattice::plugin_host::transient_source::Guest for Component {
    fn id() -> String {
        CAPTURE_TRANSIENT.to_string()
    }

    fn build(
        ctx: lattice::plugin_host::types::TransientContext,
    ) -> Result<lattice::plugin_host::types::TransientSpec, String> {
        use lattice::plugin_host::types::{
            Args as WitArgs, TransientAction, TransientGroup, TransientItem, TransientItemKind,
            TransientSpec,
        };

        // ONE registered source, several shapes — which one is decided by
        // what the open was FOR (TR.3a). Opened for nothing, this is the
        // template chooser; opened for `todo`, it is TK.6's state menu.
        // Separate names would have needed separate `id()`s, and the seam
        // gives a guest one.
        //
        // TK.6's branch comes BEFORE the capture-templates parse below, and
        // that ordering is load-bearing rather than tidy: the TODO menu has
        // nothing to do with capture, and parsing first meant a user with no
        // `org.capture-templates` set got "no capture templates" when they
        // pressed the TODO chord. The test said so in those words.
        if let Args::String(key) = &ctx.args {
            if key == ORG_TRANSIENT_TODO {
                return todo_menu();
            }
            // OA.12: and the agenda dispatcher, for TK.6's reason — it has
            // nothing to do with capture, so parsing capture-templates first
            // would answer "no capture templates" to a user who pressed the
            // agenda chord and has never configured a capture.
            if key == ORG_TRANSIENT_AGENDA {
                return agenda_menu();
            }
            // OA.18: and the VIEW dispatch, before the same parse and for the
            // same reason. It is the one menu in this list that reads no
            // option at all — its rows are fixed, because every one of them
            // names an action this plugin (or the host) already registered.
            if key == ORG_TRANSIENT_AGENDA_VIEW {
                return agenda_view_menu();
            }
            // OA.30: and the bulk verbs, before the same parse and for the
            // same reason as the three menus above.
            if key == ORG_TRANSIENT_AGENDA_BULK {
                return agenda_bulk_menu();
            }
            if key == ORG_TRANSIENT_AGENDA_BULK_TODO {
                return agenda_bulk_todo_menu();
            }
            // Export's dispatcher, before the capture parse for the same
            // reason as the menus above.
            if key == export::TRANSIENT_KEY {
                return export::dispatcher_menu();
            }
            if key == ORG_TRANSIENT_ROAM_CAPTURE {
                return roam_capture_menu();
            }
        }

        // OR.11b: roam's chooser, opened FOR a node — so the discriminator and
        // the title arrive together as a list. Before the capture-templates
        // parse below, for TK.6's reason: a user with no `org.capture-templates`
        // must not be told "no capture templates" when they asked to make a
        // roam note.
        let mut group: Option<String> = None;
        // The file a choosing group's members capture into, and where it came
        // from. Computed by `org-capture-menu`, which knows the buffer.
        let mut chosen: Option<(String, chooser::Source)> = None;
        if let Args::List(items) = &ctx.args {
            if let [lattice::plugin_host::types::ArgValue::String(kind), lattice::plugin_host::types::ArgValue::String(title)] =
                items.as_slice()
            {
                if kind == ORG_TRANSIENT_ROAM {
                    return roam_template_menu(title, None);
                }
            }
            if let Some((lattice::plugin_host::types::ArgValue::String(kind), rest)) =
                items.split_first()
            {
                if kind == ORG_TRANSIENT_CAPTURE_GROUP {
                    let text = |i: usize| match rest.get(i) {
                        Some(lattice::plugin_host::types::ArgValue::String(s)) => Some(s.clone()),
                        _ => None,
                    };
                    group = text(0);
                    chosen = text(1).zip(text(2).as_deref().and_then(chooser::Source::parse));
                }
            }
            // CD.6: a create-and-insert's chooser also carries the id it
            // minted, which its caller is waiting under.
            if let [lattice::plugin_host::types::ArgValue::String(kind), lattice::plugin_host::types::ArgValue::String(title), lattice::plugin_host::types::ArgValue::String(id)] =
                items.as_slice()
            {
                if kind == ORG_TRANSIENT_ROAM {
                    return roam_template_menu(title, Some(id));
                }
            }
        }

        // OC.11d — **an UNSET set is not an error; it is emacs's default
        // template.**
        //
        // `org-capture-select-template` reads:
        //
        //     (let ((org-capture-templates
        //            (or (org-contextualize-keys …)
        //                '(("t" "Task" entry (file+headline "" "Tasks")
        //                   "* TODO %?\n  %u\n  %a")))))
        //
        // — so with `org-capture-templates` nil emacs SUBSTITUTES a built-in
        // row and opens the menu anyway. It never says "no capture templates".
        // The `""` file in that target means `org-default-notes-file`, which is
        // exactly what `org.capture-file` is here.
        //
        // Refusing was the divergence, and it had a real cost: OM.11 documents
        // `org.capture-file` alone as a supported configuration, and it was
        // unreachable from the only chord that ships — `<leader>oc` answered
        // "set `org.capture-templates`" to a user whose capture config was
        // valid and complete.
        //
        // **Falling back is only safe because OC.11a and OC.11b landed first.**
        // The user this could hurt is mid-migration — a malformed set is
        // refused at `:set`, leaves the option at its empty default, and
        // arrives here as `Unset` rather than `Malformed`. They now get the
        // rejection durably in `*messages*` (a) and an echo naming the file
        // this filed through (b), so the fallback announces itself twice
        // instead of being a silent write to the old file.
        //
        // A MALFORMED or EMPTY set still refuses. Emacs substitutes only when
        // the variable is nil; a value that exists and does not work is a thing
        // to fix, not to paper over — and unlike the unset case there is no
        // reading under which the user meant the legacy path.
        //
        // OC.11c: `NotLoaded` is not `Unset` and lands in the refusing arm — a
        // set that failed to load must not be answered with emacs's default
        // row, because the user did configure templates and the menu would be
        // pointing them at a file they have migrated away from.
        let set = match capture_templates::read() {
            Ok(set) => Some(set),
            Err(capture_templates::TemplateError::Unset) => None,
            Err(e) => return Err(e.message()),
        };
        // A group's sub-menu names its group in the title, so the user can see
        // which level they are on. A key that names no group (the option
        // changed, or another plugin asked for one that is not there) is an
        // error rather than the top menu, which would look like a group that
        // forgot its members.
        let title = match (&group, &set) {
            (None, _) => "Capture".to_string(),
            (Some(key), Some(set)) => match set.group(key) {
                Some(g) => format!("Capture · {}", g.description),
                None => return Err(format!("org: no capture group `{key}`")),
            },
            (Some(key), None) => return Err(format!("org: no capture group `{key}`")),
        };
        // A level whose members choose their file says which file it is, and
        // where the guess came from, so the guess is never silent.
        let level_dir: Option<String> = group
            .as_deref()
            .zip(set.as_ref())
            .and_then(|(g, set)| set.choose_dir(g).map(str::to_string));
        let title = match (&level_dir, &chosen) {
            (None, _) => title,
            (Some(_), Some((file, source))) => {
                format!("{title} · {} ({})", chooser::label(file), source.label())
            }
            (Some(_), None) => format!("{title} · no file chosen"),
        };

        let mut items: Vec<TransientItem> = match &set {
            Some(set) => set
                .level(group.as_deref())
                .into_iter()
                .map(|(pressed, row)| match row {
                    capture_templates::MenuRow::Template(t) => {
                        let (description, action) = match (&t.chooses, &chosen) {
                            (None, _) => (
                                format!("→ {}", t.target.file()),
                                TransientAction {
                                    command: "org-capture".to_string(),
                                    args: WitArgs::String(t.key.clone()),
                                },
                            ),
                            (Some(_), Some((file, _))) => (
                                format!("→ {}", chooser::label(file)),
                                TransientAction {
                                    command: "org-capture".to_string(),
                                    args: string_args([t.key.as_str(), file.as_str()]),
                                },
                            ),
                            // No guess: the member asks for the file first.
                            (Some(dir), None) => (
                                format!("→ choose from {dir}"),
                                TransientAction {
                                    command: "org-choose-file".to_string(),
                                    args: string_args([dir.as_str(), "org-capture", &t.key]),
                                },
                            ),
                        };
                        TransientItem {
                            key: vec![pressed],
                            label: t.description.clone(),
                            description,
                            kind: TransientItemKind::Action(action),
                        }
                    }
                    // A drill-down: the row reopens this menu for the group.
                    // A sub-group that chooses from the same folder inherits
                    // the choice; one with its own `choose` makes its own.
                    capture_templates::MenuRow::Group(g) => {
                        let inherits = set.choose_dir(&g.key) == level_dir.as_deref();
                        let args = match &chosen {
                            Some((file, _)) if inherits => {
                                string_args([g.key.as_str(), file.as_str()])
                            }
                            _ => WitArgs::String(g.key.clone()),
                        };
                        TransientItem {
                            key: vec![pressed],
                            label: format!("{}…", g.description),
                            description: String::new(),
                            kind: TransientItemKind::Action(TransientAction {
                                command: "org-capture-menu".to_string(),
                                args,
                            }),
                        }
                    }
                })
                .collect(),
            None => {
                // With no default notes file either, there is nothing to offer.
                // Emacs falls back to `~/.notes`; this refuses instead, for the
                // reason `DEFAULT_CAPTURE_FILE` records — a path nobody named
                // scatters notes somewhere they will not think to look. The
                // message already names both options.
                let file = option_or("capture-file", DEFAULT_CAPTURE_FILE);
                if file.trim().is_empty() {
                    return Err(
                        "org: set org.capture-templates (or org.capture-file) before capturing"
                            .to_string(),
                    );
                }
                // `t` / `Task` are emacs's own key and description for this
                // row. The ARGS are `"t"` and the template's own key stays
                // empty: `selected_template` ignores the key on the unset path
                // and returns the legacy template, and an empty key is what
                // `capture_key_from_prompt_name` reads
                // as "the single-template capture" — a distinction OC.3a
                // depends on and this must not disturb.
                vec![TransientItem {
                    key: vec!["t".to_string()],
                    label: "Task".to_string(),
                    description: format!("→ {file}"),
                    kind: TransientItemKind::Action(TransientAction {
                        command: "org-capture".to_string(),
                        args: WitArgs::String("t".to_string()),
                    }),
                }]
            }
        };
        // The chooser's own row. `c` unless a member took it, so a set can
        // never lose a template to it.
        if let (Some(dir), Some(group)) = (&level_dir, &group) {
            let taken = |k: &str| items.iter().any(|i| i.key.concat() == k);
            if let Some(key) = ["c", "C", ","].into_iter().find(|k| !taken(k)) {
                items.push(TransientItem {
                    key: vec![key.to_string()],
                    label: if chosen.is_some() {
                        "change…"
                    } else {
                        "choose…"
                    }
                    .to_string(),
                    description: format!("→ {dir}"),
                    kind: TransientItemKind::Action(TransientAction {
                        command: "org-choose-file".to_string(),
                        args: string_args([dir.as_str(), "org-capture-menu", group.as_str()]),
                    }),
                });
            }
        }
        // A menu with no way out is a trap. `q` is the transient's own
        // convention and costs nothing.
        items.push(TransientItem {
            key: vec!["q".to_string()],
            label: "quit".to_string(),
            description: String::new(),
            kind: TransientItemKind::Dismiss,
        });

        // The templates the set could not use are named in the FOOTER rather
        // than dropped in silence. This is the one place a missing row is
        // noticeable — the user is looking at the menu and counting — and it
        // is once per open rather than once per capture.
        let footer = set
            .as_ref()
            .filter(|s| !s.skipped.is_empty())
            .map(|s| format!("skipped: {}", s.skipped.join("; ")));

        Ok(TransientSpec {
            title,
            groups: vec![TransientGroup {
                label: "Templates".to_string(),
                items,
            }],
            footer,
        })
    }
}

#[cfg(test)]
mod agenda_files_tests {
    /// `org.agenda-files` expands `~`, like every other org path option.
    ///
    /// Without it a config written to be portable — the reason anyone types
    /// `~` — scans a directory literally named `~` and reports an empty agenda
    /// with nothing to say why. Found when a real config moved from an
    /// absolute home path to `~` and the agenda silently emptied.
    #[test]
    fn a_contribution_adds_to_the_project_root_when_the_user_set_nothing() {
        let clients = vec!["/home/u/org/clients".to_string()];
        assert_eq!(
            super::agenda_roots(Vec::new(), clients.clone()),
            vec![String::new(), "/home/u/org/clients".to_string()],
            "the empty entry is the project root, kept beside the folder"
        );
        assert_eq!(
            super::agenda_roots(vec!["/home/u/org".to_string()], clients.clone()),
            vec!["/home/u/org".to_string(), "/home/u/org/clients".to_string()],
            "the user's paths come first, and replace the project root as before"
        );
        assert!(
            super::agenda_roots(Vec::new(), Vec::new()).is_empty(),
            "nothing anywhere is still no opinion"
        );
    }

    #[test]
    fn agenda_file_paths_expand_a_leading_tilde() {
        let home = std::env::var("HOME").expect("HOME is set when tests run");
        let expanded = super::expand_each(vec![
            "~/org".to_string(),
            "/absolute/org".to_string(),
            "~someone/org".to_string(),
        ]);
        assert_eq!(
            expanded,
            vec![
                format!("{}/org", home.trim_end_matches('/')),
                "/absolute/org".to_string(),
                // `~user` is not ours to resolve; expanding it against OUR home
                // would be a plausible path to the wrong place.
                "~someone/org".to_string(),
            ]
        );
    }

    /// The two shapes one list carries — a directory and a single file — plus
    /// the annotation people add to configuration they will re-read in six
    /// TC.7 made `org.agenda-files` a `list<string>`, and most of what these
    /// tests covered went with the line format.
    ///
    /// "One path per line, blanks and `#` comments dropped" was a rule this
    /// module implemented because a newline-joined string is the only container
    /// a string option has. A list has elements; an element that is not there
    /// is not an element, and a comment lives beside the array in the TOML
    /// where it is a comment rather than something to parse around. What is
    /// left is trimming, which a config file will always want.
    ///
    /// The separator test went too, and its disappearance is the point: it
    /// existed because a path may contain a colon or a comma, so splitting on
    /// either would silently cut one in half. A list cannot have that bug.
    #[test]
    fn blank_elements_are_dropped_and_the_rest_are_trimmed() {
        assert_eq!(
            string_list_of(&["  ~/org  ", "", "   ", "~/org/anniversaries.org"]),
            vec!["~/org".to_string(), "~/org/anniversaries.org".to_string(),]
        );
    }

    /// Unset, or nothing but blanks, is "no opinion" — NOT "scan nothing". The
    /// host falls back to the project root, which is what keeps a user who has
    /// configured nothing on exactly the old behaviour.
    #[test]
    fn an_empty_option_is_no_opinion() {
        assert!(string_list_of(&[]).is_empty());
        assert!(string_list_of(&["", "   "]).is_empty());
    }

    /// A path containing a colon or a comma survives, because a list element
    /// is never split. The old line format needed a test for this; a list
    /// cannot get it wrong, and the assertion is kept as the record of why the
    /// separator question is closed.
    #[test]
    fn a_path_may_contain_what_a_separator_based_format_would_have_cut() {
        assert_eq!(
            string_list_of(&["/tmp/notes: drafts", "/tmp/a,b/notes.org"]),
            vec![
                "/tmp/notes: drafts".to_string(),
                "/tmp/a,b/notes.org".to_string()
            ]
        );
    }

    /// `string_list`'s resolution without a host to read an option from.
    fn string_list_of(items: &[&str]) -> Vec<String> {
        items
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

#[cfg(test)]
mod local_clock_tests {
    use super::epoch_day_from_local_secs;

    /// The reported bug, as arithmetic.
    ///
    /// 2026-09-05 00:30 at GMT+5:30 is 2026-09-04 19:00 UTC. Dividing the UTC
    /// seconds — which `today_epoch_day` did — anchors the agenda to the 4th
    /// while the user's wall clock says the 5th. Feeding the LOCAL instant is
    /// the whole fix, so this pins the boundary rather than the offset
    /// plumbing (which is a host call the guest cannot stub).
    #[test]
    fn the_local_day_wins_east_of_greenwich() {
        let utc_evening = 1_788_548_400_i64; // 2026-09-04 19:00:00 UTC
        let offset = 5 * 3600 + 30 * 60; // +05:30
        let utc_day = utc_evening.div_euclid(86_400);
        let local_day = epoch_day_from_local_secs(utc_evening + offset);
        assert_eq!(
            local_day,
            utc_day + 1,
            "past local midnight the agenda must have rolled to the next day; \
             equal days here is the bug — the agenda opening on yesterday"
        );
    }

    /// And the mirror case, which the same fix has to not break: west of
    /// Greenwich the local day is BEHIND UTC in the evening.
    #[test]
    fn the_local_day_also_wins_west_of_greenwich() {
        let utc_early = 1_788_570_600_i64; // 2026-09-05 01:10:00 UTC
        let offset = -(8 * 3600); // -08:00
        let utc_day = utc_early.div_euclid(86_400);
        let local_day = epoch_day_from_local_secs(utc_early + offset);
        assert_eq!(
            local_day,
            utc_day - 1,
            "it is still the previous evening in California"
        );
    }

    /// `div_euclid`, not `/`. A negative local instant is only reachable
    /// pre-1970, but truncating division rounds toward zero there and would
    /// put 1969-12-31 in 1970.
    #[test]
    fn days_below_the_epoch_round_downward() {
        assert_eq!(epoch_day_from_local_secs(-1), -1);
        assert_eq!(epoch_day_from_local_secs(-86_400), -1);
        assert_eq!(epoch_day_from_local_secs(-86_401), -2);
        assert_eq!((-1_i64) / 86_400, 0, "the truncating division this avoids");
    }
}

#[cfg(test)]
mod capture_effects_tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    /// The seam CT.4 carved: drive `capture_effects_via` over a fixture file
    /// instead of the two host calls.
    fn effects(target: capture_templates::Target, clock_in: bool, on_disk: &str) -> Vec<Effect> {
        let dest = CaptureDestination {
            target,
            clock_in,
            entry_type: capture_templates::EntryType::Entry,
            placement: capture_target::TablePlacement::End,
            seed: None,
            node_buffer: None,
        };
        let owned = on_disk.to_string();
        capture_effects_via(
            &dest,
            "* TODO note\n".to_string(),
            pinned_date,
            move |_| Some(owned.clone()),
            // The text outline, which is what production falls back to when
            // `parse-file` answers `none`.
            |_, lines| headline::outline_text(lines),
        )
    }

    /// CT.6: the date every datetree test resolves against.
    ///
    /// Pinned rather than taken from the host clock, so a test asserting
    /// `2026-09-16 Wednesday` means the same thing tomorrow. This is what the
    /// `today` closure on the seam is FOR — the clock is a host call, and one
    /// inside `capture_effects_via` aborts the test process with `entered
    /// unreachable code` from the `wit_bindgen` macro.
    fn pinned_date() -> crate::roam_dailies::Date {
        crate::roam_dailies::Date {
            year: 2026,
            month: 9,
            day: 16,
        }
    }

    /// Where a write landed, as (path, anchor).
    fn landed(effects: &[Effect]) -> (String, FileAnchor) {
        for e in effects {
            if let Effect::WriteToFile(p) = e {
                return (p.path.clone(), p.anchor.clone());
            }
        }
        panic!("a capture always writes: {effects:?}");
    }

    fn warned(effects: &[Effect]) -> Option<String> {
        effects.iter().find_map(|e| match e {
            Effect::Echo(p) if matches!(p.level, EchoLevel::Warn) => Some(p.text.clone()),
            _ => None,
        })
    }

    /// A plain `file` target appends and says nothing — appending is what it
    /// asked for, not a failure.
    #[test]
    fn a_file_target_appends_without_a_warn() {
        let out = effects(
            capture_templates::Target::File {
                file: "/tmp/x.org".to_string(),
            },
            false,
            "* Existing\n",
        );
        let (path, anchor) = landed(&out);
        assert_eq!(path, "/tmp/x.org");
        assert!(matches!(anchor, FileAnchor::End));
        assert_eq!(warned(&out), None);
    }

    /// A headline target lands after that headline's subtree — the behaviour
    /// CT.2 fixed the tilde half of, now covered through the wiring rather
    /// than only through `resolve_in`.
    #[test]
    fn a_headline_target_lands_after_its_subtree() {
        let out = effects(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Vocabulary".to_string(),
            },
            false,
            "* Vocabulary\nword\n* Next\n",
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(2)),
            "after `word`, before `* Next`: {anchor:?}"
        );
        assert_eq!(warned(&out), None);
    }

    /// CT.3 end to end: an outline path picks the second `Inbox`, which the
    /// headline target cannot reach.
    #[test]
    fn an_olp_target_descends_to_the_right_subtree() {
        let text = "* Work\n** Inbox\nw\n* Home\n** Inbox\nh\n* End\n";
        let out = effects(
            capture_templates::Target::FileOlp {
                file: "/tmp/x.org".to_string(),
                olp: vec!["Home".to_string(), "Inbox".to_string()],
            },
            false,
            text,
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(6)),
            "after `h`, before `* End`: {anchor:?}"
        );

        // The headline target, same file, reaches only the first.
        let out = effects(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Inbox".to_string(),
            },
            false,
            text,
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(3)),
            "the headline target reaches only the first: {anchor:?}"
        );
    }

    /// A missing headline keeps the note and WARNS — losing it is the one
    /// outcome capture must never produce.
    #[test]
    fn a_missing_headline_appends_and_warns_by_name() {
        let out = effects(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Nope".to_string(),
            },
            false,
            "* Other\n",
        );
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::End));
        let warn = warned(&out).expect("a misplaced note must say so");
        assert!(warn.contains("headline `Nope`"), "{warn}");
    }

    /// CT.4 helper: as [`effects`], with an entry type and placement.
    fn effects_typed(
        target: capture_templates::Target,
        entry_type: capture_templates::EntryType,
        placement: capture_target::TablePlacement,
        text: &str,
        on_disk: &str,
    ) -> Vec<Effect> {
        let dest = CaptureDestination {
            target,
            clock_in: false,
            entry_type,
            placement,
            seed: None,
            node_buffer: None,
        };
        let owned = on_disk.to_string();
        capture_effects_via(
            &dest,
            text.to_string(),
            pinned_date,
            move |_| Some(owned.clone()),
            |_, lines| headline::outline_text(lines),
        )
    }

    fn written_text(effects: &[Effect]) -> String {
        for e in effects {
            if let Effect::WriteToFile(p) = e {
                return p.text.clone();
            }
        }
        panic!("a capture always writes");
    }

    /// CT.4 end to end: a `table-line` template puts a ROW into the table under
    /// its headline, scoped to that heading's body.
    ///
    /// The scope is what this pins. The file has a table under `Log` and
    /// another under `Other`; a row for `Log` must not reach the second, which
    /// a whole-file search would do the moment the first section had no table.
    #[test]
    fn a_table_line_row_lands_in_the_table_under_its_headline() {
        let on_disk = "\
* Log
| when | what |
|------+------|
| mon  | a    |
* Other
| x |
";
        let out = effects_typed(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Log".to_string(),
            },
            capture_templates::EntryType::TableLine,
            capture_target::TablePlacement::End,
            "| tue | b |",
            on_disk,
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(4)),
            "after `| mon | a |`, NOT into Other's table: {anchor:?}"
        );
        assert_eq!(written_text(&out), "| tue | b |\n");
    }

    /// An `entry` template against the same file is unchanged — the axis is
    /// what decides, and `entry` is still the default everywhere.
    #[test]
    fn the_same_target_as_an_entry_still_files_after_the_subtree() {
        let on_disk = "* Log\n| when |\n* Other\n";
        let out = effects_typed(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Log".to_string(),
            },
            capture_templates::EntryType::Entry,
            capture_target::TablePlacement::End,
            "** note\n",
            on_disk,
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(2)),
            "after Log's subtree: {anchor:?}"
        );
    }

    /// A section with no table yet gets one, rather than losing the row.
    #[test]
    fn a_table_line_into_a_tableless_section_creates_the_table() {
        let on_disk = "* Log\nsome prose\n* Other\n";
        let out = effects_typed(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Log".to_string(),
            },
            capture_templates::EntryType::TableLine,
            capture_target::TablePlacement::End,
            "| a |",
            on_disk,
        );
        assert_eq!(written_text(&out), "|   |\n|---|\n| a |\n");
    }

    /// A missing target keeps the row and warns — the same rule the entry path
    /// follows, because losing a typed note is the one unacceptable outcome.
    #[test]
    fn a_table_line_with_a_missing_target_appends_and_warns() {
        let out = effects_typed(
            capture_templates::Target::FileHeadline {
                file: "/tmp/x.org".to_string(),
                headline: "Nope".to_string(),
            },
            capture_templates::EntryType::TableLine,
            capture_target::TablePlacement::End,
            "| a |",
            "* Other\n",
        );
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::End));
        let warn = warned(&out).expect("a misplaced row must say so");
        assert!(warn.contains("appended the row at the end"), "{warn}");
    }

    /// CT.6 helper: a datetree capture over a fixture file.
    fn datetree_effects(
        olp: Vec<String>,
        tree_type: capture_templates::TreeTypeAlias,
        text: &str,
        on_disk: &str,
    ) -> Vec<Effect> {
        datetree_effects_sub(
            olp,
            tree_type,
            Vec::new(),
            capture_templates::EntryType::Entry,
            text,
            on_disk,
        )
    }

    /// CT.7: as above, with a path below the date node and an EXPLICIT entry
    /// type.
    ///
    /// The type is a parameter rather than a default because hardcoding
    /// `Entry` here made a `table-line` test silently take the entry path: in
    /// this fixture the section's subtree ends on the same line its table does,
    /// so both paths produce the same anchor and the assertion passed while
    /// exercising the wrong branch. A helper that cannot express the thing
    /// under test is worse than no helper.
    fn datetree_effects_sub(
        olp: Vec<String>,
        tree_type: capture_templates::TreeTypeAlias,
        sub_olp: Vec<String>,
        entry_type: capture_templates::EntryType,
        text: &str,
        on_disk: &str,
    ) -> Vec<Effect> {
        seeded_effects(olp, tree_type, sub_olp, entry_type, None, text, on_disk)
    }

    /// As [`datetree_effects_sub`], with a `seed` body.
    fn seeded_effects(
        olp: Vec<String>,
        tree_type: capture_templates::TreeTypeAlias,
        sub_olp: Vec<String>,
        entry_type: capture_templates::EntryType,
        seed: Option<&str>,
        text: &str,
        on_disk: &str,
    ) -> Vec<Effect> {
        let dest = CaptureDestination {
            target: capture_templates::Target::FileDatetree {
                file: "/tmp/x.org".to_string(),
                olp,
                tree_type,
                sub_olp,
            },
            clock_in: false,
            entry_type,
            placement: capture_target::TablePlacement::End,
            seed: seed.map(str::to_string),
            node_buffer: None,
        };
        let owned = on_disk.to_string();
        capture_effects_via(
            &dest,
            text.to_string(),
            pinned_date,
            move |_| Some(owned.clone()),
            |_, lines| headline::outline_text(lines),
        )
    }

    /// CT.6 end to end: an empty file grows the whole tree, and the body is
    /// RE-LEVELLED to sit under the day node.
    ///
    /// The re-levelling is the assertion that matters. Without CT.5 the body's
    /// `* How to use this` would terminate the day, the month and the year, and
    /// land as a sibling of `* <year>` — a file reorganised by someone adding
    /// one note to it.
    #[test]
    fn a_datetree_creates_its_nodes_and_relevels_the_body() {
        let out = datetree_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            "* How to use this\n- stop\n",
            "",
        );
        let written = written_text(&out);
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(
            lines[0].chars().filter(|c| *c == '*').count(),
            1,
            "the year"
        );
        assert_eq!(
            lines[1].chars().filter(|c| *c == '*').count(),
            2,
            "the month"
        );
        assert_eq!(lines[2].chars().filter(|c| *c == '*').count(), 3, "the day");
        assert!(
            lines[3].starts_with("**** How to use this"),
            "the body is a CHILD of the level-3 day node, not a sibling of the \
             year: {:?}",
            lines[3]
        );
        assert_eq!(lines[4], "- stop", "prose is untouched");
    }

    /// A second capture the same day reuses the node rather than growing a
    /// parallel tree, and writes only the body.
    #[test]
    fn a_second_capture_the_same_day_reuses_the_node() {
        // Build the file the first capture would have produced.
        let first = written_text(&datetree_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            "* one\n",
            "",
        ));
        let out = datetree_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            "* two\n",
            &first,
        );
        let written = written_text(&out);
        assert!(
            !written.contains('\n') || !written.starts_with('*') || written.starts_with("**** "),
            "only the re-levelled body is written, no second year node: {written:?}"
        );
        assert_eq!(written, "**** two\n");
    }

    /// An `olp` puts the tree UNDER that path — org's `file+olp+datetree` — and
    /// the body re-levels against the deeper day node.
    #[test]
    fn an_olp_datetree_builds_the_tree_under_the_path() {
        let out = datetree_effects(
            vec!["Journal".to_string()],
            capture_templates::TreeTypeAlias::Day,
            "* note\n",
            "* Journal\n* Other\n",
        );
        let written = written_text(&out);
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(
            lines[0].chars().filter(|c| *c == '*').count(),
            2,
            "the year is a CHILD of Journal: {:?}",
            lines[0]
        );
        assert!(
            lines[3].starts_with("***** note"),
            "the day is level 4 here, so the body is level 5: {:?}",
            lines[3]
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(1)),
            "inside Journal, before `* Other`: {anchor:?}"
        );
    }

    /// A missing `olp` appends and warns rather than inventing the path. Date
    /// nodes are GENERATED and get created; an outline path is AUTHORED, and
    /// creating one puts structure in a file the user did not ask for.
    #[test]
    fn a_datetree_under_a_missing_path_appends_and_warns() {
        let out = datetree_effects(
            vec!["Nope".to_string()],
            capture_templates::TreeTypeAlias::Day,
            "* note\n",
            "* Other\n",
        );
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::End));
        let warn = warned(&out).expect("a misplaced note must say so");
        assert!(warn.contains("date tree under `Nope`"), "{warn}");
    }

    /// A week tree is two levels, not three — org's own arity.
    #[test]
    fn a_week_tree_stops_at_the_week() {
        let out = datetree_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Week,
            "* note\n",
            "",
        );
        let written = written_text(&out);
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 3, "year, week, body: {lines:?}");
        assert!(lines[1].contains("-W"), "the week label: {:?}", lines[1]);
        assert!(
            lines[2].starts_with("*** note"),
            "the body is level 3 under a level-2 week: {:?}",
            lines[2]
        );
    }

    /// The tracker, as it actually is: today's node holding three sections,
    /// each with its own table.
    fn tracker_on_disk() -> String {
        "\
* 2026
** 2026-09 September
*** 2026-09-16 Wednesday
**** Daily Overview
| Date | Urge | Episodes |
|------+------+----------|
| %U   |    3 |        1 |
**** Urge / Habit Episode Tracker
| Time | Thoughts | Urge |
|------+----------+------|
| 09:00 | bored   |    4 |
**** End of Day Reflection
| What pattern did I notice ? |   |
"
        .to_string()
    }

    /// CT.7, and the reason the whole plan exists: a row aimed at the Episode
    /// Tracker lands in ITS table.
    ///
    /// Org cannot express this with any built-in target. `table-line`'s search
    /// is bounded to "the end of current heading body"
    /// (`org-capture.el:260`), so aiming at the day node finds `Daily
    /// Overview` — the FIRST table — and files every episode into the wrong
    /// one. `file+olp+datetree` does not help: its path goes ABOVE the tree,
    /// not below the day. In emacs this needs a `(file+function …)` locator.
    ///
    /// The assertion is the line number. A resolver that scoped to the day
    /// node instead of the section would write the right TEXT in the wrong
    /// table, and a test checking only the row's content would pass.
    #[test]
    fn a_row_lands_in_the_section_it_names_not_the_first_table_of_the_day() {
        let out = datetree_effects_sub(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["Urge / Habit Episode Tracker".to_string()],
            capture_templates::EntryType::TableLine,
            "| 14:00 | restless | 6 |",
            &tracker_on_disk(),
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(11)),
            "after `| 09:00 | bored | 4 |` in the EPISODE table (line 11), not \
             line 7 which is the end of Daily Overview: {anchor:?}"
        );
        assert_eq!(written_text(&out), "| 14:00 | restless | 6 |\n");
    }

    /// The same template aimed at a different section goes to that one — the
    /// sections are addressable, not just the first.
    #[test]
    fn a_row_can_name_any_section_of_the_day() {
        let out = datetree_effects_sub(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["Daily Overview".to_string()],
            capture_templates::EntryType::TableLine,
            "| tomorrow | 2 | 0 |",
            &tracker_on_disk(),
        );
        let (_, anchor) = landed(&out);
        assert!(
            matches!(anchor, FileAnchor::Line(7)),
            "the end of Daily Overview's table: {anchor:?}"
        );
    }

    /// An `entry` with a `sub-olp` files after that SECTION's subtree, and
    /// re-levels against the section rather than the day — otherwise the body
    /// is nested one level too shallow for where it is written.
    #[test]
    fn an_entry_with_a_sub_olp_files_under_that_section() {
        let out = datetree_effects_sub(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["End of Day Reflection".to_string()],
            capture_templates::EntryType::Entry,
            "* a note\n",
            &tracker_on_disk(),
        );
        assert_eq!(
            written_text(&out),
            "***** a note\n",
            "a child of the level-4 section, not of the level-3 day"
        );
    }

    /// A `sub-olp` naming a section that is not there keeps the note and warns
    /// — the same rule every other missing target follows.
    #[test]
    fn a_missing_sub_olp_section_keeps_the_note() {
        let out = datetree_effects_sub(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["Nope".to_string()],
            capture_templates::EntryType::Entry,
            "* a note\n",
            &tracker_on_disk(),
        );
        // Falls back to the day node itself rather than losing the capture.
        let written = written_text(&out);
        assert!(written.contains("a note"), "the note survives: {written:?}");
    }

    /// The tracker's day sheet as a seed body, before re-levelling.
    const SEED: &str = "\
* Daily Overview
| Date | Urge |
|------+------|
* Urge / Habit Episode Tracker
| Time | Urge |
|------+------|

Cue table
| External | Internal |
|----------+----------|
* End of Day Reflection
";

    fn episode(seed: Option<&str>, on_disk: &str) -> Vec<Effect> {
        seeded_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["Urge / Habit Episode Tracker".to_string()],
            capture_templates::EntryType::TableLine,
            seed,
            "| 00:40 | 6 |",
            on_disk,
        )
    }

    /// The first episode of a day, with no sheet yet: the seed becomes the day
    /// and the row lands in the EPISODE table of that new sheet — not the
    /// Daily Overview above it, and not the cue table below it.
    #[test]
    fn a_seeded_capture_creates_the_day_with_the_row_in_its_section() {
        let out = episode(Some(SEED), "");
        assert_eq!(warned(&out), None);
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::Line(0)), "{anchor:?}");
        assert_eq!(
            written_text(&out),
            "\
* 2026
** 2026-09 September
*** 2026-09-16 Wednesday
**** Daily Overview
| Date | Urge |
|------+------|
**** Urge / Habit Episode Tracker
| Time | Urge |
|------+------|
| 00:40 | 6 |

Cue table
| External | Internal |
|----------+----------|
**** End of Day Reflection
"
        );
    }

    /// The seed is only for a MISSING day. Once today's sheet exists the row
    /// goes into it and nothing is seeded again — a second sheet under the
    /// same date would be the duplicate the seed exists to avoid.
    #[test]
    fn a_seed_is_not_used_when_the_day_exists() {
        let out = episode(Some(SEED), &tracker_on_disk());
        assert_eq!(written_text(&out), "| 00:40 | 6 |\n");
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::Line(11)), "{anchor:?}");
    }

    /// No seed, no day: the row is kept under the new date node, and the warn
    /// names the fix.
    #[test]
    fn an_unseeded_first_capture_warns_and_points_at_seed() {
        let out = episode(None, "");
        let written = written_text(&out);
        assert!(written.ends_with("| 00:40 | 6 |\n"), "{written:?}");
        let warn = warned(&out).expect("a row outside any table must say so");
        assert!(warn.contains("`Urge / Habit Episode Tracker`"), "{warn}");
        assert!(warn.contains("`seed`"), "{warn}");
    }

    /// The day exists but the section was renamed: kept, warned, and no hint
    /// about `seed`, which would not help.
    #[test]
    fn a_day_without_the_section_warns_without_the_seed_hint() {
        let on_disk = "* 2026\n** 2026-09 September\n*** 2026-09-16 Wednesday\n**** Other\n";
        let out = episode(Some(SEED), on_disk);
        assert!(written_text(&out).contains("| 00:40 | 6 |"));
        let warn = warned(&out).expect("warns");
        assert!(!warn.contains("seed"), "{warn}");
    }

    /// A seed that lacks the section still files the day and the row, and
    /// warns — both are the user's text.
    #[test]
    fn a_seed_without_the_section_files_both_and_warns() {
        let out = episode(Some("* Something else\n"), "");
        let written = written_text(&out);
        assert!(written.contains("**** Something else\n"), "{written:?}");
        assert!(written.ends_with("| 00:40 | 6 |\n"), "{written:?}");
        assert!(warned(&out).expect("warns").contains("the seed has no"));
    }

    /// An `entry` with a seed files as a child of the seeded section.
    #[test]
    fn a_seeded_entry_files_under_the_new_section() {
        let out = seeded_effects(
            Vec::new(),
            capture_templates::TreeTypeAlias::Day,
            vec!["Daily Overview".to_string()],
            capture_templates::EntryType::Entry,
            Some(SEED),
            "* a note\n",
            "",
        );
        let written = written_text(&out);
        assert!(
            written.contains("|------+------|\n***** a note\n**** Urge"),
            "{written:?}"
        );
    }

    /// A broken outline path quotes the WHOLE path, not the segment that broke
    /// the chain — the file may well have an `Inbox`, just not under `Work`.
    #[test]
    fn a_missing_olp_warns_with_the_whole_path() {
        let out = effects(
            capture_templates::Target::FileOlp {
                file: "/tmp/x.org".to_string(),
                olp: vec!["Work".to_string(), "Inbox".to_string()],
            },
            false,
            "* Work\n** Notes\n* Inbox\n",
        );
        let (_, anchor) = landed(&out);
        assert!(matches!(anchor, FileAnchor::End));
        let warn = warned(&out).expect("a misplaced note must say so");
        assert!(warn.contains("outline path `Work/Inbox`"), "{warn}");
    }
}

#[cfg(test)]
mod manifest_version {
    /// `:plugins` reads the installed release from the manifest, so the
    /// embedded text must carry the crate's version, as its first line.
    #[test]
    fn the_manifest_names_the_crates_version() {
        let text = std::str::from_utf8(&crate::LATTICE_MANIFEST).expect("the manifest is UTF-8");
        let want = format!("version = \"{}\"\n", env!("CARGO_PKG_VERSION"));
        assert!(text.starts_with(&want), "{text}");
    }
}
