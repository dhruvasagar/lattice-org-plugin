# org — the reference plugin

Org-mode for **[lattice](https://github.com/dhruvasagar/lattice)** — a modal,
GPU-accelerated, plugin-first text editor in Rust. Outline editing, TODO
workflow, tables, the clock, capture, refile, archive, the agenda and
org-roam, shipped as a single WebAssembly component.

| | |
|---|---|
| Version | `v0.6.3` · see [`CHANGELOG.md`](CHANGELOG.md) for what each release changed and the plugin API it builds against |
| The editor | [github.com/dhruvasagar/lattice](https://github.com/dhruvasagar/lattice) · [website](https://dhruvasagar.github.io/lattice/) · [install](https://dhruvasagar.github.io/lattice/install/) |
| This plugin's page | [dhruvasagar.github.io/lattice/plugins/org/](https://dhruvasagar.github.io/lattice/plugins/org/) |
| Writing your own | [plugin authoring guide](https://github.com/dhruvasagar/lattice/blob/main/docs/dev/guides/plugin-authoring.md) |
| The API it builds against | [`lattice-wit`](https://crates.io/crates/lattice-wit) · [`lattice-plugin-sdk`](https://crates.io/crates/lattice-plugin-sdk) |

**Contents:** [Installing it](#installing-it) ·
[What you can do with it](#what-you-can-do-with-it) ·
[Configuring it](#configuring-it) · [Documentation](#documentation) ·
[How it is built](#how-it-is-built) · [Developing it](#developing-it)

## Installing it

Org is published as a ready-built release with every `vX.Y.Z` tag. Pick one
of four routes:

| Route | Needs | When |
|---|---|---|
| [`lattice.toml`](#in-latticetoml--no-rust-toolchain-no-initrs) | nothing but lattice | the simplest install, and the one to start with |
| [`init.rs`, released build](#from-initrs--the-released-build) | an `init.rs` | you already configure lattice in code |
| [`init.rs`, from source](#from-source--require-it) | Rust, `wasm32-wasip2`, clang | an unreleased `main`, or your fork |
| [by hand](#the-manual-way--stage-it-yourself) | Rust, `wasm32-wasip2`, clang | developing the plugin |

### In `lattice.toml` — no Rust toolchain, no `init.rs`

Needs **lattice 0.10.12 or later**. Add a `[plugins.org]` table to
`~/.config/lattice/lattice.toml`:

```toml
[plugins.org]
release = "dhruvasagar/lattice-org-plugin"
# version = "v…"     # optional: stay on one release tag; omitted, the newest built for your editor
# sha256 = "…"       # optional: the exact bytes, the first word of the release's .wasm.sha256
```

or the one-line form, `org = "dhruvasagar/lattice-org-plugin"` (with `@v…`
for a tag) under `[plugins]`. Then `:reload-config`, or restart lattice.

It installs exactly what the `init.rs` route below installs: the build made
for your editor's plugin API, checked against the release's checksum and the
manifest inside it, into `~/.config/lattice/plugins/org/`. Org's mode turns on
by itself for `.org` files, so there is no mode to enable. If your `init.rs`
also installs org, its declaration is the one used, and lattice warns that
both files name it. The fields and the messages you may see are in lattice's
[plugins guide](https://github.com/dhruvasagar/lattice/blob/main/docs/user/plugins.md#installing-plugins-from-lattice-toml).

To install **and configure** org from the one file, see
[Configuring it](#configuring-it).

### From `init.rs` — the released build

The same released build, declared in your config's `register_plugins`.
It needs no Rust beyond the toolchain your `init.rs` already uses, and no
`wasm32-wasip2` target or clang for org itself. You need **lattice 0.10.6 or
later**, the release that speaks plugin API 0.7.1.

Your `init.rs` needs the `plugin-manager` seam. A config scaffolded by lattice 0.9.11 or later has it already:
`register_plugins` is there, with a commented-out example that installs org.
An older config needs three additions in `~/.config/lattice/init/`:

1. `wit/init.wit`, inside `world init { … }`:

   ```wit
   import plugin-manager;
   export register-plugins: func();
   ```

2. `"plugin-manager"` in the manifest's `provides` — at the top of
   `src/lib.rs`, or in `plugin.toml` if your config has one;
3. a `fn register_plugins() { … }` in your `impl Guest`, holding the call below
   (or the source build's, further down).

Then, in `register_plugins`:

```rust
fn register_plugins() {
    use lattice::plugin_host::plugin_manager::{self, ReleaseSpec};
    plugin_manager::require_release(&ReleaseSpec {
        name: "org".to_string(),
        repo: "dhruvasagar/lattice-org-plugin".to_string(),
        // A release tag. `None` takes the newest release built for your
        // editor instead, and `:plugin-update org` moves it to a newer one.
        version: Some("v0.6.3".to_string()),
        // Optionally pin the exact bytes: the first word of the release's
        // `org-<version>-api<M>.<m>.wasm.sha256`.
        sha256: None,
        // org-mode turns itself on for `.org` files.
        enable_mode: None,
    });
}
```

Then `:reload-config` (or restart lattice). Lattice downloads the build made
for its own plugin API (`org-<version>-api<M>.<m>.wasm`), checks it against
the checksum the release publishes beside it and against the manifest inside
it, and installs it into `~/.config/lattice/plugins/org/`. From then on,
starting the editor makes no network request.

**Check it worked** (either release route): `:plugins` lists `org` with its source,
`release dhruvasagar/lattice-org-plugin@v…`, and opening a `.org` file puts
you in `org-mode`. If it was refused, it is under the failed loads in
`:plugins` with the reason — a release with no build for your editor says
which it has, and an editor older than 0.10.6 says the version org needs.

**Updating:** with a tag, change it and `:reload-config`. With `None`,
`:plugin-update org` (or `u` on its row in `:plugins`) installs a newer
release when there is one, and keeps what you have when there is not.

Then point org at your notes — see [Where org may write](#where-org-may-write).

### From source — `require` it

Builds org on your machine: needs Rust, the `wasm32-wasip2` target and clang
(org's tree-sitter grammar is C), and network access on a cold first build for
the grammar clone. The way to run an unreleased `main`, or your own fork.

```rust
fn register_plugins() {
    use lattice::plugin_host::plugin_manager::{self, GitSource, PluginSource, PluginSpec};
    plugin_manager::require(&PluginSpec {
        name: "org".to_string(),
        source: PluginSource::Git(GitSource {
            url: "https://github.com/dhruvasagar/lattice-org-plugin".to_string(),
            // A release tag, so every boot builds the same plugin. `None`
            // tracks the default branch instead — newer, and unreleased.
            rev: Some("v0.6.3".to_string()),
        }),
        enable_mode: None,
        // `true` = build only if the artifact is missing, never rebuild.
        pinned: false,
    });
}
```

`require` **records** the spec and returns; the host clones, builds and loads
org after your config's registration returns, off-thread — a git clone and a
cargo build never sit inside a guest call on the boot path. So on a cold
first run org appears once its build finishes, and instantly thereafter from
`~/.config/lattice/plugins/`. `PluginSource::Local("~/src/lattice-org-plugin".to_string())`
builds a checkout of yours in place instead, so an edit and `:reload-config`
picks it up.

To switch between the two, replace one call with the other (keep
`name: "org"`) and `:reload-config`.

### The manual way — stage it yourself

Useful when you are developing the plugin, or want no build on the editor's
boot path at all.

```sh
git clone https://github.com/dhruvasagar/lattice-org-plugin
cd lattice-org-plugin
cargo build --release --target wasm32-wasip2

mkdir -p ~/.config/lattice/plugins/org
cp target/wasm32-wasip2/release/lattice_org_plugin.wasm \
   ~/.config/lattice/plugins/org/component.wasm
```

That one file is the whole plugin: its manifest is embedded in it. The `.wasm`
filename does not matter; the contract is **exactly one** `.wasm` in the
directory. Two is an error, and so is none.

Then set `org.directory` (and `org.roam-directory`, if you use roam) to where
your notes live — see [Where org may write](#where-org-may-write) — and start
lattice. Discovery finds the directory, reads the manifest, and drains each
seam.

## What you can do with it

Org-mode as emacs has it, driven by vim's keys. `<leader>o…` is org's prefix
throughout, and the emacs chords (`C-c C-c`, `C-c C-e`, `C-c n …`) work too.
Each part below has its own manual inside the plugin, which `:help` opens; the
same pages are in [`doc/`](doc/).

### Outlines and TODOs

Headlines fold with `<Tab>`, and promote, demote and move as subtrees
(`<leader>oh` / `<leader>ol`, `<leader>oH` / `<leader>oL`, `<leader>oK` /
`<leader>oJ`). `]]` and `[[` jump between headlines. `ih` / `ah` select a
headline and `ir` / `ar` a subtree, so `dar` deletes one and `yar` copies it. `<leader>ot` cycles the
TODO keyword, `<leader>oS` (`C-c C-t`) picks one from a menu, `<leader>o,`
cycles the priority and `<leader>o:` sets tags. `<leader>os` schedules an
entry and `<leader>od` gives it a deadline. Checkboxes, lists, tables (`<Tab>`
aligns), links (`<CR>` follows) and timestamps (`<C-a>` / `<C-x>` step the
part under the cursor) all have their own keys.

Your own TODO states, in emacs' syntax, one sequence per element, each state
with a key for the menu:

```toml
[org]
todo-keywords = [
  "sequence: TODO(t) NEXT(n) | DONE(d)",
  "sequence: WAITING(w) HOLD(h) | CANCELLED(c)",
]
```

`:help org`, or [`doc/org.md`](doc/org.md).

### The agenda

`:org-agenda` (or `<leader>oa`, `C-c a`, from any buffer) gathers every
scheduled, deadlined and dated headline across your files into one view. Its
rows are the lines of your files, not copies: editing a row edits the file,
and `:w` saves it. `<leader>ot` and `<leader>o,` change a row's state and
priority in place, `m` marks rows and `x` acts on all the marked ones, and `gD`
changes the view: a day, week, month or year, the log, and the clock report.

```toml
[org]
agenda-files = ["~/notes", "~/work/notes"]   # files or directories; default org.directory
```

Named agendas (emacs' `org-agenda-custom-commands`) go in
`org.agenda-custom-commands`, chosen from `<leader>oa`. Repeating tasks
marked `:STYLE: habit` show a consistency graph under their row. See
`:help org` (Agenda, and Repeating tasks and habits).

### Capture, refile and archive

`<leader>oc` (from any buffer) opens your capture templates. A capture is a
draft file of its own, so several can be open at once, `:w` keeps one for
later and `<leader>oC` brings it back. `C-c C-c` files it, `C-c C-k` throws it
away. `<leader>or` refiles the subtree at the cursor under a headline you
pick, and `<leader>o$` archives it into `<file>_archive`.

```toml
[[org.capture-templates]]
key = "t"
description = "todo"
target = { file = "~/notes/inbox.org", headline = "Tasks" }
body = """
* TODO %?
%U
"""
```

Templates can file into a headline, an outline path, today's date tree or a
table row, and can start a clock. `:help org` (Capturing) has every target
and placeholder.

### Clocking

`<leader>oxi` clocks in on the entry at the cursor, `<leader>oxo` clocks out
and writes the elapsed time into its `LOGBOOK`, and the running clock shows in
your modeline. `<leader>oxj` jumps back to it and `<leader>oxr` resumes the
last one. The agenda's clock report (`gD r`) shows where the time went.

### Org-roam

A Zettelkasten over the org files you already have, addressed by `:ID:` so a
link survives a rename. It is off until its directory exists:

```toml
[org]
roam-directory = "~/notes/roam"
```

`<leader>onf` (`C-c nf`) finds a note by title or alias and creates it if
there is none, `C-c n i` in Insert mode links one at the cursor,
`:org-roam-backlinks` shows what links to the note you are in, and
`<leader>ondd` opens today's journal. `:help org.roam`, or
[`doc/roam.md`](doc/roam.md).

### Babel: running source blocks

`C-c C-c` in a `#+begin_src` block runs it in the background and writes its
output under it as `#+RESULTS:`, byte for byte as emacs writes it. Nothing
runs until you list a language, and that list is the permission: org may run
only the programs you name.

```toml
[[org.babel.languages]]
name    = "sh"         # the word after #+begin_src
command = "sh"

[[org.babel.languages]]
name    = "python"
command = "python3"
ext     = "py"
value   = "python"     # lets :var hand the block values, and :results value work
```

```org
#+begin_src sh
echo hi
#+end_src

#+RESULTS:
: hi
```

`C-c C-v b` runs every block in the buffer and `C-c C-v s` every block under
the headline. Header arguments work as in emacs: `:var` hands a block values
(from a table or another block's result), `:noweb` puts one block in another,
and `:session` keeps an interpreter running between blocks. `C-c C-v t`
tangles the `:tangle` blocks out to files, which may be written only under
`org.directory` and `org.babel.tangle-directories`. `org.babel.confirm`
(on by default) asks before each run. `:help org.babel`, or
[`doc/babel.md`](doc/babel.md).

### Export: HTML, Markdown, LaTeX and PDF

`C-c C-e` opens emacs' export dispatcher, with the same letters: `h h` writes
`notes.html` beside the file, `m m` Markdown, `l l` LaTeX and `l p` a PDF;
`h o` / `l o` export and open the result beside the org file. `C-s` exports
only the subtree at the cursor, `C-b` only the body. `#+OPTIONS:`, `#+TITLE:`
and the `:noexport:` / `:export:` tags mean what they mean in emacs. Exports
run in the background.

An export may write only under `org.directory`, `org.roam-directory` and the
directories you add. A PDF compile runs only the steps you name:

```toml
[org.export]
directories = ["~/src/my-project"]   # e.g. to export a project's README.org

[[org.export.latex-pdf-process]]
command = "latexmk"
args    = ["-pdf", "-interaction=nonstopmode", "-output-directory=%o", "%f"]
```

In the GUI, `l o` opens the PDF in lattice and reloads it in place on each
export, so it doubles as a live preview. `:help org.export`, or
[`doc/export.md`](doc/export.md).

### The assistant: org in a language-model chat

Org gives lattice's language models tools over your files: the agenda,
entries by tag or state, clocked time and roam notes. Changes go through
org's own commands, and each is shown to you as a diff first. With a model set
up for lattice's chats, four commands start a workflow:

| Command | Does |
|---|---|
| `:org-plan-day`, `:org-plan-week` | plan from what is scheduled, due and overdue |
| `:org-review` | a weekly review |
| `:org-report` | a report of what you worked on |

`:llm org-research <topic>` researches into your roam notes. The same tools
reach Claude Code and other MCP clients while lattice runs:

```toml
[llm]
serve_tools = true
```

```sh
claude mcp add --scope user lattice -- lattice --mcp
```

`:help org.assistant`, or [`doc/assistant.md`](doc/assistant.md).

### Plugins built on org

- **[org-clients](https://github.com/dhruvasagar/lattice-org-clients-plugin)**:
  one org file per client. Every client's tasks join your agenda, the capture
  menu gains a `Client` group, the agenda dispatcher a per-client dashboard,
  and `<leader>e` opens a menu to find, onboard and archive clients. It adds
  to org's options rather than overwriting yours, so your own templates and
  agendas come first.

## Configuring it

**Install and configure in one file.** `[plugins.org]` installs org; `[org]`
and the tables under it are org's own options. Lattice holds those until org
loads and declares them, so the order of the tables does not matter:

```toml
# ~/.config/lattice/lattice.toml

# Install org from its GitHub releases.
[plugins.org]
release = "dhruvasagar/lattice-org-plugin"

# Configure it.
[org]
directory = "~/notes"               # where org may write
roam-directory = "~/notes/roam"
agenda-files = ["~/notes"]
inline-images = true

[[org.capture-templates]]
key = "t"
description = "todo"
target = { file = "~/notes/inbox.org", headline = "Tasks" }
body = """
* TODO %?
%U
"""
```

The two tables are independent: deleting `[plugins.org]` does not uninstall
org (`:plugin-unload org`, then `:plugin-clean!`, does), and `[org]` does
nothing until org is installed. A misspelt option is reported in `*messages*`
once org has loaded. `:set org.<name>=…` changes one for the session.

**From `init.rs`.** The same options, set in code for every session — in
`register_options`, even
though org has not loaded yet: lattice holds each value and applies it when
org declares the option
([lattice's `init.rs` guide](https://github.com/dhruvasagar/lattice/blob/main/docs/user/init.md#configuring-user-plugins-that-load-after-you)):

```rust
fn register_options() {
    config::set_option("org.directory", "~/notes");
    config::set_option("org.roam-directory", "~/notes/roam");
    config::set_option("org.agenda-files", "~/notes");
    config::set_option("org.inline-images", "true");
}
```

Setting `org.directory` and `org.roam-directory` here rather than from a
`pre-plugin-loaded` handler matters: org's file access follows them, and set
up front they are in place for org's first load instead of costing a reload.

Where both files set an option, `init.rs` wins: it is applied after `lattice.toml`.

### Where org may write

Archive, refile, capture, tangle and export write to files other than the one
you are in, and lattice checks every such write against org's file grant. That
grant **follows org's own options**:

| Option | Default | Org may write under |
|---|---|---|
| `org.directory` | `~/org` | your org directory |
| `org.roam-directory` | `~/org-roam` | your org-roam notes |
| `org.babel.tangle-directories` | none | more directories `:org-babel-tangle` may write into |
| `org.export.directories` | none | more directories an export may write into, such as a project's, to export its `README.org` |

The first two defaults are emacs's own (`org-directory`,
`org-roam-directory`). Setting any of these options — from your `init.rs`, or
live with `:set` — is how you move the access; there is no separate grant to
edit. Org reloads itself when the value changes, and `:plugins` shows what is
in force (`fs:write ~/notes (org.directory)`). A write outside all of them is
refused with a message naming the option to change. Org itself cannot change
these options: only your configuration can.

An export to PDF also runs programs: only the commands you name in
`org.export.latex-pdf-process`, and only when your config file names them. A
value set with `:set` is not granted. [`doc/export.md`](doc/export.md) has
the whole of export, and `:help org.export` opens the same page in lattice.

A directory that does not exist is fine: roam stays off until
`org.roam-directory` exists, and capture drafts fall back as if `org.directory`
were unset. This needs lattice **0.10.1** or later; an older editor refuses the
plugin by name.

`:set org.<Tab>` lists the full catalogue with its docs, and `:help org` opens
the plugin's own manual — which ships *inside* the component, so it is always
the manual for the version you are running.

## Documentation

The manual ships inside the component, so `:help` always opens the one for
the version you run. The same pages are in [`doc/`](doc/):

| `:help` | File | Covers |
|---|---|---|
| `org` | [`doc/org.md`](doc/org.md) | headlines, TODO states, tags, lists, tables, links, timestamps, images, the clock, archive, refile, capture and its templates, habits, the agenda |
| `org.roam` | [`doc/roam.md`](doc/roam.md) | notes, links and backlinks, the journal, note templates |
| `org.babel` | [`doc/babel.md`](doc/babel.md) | running blocks, results, `:var`, noweb, sessions, tangling |
| `org.export` | [`doc/export.md`](doc/export.md) | the dispatcher, HTML, Markdown, LaTeX and PDF, what is exported, where it goes |
| `org.assistant` | [`doc/assistant.md`](doc/assistant.md) | the tools, the workflows, Claude Code and other agents |

`:options org.` lists every option with its value and its documentation, and
`:describe-option org.<name>` gives one in full.

## How it is built

It is the first real consumer of lattice's `language` seam, and by now of
fifteen others — see [the seams it provides](#the-seams-it-provides), which
the manifest's `provides` (at the top of `src/lib.rs`) is the source of truth
for.

Design lives in the lattice tree:
[`org-mode.md`](https://github.com/dhruvasagar/lattice/blob/main/docs/dev/architecture/org-mode.md),
plus `org-capture.md`, `org-roam.md` and `org-todo-keywords.md` beside it.
Sequencing is under
[`slice-plans/`](https://github.com/dhruvasagar/lattice/tree/main/docs/dev/operations/slice-plans)
(finished plans move to `slice-plans/archive/`).

**This lives outside the lattice tree, and that is the point.** It is what a
user's plugin manager downloads, or clones and builds, so it has to work as
an ordinary external repository rather than as a directory someone remembered to
exclude. It began as `examples/org-plugin` and moved out at OM.6.

It is not a bundled plugin and never will be: org's grammar is 2.2 MB of
generated C maintained outside crates.io, and design §1's whole argument is
that such a grammar is *the plugin's* build artefact, not the editor's.
Vendoring it would mean every lattice build either carried that weight or
reached the network.

### The seams it provides

| seam | what org contributes |
|---|---|
| `language` | the `org` language: `.org` / `.org_archive`, the grammar, `queries/highlights.scm` + `queries/folds.scm` |
| `modes` | `org-mode` (major) plus the minors — `org-todo-mode`, `org-table-mode`, `org-babel-mode`, `org-export-mode`, `org-agenda-mode`, `org-global-mode` |
| `grammar` | every action, motion and text object the modes bind: promote/demote, subtree move, `]]` / `[[` / `g{`, `ih`/`ah`/`ir`/`ar`, TODO and priority cycling, checkboxes, timestamps, links, table editing, the clock, archive / refile / capture, the agenda's bulk marks, and org-roam's commands |
| `config` | `org.todo-keywords`, `org.todo-keyword-styles`, `org.highest-priority`, `org.inline-images`, `org.capture-templates`, `org.directory`, `org.capture-drafts-directory`, `org.agenda-files`, `org.roam-directory`, `org.roam-dailies-directory`, `org.roam-capture-templates`, and babel's `org.babel.*` (`enabled`, `confirm`, `languages`, `tangle-directories`, `min-lines-for-block-output`, `max-output-lines`), and export's `org.export.*` (where it may write, how it opens what it made, the `#+OPTIONS:` defaults, the HTML head, the LaTeX class and the PDF steps; `:options org.export.` lists them) |
| `theme` | one theme element per TODO keyword, so `:colorscheme` recolours your own states |
| `media` | inline `[[file:diagram.png]]` images, on the GPUI peer |
| `scanned-excerpt-source` | dated rows for the agenda — what a row is, when it falls, how it sorts, and which files to scan |
| `multibuffer-view-source` | the agenda **view** itself: its buffer name, reuse policy and input model |
| `picker-source` | refile targets, capture drafts (`<leader>oC`), and org-roam's find-node, insert-node and backlinks pickers |
| `completion-source` | org-roam nodes, offered inside an `[[…]]` link |
| `transient-source` | the capture menu (one key per template), the TODO-state menu, the agenda's `gD` view menu and its `x` bulk menu, and export's `C-c C-e` dispatcher with its subtree-only and body-only switches |
| `signs` | the `>` an agenda row wears when it is marked for a bulk action |
| `decorations` | which agenda rows carry that mark — re-asked through `refresh-decorations`, because a mark changes no text |
| `events` | the clock's session, its minute wake and its modeline segment |
| `llm-tools` | tools for lattice's LLM chats: `org.agenda` (what is scheduled, due and overdue, for a day, a week or a range, optionally by match), `org.query` (entries by tags, properties or TODO state), `org.entry` (one entry whole, by its ref or `ID`), `org.clock` (clocked time over a range, per entry, file or tag), `org.notes` (roam notes by title, alias or tag, with backlinks), read through the agenda's own scan so the assistant and `:org-agenda` agree; and `org.change`, which sets an entry's TODO state, schedule, deadline or tags, adds a note to its log or refiles it, or captures something new through one of your capture templates, through the verbs the keys use and hands the edit to lattice's review. Five workflows ride with them as chat profiles (`org`, `org-plan`, `org-review`, `org-report`, `org-research`), opened by `:org-plan-day`, `:org-plan-week`, `:org-review` and `:org-report`. The same tools reach Claude Code and other MCP or ACP agents through `lattice --mcp` (`llm.serve_tools`); see `:help org.assistant` |
| `help` | `doc/org.md`, `doc/roam.md`, `doc/babel.md` and `doc/export.md`, shipped inside the component; `:help org`, `:help org.roam`, `:help org.babel`, `:help org.export`. The host adds the `org` prefix from the manifest id, so the files are named for the topic without it |

### Extending it from another plugin

Org is meant to be built on. Another plugin can add to three of its options,
`org.agenda-files`, `org.capture-templates` and `org.agenda-custom-commands`,
through lattice's option contributions: the user's own value comes first and
is never changed, and `:describe-option` lists what each plugin added. And it
may run two of org's commands from its own actions, picker rows and menus,
because org's manifest exports them:

| command | what another plugin uses it for |
|---|---|
| `org-agenda-command` | open a named agenda, optionally narrowed (`org-agenda-command e file:acme.org`) |
| `org-capture-menu` | open the capture menu at a group: the group's key, and optionally the file to capture into (`org-capture-menu e ~/org/clients/acme.org`) |

Every other org command stays org's own.

[org-clients](https://github.com/dhruvasagar/lattice-org-clients-plugin) is
built this way, and is the small example to read: it adds a folder of client
files to the agenda, a `Client` capture group and a per-client dashboard,
with no agenda or capture code of its own.

The grammar is [`nvim-orgmode/tree-sitter-org`](https://github.com/nvim-orgmode/tree-sitter-org),
compiled to wasm by `build.rs`.

**Nothing in lattice knows what a headline is.** The host changes org needed
are all generic and none of them names org: a language index on the mode
registry, a `target-language` field on the mode declaration, a lifted
restriction that had kept majors off the `modes` seam, and — most recently —
the `multibuffer-view-source` seam, which lets any plugin own a view rather
than only feeding rows to one the host built. The `scanned-excerpt-source`
seam is generic in the same way: the plugin declares which file extensions it
wants offered, so lattice never learns what a `.org` file is either. It was
called `agenda-source` until it was pointed out that its record is an excerpt
plus an ordering plus a group header, with nothing about org, dates or TODOs
in it.

### Sixteen seams from one component

A component implements exactly ONE WIT world, so a plugin providing sixteen
seams needs a world importing all sixteen. Bundled plugins get theirs written
into lattice's own `wit/` — but an external plugin cannot add a world to
someone else's package.

It does not need to. WIT `include` composes worlds, and `wit-bindgen` resolves
an `inline` package against the interfaces found at `path`, so this plugin
declares its own world locally and gets one `Guest` trait carrying both
exports. **Nothing in lattice changes to allow it** — see `src/lib.rs`.

Three details, each a build error if missed: `include` needs the version
(`@0.5.0`); `generate_all` is required or wit-bindgen demands a `with` mapping
per reached interface; and the inline package needs a name distinct from
lattice's.

**And one that is not a build error — it is worse.** Several seams are declared
BARE (`export lattice:plugin-host/picker-source@0.5.0;`) rather than by
`include`-ing their world, because those worlds import `logging`. A component's
import set is fixed for the whole artefact and must resolve on EVERY linker it
is instantiated against, including the grammar seam's **synchronous** one where
`logging` is deliberately absent. An import that cannot resolve there fails the
WHOLE component, silently — one `logging::log` call once took the entire plugin
down.

`wit/` here is **generated, not vendored** — `build.rs` writes it from the
[`lattice-wit`](https://crates.io/crates/lattice-wit) dependency on every
build, and it is gitignored. A hand-copied `wit/` is how this repo once drifted
three ABI changes behind the editor, with the only symptom being that org
silently stopped loading.

That dependency pin **is** the ABI generation this plugin targets:

```toml
[dependencies]
lattice-plugin-sdk = "0.5"   # typed config shapes
[build-dependencies]
lattice-wit = "0.5"          # the WIT package -> wit/
```

Both come from crates.io, so building this component needs no checkout of
lattice. That was not always true: every lattice dependency here was once an
*absolute* path into the author's home, and because cargo resolves
`[dev-dependencies]` as part of the BUILD graph — not just the test graph —
even `cargo build --release --target wasm32-wasip2` failed on any other
machine. The host-side tests that need a real editor now live in a separate
package (see [Tests](#tests)) precisely so they cannot gate anyone's install
again.

### Per-level headlines, and why they were the interesting part

Org's headline marker is **one node whose text length is the level**:
`(headline (stars) (item))`, where `stars` is `*`, `**`, `***`… Markdown's
grammar instead gives each level its own node (`atx_h1_marker` …
`atx_h6_marker`), so per-level capture there is six ordinary patterns.

Here the level has to come from the *text*, which means `#eq?` predicates —
and **no query bundled with lattice used one**, so this plugin is also what
proved the pipeline evaluates them. It does: tree-sitter's `QueryMatches`
filters on text predicates as it advances, so nothing host-side was needed.
`tests/org_headlines.rs` **in this repo** pins it, including the negative —
that a headline carries *only* its own level, which is what fails if
predicates are ever silently dropped. It lives here rather than in lattice
because the query it exercises is this plugin's, and lattice's CI should not
depend on a grammar it does not ship.

Upstream's own `highlights.scm` cycles three levels with `#match?` regexes
(`^(\*{3})*\*$` matches 1, 4 and 7 stars). This one wants true per-level 1–6,
and `#eq?` says that directly.

### Variable-font headlines come free

The stars are captured as `@punctuation.special` (→ `Style::Markup`, the same
style markdown's `#` markers take) and the title as `@text.title.N`. The GPUI
peer's `heading_scale_split` looks for the first run whose resolved
`scale > 1.0` and knows nothing about which grammar produced it — so
`[stars at base size][title scaled]` renders as two pieces on one baseline,
with **zero renderer changes**. Pinned by
`cells_paint::tests::org_headlines_scale_without_any_renderer_change`.

## Developing it

### Building it

```sh
cargo build --release --target wasm32-wasip2
```

Nothing else — no lattice checkout, no emscripten, no docker, no tree-sitter
CLI. `build.rs` clones the grammar into `grammar-src/` and compiles it with
`scripts/build-wasm-grammar.sh`, which needs **clang and a rustup toolchain**
and nothing more.

> **The clang has to be able to target wasm32**, and on macOS the default one
> cannot. Apple clang ships without the WebAssembly backend:
>
> ```
> error: unable to create target: 'No available targets are compatible
> with triple "wasm32-unknown-unknown"'
> ```
>
> `brew install llvm`, then build with `CLANG=$(brew --prefix llvm)/bin/clang`.
> Linux distributions' clang has the backend already.

**A failed grammar build does not fail the build.** `build.rs` embeds empty
bytes and warns, so the host rejects the registration with a named reason
instead of a reference plugin becoming a compile error. The cost is that a
green build is not proof of a working plugin — if org loads but parses
nothing, check the build log for `grammar build failed`, and check your clang.
CI asserts the grammar is over 100 KB for exactly this reason; a real one is
~340 KB.

The component lands at `target/wasm32-wasip2/release/lattice_org_plugin.wasm`,
with its manifest embedded — the `lattice-manifest` section written at the top
of `src/lib.rs`, where each of its fields is explained. There is no
`plugin.toml` to stage beside it.

The order of `provides` is cosmetic — the loader sorts by real registration
dependency before draining, so a manifest that lists `modes` before `grammar`
still resolves every keymap binding. That was not always true, and org is the
plugin it would have bitten.

`capabilities` covers two things. The two `fs:write` grants follow
`org.directory` and `org.roam-directory` ([Where org may
write](#where-org-may-write)); archiving, refile and capture need them, and
the same grant covers the *read* a `headline` capture target needs to find its
insertion point. Without them the outliner, tables and the agenda all still
work and those three chords say they were refused.

`state:write` is the plugin's own store. Each capture records its target and
the buffer it was started from there, which is what lets a saved draft be filed
after a restart.

`default_modes` is load-bearing: it is what publishes the enablement request
for each mode named, and without it a mode registers correctly and simply never
activates — the chords are silently dead. Five are named because they answer
different questions: `org-todo-mode` is keyword cycling *inside org files*,
`org-table-mode` is table editing in them, `org-babel-mode` is running their
source blocks and `org-export-mode` is exporting them (each with a switch of
its own, `org.babel.enabled` and `org.export.enabled`, through the manifest's
`mode_gates`, because they are the parts of org that run programs), and
`org-global-mode` is the
`<leader>o` prefix (capture, agenda, roam) that has to work *wherever you are*.
It is `<leader>o` and not `<C-x>o`: org's MAJOR keymap binds a TERMINAL `<C-x>`
(timestamp decrement), so inside an org buffer `<C-x>` fires that and never
waits for a second key — a prefix in one layer against a terminal binding in
another is the ambiguity vim settles with `timeoutlen`, which lattice does not
have.

**An `ActivationPolicy` is not a substitute for being listed here**, and this
README said otherwise until 2026-08-30: `org-table-mode` was described as
riding the major. It does not. `auto_activatable_minors` filters on enablement
*before* policy, so a minor that is never enabled is never asked where it may
activate — and the eleven table chords, `<Tab>` between cells among them, did
nothing on a default install. Nothing caught it because no test read this file;
one does now.

`org-agenda-mode` is the one genuinely absent, for a reason about activation
rather than enablement: the agenda view's major is `multibuffer-mode`, which no
policy here could reach, so the provider that builds the view activates it.

It also auto-registers the single `org.enabled` gate, so `:set org.enabled=false`
turns all three off together and leaves the outliner and highlighting.

In normal use the plugin manager does this for you from the git source
(PM.5–PM.8) and caches the build under `~/.config/lattice/plugins/`.

### Tests

Two suites, deliberately in different packages.

**The component's own** — pure functions, no editor:

```sh
cargo test
```

**The integration suite** — boots a real editor, loads this component through
the loader and dispatches chords. It lives in `integration/`, its own package
with its own workspace, because its dependencies are lattice's host crates and
those would otherwise sit in this package's build graph and break everyone's
install. It needs a lattice checkout **beside this one**:

```
<somewhere>/lattice-org-plugin
<somewhere>/lattice
```

```sh
cargo build --release --target wasm32-wasip2   # first, always
cd integration
cp ../../lattice/Cargo.lock .                  # once, on a fresh clone
cargo test
```

The component build is not optional. Every test **skips** when the artefact is
absent — printing `skipping: component not built` — so running them without it
reports green while testing nothing. CI greps its own run for that line.

`integration/Cargo.lock` is not committed. Its dependency graph is lattice's,
through the path dependencies, so a committed copy went stale every time
lattice gained a dependency. Seed it from lattice's lock instead, which CI does
on every run. Without a seed, resolution fails: the tree reaches a yanked
`bisync`, which cargo accepts only when a lockfile already names it. After
that, cargo keeps the file up to date itself; copy lattice's again whenever you
want the editor's exact pins back.

### Releasing

A release is a commit and a `vX.Y.Z` tag. Pushing the tag runs
`.github/workflows/release.yml`, which calls lattice's reusable
`plugin-release.yml`: it checks the tag is the crate version, builds org with
lattice's `scripts/build-plugin.sh`, and publishes a GitHub release — the tag
message as its notes — carrying `org-<version>-api<M>.<m>.wasm` and its
`.sha256`. That asset is what `require_release` installs.

```sh
scripts/release.sh                 # the current version and what each bump gives
scripts/release.sh minor --dry-run # every step, nothing changed
scripts/release.sh minor           # bump, promote the changelog, commit, tag
git push origin main && git push origin vX.Y.Z
```

Write what changed under `## Unreleased` in `CHANGELOG.md` as it lands; the
script retitles that section with the version and date, records the plugin API
the release builds against (`lattice:plugin-host@…`, from the locked
`lattice-wit`), and uses the section as the tag message. It also bumps `Cargo.toml`, `Cargo.lock` and the
version in this README — the `| Version |` row, the `rev:` pin and the
`version:` pin above — and refuses to tag if any of those lines is out of
shape. It stops before pushing.
