# org

Org files (`.org`, `.org_archive`) get syntax highlighting and folding from
this plugin. It contributes the language through lattice's `language` seam —
the grammar and its queries ship inside the plugin, so unloading it takes org
support with it and leaves nothing behind.

## Headlines

Each level gets its own size and colour, `*` through `******`:

```org
* Top level
** Second
*** Third
```

The stars stay at body size while the title scales, sharing one baseline —
the same two-piece rendering markdown's `#` headings get. Beyond six stars a
headline keeps heading styling at level six; org has no depth limit, but the
theme's size ramp does.

This is the one place org's grammar is genuinely harder than markdown's.
Markdown gives each heading level its own node, so a query can name them.
Org's marker is a **single node whose text length is the level**, so the query
compares that text — `#eq?` predicates, which no built-in lattice query had
needed before org.

## Source blocks

A `#+begin_src` block is highlighted by the language it names, not by org:

```org
#+begin_src rust
fn main() { println!("hi"); }
#+end_src
```

`fn` there is a Rust keyword, coloured by Rust's own grammar. This is the same
mechanism markdown's fenced blocks use — org contributes an injection query and
the host resolves the named language against the SAME registry a top-level
buffer uses, so any bundled language works and so does another plugin's.

Header arguments are fine: `#+begin_src rust :results output` still injects,
because only the block's first parameter is read as the language.

A language nothing has a grammar for — `#+begin_src cobol` — leaves the body
plain rather than failing. Short names resolve through the same aliases the rest
of the editor uses (`rs`, `py`, `js`, `sh`, `rb`, `ts`, `yml`), so
`#+begin_src py` is Python. A name with no grammar and no alias, `emacs-lisp`
being the one org users hit most, is simply plain text.

Only `src` blocks inject. `#+begin_example`, `#+begin_quote` and the rest are
verbatim or prose by definition, and stay that way even when they name a
language.

Running a block and keeping its output under it, `C-c C-c` in the block, is
babel: see [`org.babel`](help:org.babel).

## Clocking

Track time against an entry. The clock line lives in a `:LOGBOOK:` drawer under
the headline, newest first, and the file is the only record — nothing is kept
elsewhere, so a clock survives a restart and can be closed by any editor.

| chord | command | what it does |
|---|---|---|
| `<leader>oxi` | `:org-clock-in` | start a clock on the entry at the cursor |
| `<leader>oxo` | `:org-clock-out` | close it, writing the end stamp and elapsed time |
| `<leader>oxq` | `:org-clock-cancel` | discard it, leaving no trace |
| `<leader>oxj` | `:org-clock-goto` | jump to the entry the clock is on |
| `<leader>oxr` | `:org-clock-resume` | start a clock on the last entry clocked |

Each is one registration reachable two ways — the chord and the `:` line run the
same code.

```org
* TODO Write the clocking slice
:LOGBOOK:
CLOCK: [2026-08-29 Sat 10:45]--[2026-08-29 Sat 12:15] =>  1:30
:END:
```

While a clock runs the modeline shows `◷ 0:14` and the entry's headline, updated
once a minute off the keystroke path — typing is never delayed by it.

Times are **local**, not UTC, and the drawer is created for you if the entry has
none. The clock line goes below any `SCHEDULED:`/`DEADLINE:` line and any
`:PROPERTIES:` drawer, which is where org puts it.

`:org-clock-resume` picks the last entry you clocked back up, **wherever it
is** — including a file you do not have open, which it reaches the same way
capture reaches its target. If that file happens to be open with unsaved
changes, save it first: resume reads the file to find the entry, so unsaved
edits can move the line out from under it.

A capture template can start a clock on what it captures:

```toml
[[template]]
key = "t"
description = "todo"
clock-in = true
target = { file = "~/org/inbox.org" }
body = """
* TODO %?
"""
```

The clock line is written as part of the entry, so it is correct the moment the
capture lands.

Clocking in on an entry that already has a running clock is refused rather than
stacking a second one. Clocking out re-reads the buffer rather than trusting
anything remembered, so it works on a clock started before the editor was last
closed. `<leader>oxj` and `<leader>oxr` are the two that need this session's memory —
after a restart neither has anywhere to go, and both say so. Clocking OUT does
not forget: the entry stays the "last clocked" one, which is what makes resume
work and matches org, where `org-clock-goto` finds the current *or last* clocked
entry.

## Folding

`za` toggles, `zR` opens everything, `zM` closes everything — the ordinary
fold commands, because org folds through the ordinary fold pipeline.

What folds:

| | |
|---|---|
| headlines | the whole subtree beneath, including nested headlines |
| `#+BEGIN_…` / `#+END_…` | source, example, quote and dynamic blocks |
| `:PROPERTIES:` / `:END:` | property drawers and hand-rolled drawers |
| lists, tables, LaTeX environments | when they span more than one line |

Nested headlines fold independently, so closing a top-level headline hides
everything under it while its children keep their own fold state.

A headline with nothing under it is not foldable — there would be nothing to
hide, and a fold marker on every bare headline is noise.

## Folding source blocks

A `#+BEGIN_SRC` block folds as one; its body is highlighted in its own
language (see Source blocks, above).

## Moving around

| | |
|---|---|
| `]]` `[[` | next / previous headline, at any level |
| `g{` | up to the parent headline |

These are **motions**, so they compose with operators and take counts the way
vim's own do: `d]]` deletes to the next headline, `3]]` moves down three.

## Text objects

Four, in two pairs — `h` is the headline **line**, `r` is the whole
**subtree**. As everywhere in vim, `i` is *inner* and `a` is *around*: around
takes the structural marker with it, inner leaves it.

| | |
|---|---|
| `ih` | the headline's title, without its stars |
| `ah` | the whole headline line, stars included |
| `ir` | the subtree's body — everything under the headline, headline left standing |
| `ar` | the whole subtree: the headline and everything under it |

They compose with any operator, so `dar` / `yar` / `car` all act on a subtree
and `viw`-style visual selection works too (`var` selects one).

On this file, with the cursor anywhere in `* One` or its body:

```org
* One
body of one
** Child
kid body
* Two
```

| | |
|---|---|
| `dih` | leaves `* ` — the stars stay, the title goes |
| `dah` | the `* One` line empties; `body of one`, `** Child` and `kid body` stay |
| `dir` | `* One` stays; the three lines under it empty |
| `dar` | all four lines empty, `* Two` onward untouched |

**"Empties", not "removes"** — a known wart. The linewise objects resolve to the
end of their last line and stop short of its newline, so deleting one leaves a
blank line where it was. `dd`-style behaviour would close the gap; these do not
yet. Follow it with `dd` if it bothers you.

**`ar` includes nested children**, because that is what a subtree is — the same
definition folding uses (`ar` on `* One` takes `** Child` with it). To act on a
child alone, put the cursor in the child: `dar` on `** Child` takes only the
child and its body.

**They resolve from the parse tree**, so a headline written as an example
inside a `#+BEGIN_SRC` block is not one: `dar` there acts on the real enclosing
subtree rather than on the sample.

`:describe-key ar` and `:describe-command org-around-subtree` will tell you the
same thing without leaving the editor.

## Structure

| | |
|---|---|
| `<leader>oh` `<leader>ol` | promote / demote the headline |
| `<leader>oH` `<leader>oL` | promote / demote the whole subtree |
| `<leader>oK` `<leader>oJ` | move the subtree up / down past a sibling |
| `<M-Left>` `<M-Right>` | promote / demote the headline |
| `<M-S-Left>` `<M-S-Right>` | promote / demote the whole subtree |
| `<M-Up>` `<M-Down>` | move the subtree up / down past a sibling |
| `<M-h>` `<M-l>` `<M-k>` `<M-j>` | the same four, without leaving the home row |
| `<leader><CR>` `<M-CR>` | new headline at the same level, after this subtree |
| `<M-S-CR>` | new headline, carrying your first TODO keyword |
| `<leader>oi` | new heading one level deeper, after this one's children |
| `<leader>o*` | toggle the current line between headline and text |
| `<leader>o$` | archive the subtree into `<this file>_archive` |
| `<leader>or` | refile the subtree under a headline you pick |
| `<leader>oc` | capture — opens the template menu, from any buffer |
| `<leader>oa` | choose an agenda, from any buffer |
| `<Tab>` `<S-Tab>` | cycle this headline / the whole buffer |

Each is one edit, so one `u` undoes it whole — demoting a subtree puts every
star back in a single step, and a subtree move restores both subtrees at once.

Three refusals are deliberate:

- **Promoting a level-1 subtree is refused entirely**, not applied to the
  children that could move. Shifting only those would turn a child into a
  sibling of its own parent.
- **Moving a subtree stops at its parent.** `<leader>oK` swaps with the
  previous *sibling*, skipping over any deeper headlines in between; at either
  end of the chain it does nothing rather than splicing the subtree into
  another parent's children.
- **`<leader><CR>` inserts after the whole subtree**, not on the next line.
  Inserting directly under a headline would put the new one in front of that
  headline's children and silently adopt them. `<leader>oi` nests one level
  deeper and lands after the children for the same reason.

Every meta-arrow has an **hjkl peer** — `<M-h>` `<M-l>` `<M-k>` `<M-j>`, and
the `<M-S-…>` forms — bound to the same verb rather than a parallel one. Emacs
muscle memory reaches for the arrows and vim muscle memory stays on the home
row; org users routinely have both, so both are here. `h` / `l` are the
horizontal pair and `k` / `j` the vertical one, matching the motions they
already mean everywhere else in the editor.

The meta-arrows are the same verbs under org's own spelling, and they mean
whatever is under the cursor — see **Lists** below, where `<M-Right>` indents
an item instead of demoting a headline. `<M-S-Up>` and `<M-S-Down>` are
accepted as peers of `<M-Up>` / `<M-Down>`: on a headline both spellings move
the subtree, which is what org does.

`<M-CR>` and friends need a terminal that can send them. Lattice asks for the
keyboard-enhancement protocol at startup where the terminal supports it; if
yours does not, or you turn it off with `:set ui.keyboard_enhancement=off`,
every one of these keeps its `<leader>` spelling.

### Archiving

`<leader>o$` takes the subtree at the cursor out of this file and appends it
to `<this file>_archive`, org's default `org-archive-location`. From inside a
subtree it archives the one you are reading; from a child headline it archives
the child, not its parent.

The archive file is opened in the background and left **modified, not saved** —
`u` undoes the whole move, and `:w` on the archive commits it. If the file did
not exist it is created. The subtree leaves the source only once the write has
landed, so a target that cannot be written leaves your text exactly where it
was.

Org may write only under `org.directory` (default `~/org`) and
`org.roam-directory` (default `~/org-roam`); a target anywhere else is refused
at the boundary, with a message naming the option to change. Point the option
at where your org files live — that setting *is* the permission:

```
:set org.directory=~/notes
```

and in `lattice.toml` (`[org]` / `directory = "~/notes"`) or your `init.rs`, so
it holds in every session — see [plugin options](help:options#plugin-options)
and [configuring user
plugins](help:init#configuring-user-plugins-that-load-after-you).

See [Capabilities and your configuration](help:plugins#capabilities-and-your-configuration).

`<Tab>` is the one key here that falls through: on a headline it cycles
visibility, and anywhere else it means what it usually means. The
`<leader>o` chords are org's alone, so when there is nothing to do they
simply do nothing.

### Refiling

`<leader>or` opens a picker of every headline in the project's `.org` files —
three levels deep by default — plus each file itself. Choose one and the
subtree at the cursor moves there, landing *after* that headline's whole
subtree rather than in front of its children.

The list is shown as `notes.org  Work / Q3`, so two headings with the same
title under different parents are told apart, and the query matches everything
you can see — including a `TODO` keyword, which is a useful thing to type when
you are looking for where unfinished work lives. `:picker org-refile 5` goes
deeper for one invocation.

You stay where you are. Refile files something; it does not navigate.

### Capturing

`<leader>oc` (or `C-c c`) opens the **capture menu**, with one key per
template. The key you press picks the template. If the template asks `%^{…}`
questions, they come first, one at a time, in the same order emacs asks them.
Then a **capture buffer** opens with the template expanded and the cursor where
`%?` was.

| | |
|---|---|
| `C-c C-c` | file it where the template says, then return to where you were |
| `C-c C-k` | throw it away. **Nothing is filed** |
| `:w` | save it as a draft, to finish later |
| `:wq` | save it as a draft and close it |
| `:q!` | throw it away, as `C-c C-k` does |
| `<leader>oC` | `:org-capture-drafts`: pick a draft and carry on with it |

`C-c C-c` and `C-c C-k` work in Insert mode too. `:q` on a capture with text you
have neither saved nor filed refuses, and says
`form has unsaved changes (:w saves, C-c C-c submits, :q! or C-c C-k discards)`.
A capture is one of lattice's [forms](help:form-mode): if filing fails, say
because the target file cannot be written, the capture stays open with your
text.

It is a real org buffer: syntax highlighting, motions, folding and TODO
cycling all work while you write. Only the chords above are capture-specific,
so `C-c C-c` in an ordinary org file still does nothing.

Edit it freely. What gets filed is what is on screen when you press `C-c C-c`,
not the template you started from. A template with no `%?` leaves the cursor
at the end.

**`<leader>oc` and `<leader>oa` work in ANY buffer**, not just org files.
That is the point: the thought you are trying not to lose arrives while you are
reading code, not while you already have an org file open. Everything else
under `<leader>o` acts on an org file and stays inside one.

#### A capture is a file

Each capture buffer is a real file, a **draft**, named after the capture:
`captures/a3f9c1.org`. That one fact gives capture the rest of its behaviour:

- **Any number at once.** Start a second capture while writing the first, and
  both stay open. `C-c C-c` in either one files *that* capture into *its*
  template's target, and sends you back to the buffer *it* was started from.
- **`:w` keeps a half-written capture.** Close the buffer, even quit the
  editor, and the draft is still there. `<leader>oC` lists every draft as
  `template: first line` and reopens the one you pick, ready for
  `C-c C-c`. A row reading `(not saved)` is a capture still open that was never
  written.
- **The draft goes away when the capture ends.** Filing it or throwing it away
  deletes the draft file. Nothing piles up in `captures/` except work you
  chose to keep.

Opening a draft file by hand (`:e captures/a3f9c1.org`) gives you a plain org
buffer, without the capture chords. `<leader>oC` is how to resume one.

Drafts live in the first of these that is set:

| | |
|---|---|
| `org.capture-drafts-directory` | exactly this directory |
| `org.directory` | its `captures/` subdirectory |
| `org.capture-file` | a `captures/` directory beside it |

Both fallbacks use a **subdirectory** on purpose. The agenda scans a directory
one level deep, so a draft sitting next to your real org files would show up in
it as though it were filed.

With none of the three set, capture still works and `C-c C-c` still files. You
just cannot save a draft: capture tells you so when the buffer opens, and `:w`
fails on a path that names the fix (`/set-org.directory-to-save-capture-drafts`).
Lattice would rather ask where your drafts go than choose a directory you would
never think to look in.

```toml
[org]
directory = "~/org"          # drafts go in ~/org/captures
```

#### Nothing is lost when filing fails

The target is checked **when the capture opens**, before you type anything,
the same moment emacs resolves it. If the file cannot be written (outside the
plugin's `fs:write` grant, read-only, not valid UTF-8, or its directory does
not exist), capture says why and opens nothing. That way you never write a
note you cannot file.

If the write still fails at `C-c C-c` (say the disk is full, or the file has
become read-only since), the capture **stays open**. Its draft and its record are
untouched, so you can fix the problem and press `C-c C-c` again. Only a write
that landed closes the capture.

#### Templates

Templates live in `org.capture-templates`, one `[[org.capture-templates]]`
table per template, in your `~/.config/lattice/lattice.toml`. They wait there
until org loads, and a template that does not fit is reported in `*messages*`
with the field that failed:

```toml
[[org.capture-templates]]
key = "t"
description = "todo"
target = { file = "~/org/refile.org" }
body = """
* TODO %?
%U
"""

[[org.capture-templates]]
key = "m"
description = "Meeting"
target = { kind = "file+headline", file = "~/org/refile.org", headline = "Meetings" }
body = """
* MEETING with %? :meeting:
%U
"""

[[org.capture-templates]]
key = "j"
description = "Journal"
target = { kind = "file+datetree", file = "~/org/journal.org" }
body = "* %<%H:%M> %?"
```

`init.rs` declares the same list as Rust values through the plugin's derive.
Both homes share one schema, so a misspelt field in `init.rs` is a compile
error, and `:describe-option org.capture-templates` shows the full shape.

A template has three independent parts: **where** it lands (`target`),
**what** it inserts (`type`), and **where its text comes from** (`body` or
`body-file`). Every combination works.

| Field | | |
|---|---|---|
| `key` | required | the key that picks it in the menu. Several characters are fine |
| `description` | | what the menu row says |
| `target` | | where it lands. See [Targets](#targets). Leave it out for a [group row](#group-rows) |
| `body` | | the template text, placeholders and all |
| `body-file` | | read the template text from this file instead, emacs's `(file "…")`. `~` is expanded |
| `type` | | `entry` (the default) or `table-line` |
| `table-line-pos` | | `table-line` only: org's `:table-line-pos`, e.g. `"II-1"` |
| `prepend` | | `table-line` only: put the row first rather than last |
| `clock-in` | | start a clock on the captured entry, org's `:clock-in` |
| `seed` | | the key of the template that creates today's node when it is missing. See [`seed`](#seed) |
| `choose` | | on a group row: the folder its members pick their file from. See [Choosing the file](#choosing-the-file) |

`body` and `body-file` cannot both be set. A body file that cannot be read
stops the capture at open, naming the template and the path.

##### Group rows

A template with a `key` and a `description` and no `target` is a **group**,
org's prefix convention. The templates whose keys start with the group's key
leave the top menu and appear in the group's sub-menu, pressed by the rest of
their key:

```toml
[[org.capture-templates]]
key = "w"
description = "Work"

[[org.capture-templates]]
key = "wt"
description = "Task"
target = { kind = "file+headline", file = "~/org/work.org", headline = "Tasks" }
body = "* TODO %?"

[[org.capture-templates]]
key = "wm"
description = "Meeting"
target = { kind = "file+headline", file = "~/org/work.org", headline = "Meetings" }
body = "* %^{Meeting}"
```

`<leader>oc` shows `w  Work…`; `w` opens `Capture · Work` with `t` and `m`.
`:org-capture-menu w` opens the sub-menu directly. A group can sit inside
another (`w`, then `wd` with `wda` under it). A template whose prefix names no
group stays on the top menu under its whole key. A group with no templates
under it is not shown, and the menu's footer names it.

Group rows are for `org.capture-templates`. A roam template has no group rows;
one without a `target` is skipped and named.

Another plugin can add templates, a whole group included, to your menu. They
appear after yours, a key you already use keeps meaning yours (the plugin's is
named in the footer), and with no templates of your own the default `t Task`
row stays beside them. `:describe-option org.capture-templates` lists what each
plugin added.

##### Choosing the file

A group can name a folder with `choose`. Its members leave `file` out of
their target, and capture into a file chosen from the `.org` files directly
in that folder:

```toml
[[org.capture-templates]]
key = "e"
description = "Engagement"
choose = "~/org/clients"

[[org.capture-templates]]
key = "et"
description = "Task"
target = { kind = "file+headline", headline = "Tasks" }
body = "* TODO %?"
```

The sub-menu guesses the file each time it opens, and its title says which
file and why:

1. The buffer's own file, if it is in the folder: `Capture · Engagement · acme (this buffer)`.
2. The running clock's file, if the clock is in the folder: `· acme (clocked in)`.
   Clock in to a client's meeting, and a capture from anywhere lands there.
3. Otherwise `· no file chosen`, and a member asks for the file before it
   captures.

`c` changes the file (`C` or `,` if a member already uses `c`). Subfolders
are not choices, so `~/org/clients/archive/` can hold finished files. A
group inside a choosing group shares its choice unless it has a `choose` of
its own. Org reads the folder under its own file grant, so the folder has to
be inside `org.directory` or another path org may read.

`:org-choose-file <folder> <command> <args…>` is the picker on its own: it
runs `<command>` with `<args…>` and the picked file's path.

##### Targets

`target.kind` names the shape in org's own words. If you leave it out, a
`headline` means `file+headline` and no `headline` means `file`, which is how
templates were written before `kind` existed. Every other shape has to name
itself.

| `kind` | Fields | Lands |
|---|---|---|
| `file` | `file` | at the end of the file |
| `file+headline` | `file`, `headline` | after that headline's whole subtree |
| `file+olp` | `file`, `olp` | after the subtree at that outline path, e.g. `["Work", "Inbox"]` |
| `file+datetree` | `file`, `olp`?, `tree-type`?, `sub-olp`? | under today's date node, creating it if needed |

A path may start with `~`. The target is filed **after the subtree**, not
directly under the headline. Filing at the top would put each new note in
front of everything already there, so the subtree would read newest-first
while the file around it reads oldest-first.

A headline is matched ignoring case, extra spacing, a leading TODO keyword
and trailing `:tags:`. Adding `:drill:` to a headline months later does not
quietly send every future capture to the bottom of the file. The match comes
from the org parse, so a `* Inbox` line inside a `#+BEGIN_SRC` block is not a
target.

A headline or outline path that is not there makes the capture append to the
end of the file and say so. It neither creates the headline nor refuses: the
note is kept, and the message tells you your target has moved.

An **`entry` is re-levelled** to become a child of the headline it lands
under. The shallowest heading in the body moves to one level below the target,
and deeper headings move with it. A template written as `* TODO %?` therefore
lands as `** TODO …` under a first-level headline, rather than closing the
subtree and landing as its sibling. A body with no headings is left alone.

##### `file+datetree`

The target is today's node in a date tree, built exactly as `org-datetree`
builds one, so emacs and lattice can share a file:

```org
* 2026
** 2026-09 September
*** 2026-09-17 Thursday
```

A missing year, month or day is created **in date order** among its siblings,
so a tree that already holds later dates (written on another machine, say)
stays in order. Only the missing levels are created: the first capture of a month adds
the month and the day under the year that is already there.

`tree-type` changes the grouping: `day` (the default), `month` (the
`** 2026-09 September` node) or `week` (`** 2026-W38`). `olp` works as org's
`file+olp+datetree`: it names the outline path the tree is built **under**,
for a file that keeps its tree beneath a heading.

##### `sub-olp`

`sub-olp` goes where org cannot. It is an outline path **below** today's
node, not above it. Take a daily tracker, where each day holds several
sections and each section has its own table:

```org
*** 2026-09-17 Thursday
**** Daily Overview
| … |
**** Episode Tracker
| Time | Trigger | … |
|------+---------+---|
```

Org's `table-line` only ever finds the day's *first* table, and its
`file+olp+datetree` puts the path above the date. In emacs this needs a
hand-written `file+function`. Here it is one field:

```toml
[[org.capture-templates]]
key = "u"
description = "Episode (tracker row)"
target = { kind = "file+datetree", file = "~/org/tracker.org", sub-olp = ["Episode Tracker"] }
type = "table-line"
seed = "H"
body = "| %<%H:%M> | %^{Trigger} | %^{After 0-10} |"
```

`olp` keeps org's meaning and `sub-olp` is the new one, so a config ported
from emacs cannot quietly mean something else. `sub-olp` is refused on any
kind other than `file+datetree`.

A `sub-olp` that is not under today's node files the capture under the day
itself, with a message. The note you just typed is the thing at risk, and
under the day is a place you will see it.

##### `seed`

A `sub-olp` section lives *inside* the day, so on the first capture of a day it
does not exist yet. `seed` names another template in the same list whose body
**is** the day. In the example above that is `H`, the day's whole tracker
sheet. When today's node is missing, the seed's body becomes the day and the
row lands in the section that body brings, in one write.

- Only a **missing day** is seeded. A day that exists without the section is
  not given a second sheet: the capture goes under the day, with a message.
- The seed's own `%^{…}` questions are **left blank**. A day sheet's questions
  (how did today go?) have no answer at the first capture of the day, and the
  middle of another capture is the wrong time to ask them.
- A `seed` must name another template whose target is a date tree in the same
  file, and the declaring template must have a date-tree `sub-olp`. Otherwise
  the declaring template is skipped and named.

Org has nothing like it.

##### `table-line`

`type = "table-line"` inserts a **table row** rather than an entry, as
`org-capture-place-table-line` does:

- **Where it looks.** Under a headline, date node or `sub-olp`, it searches
  that heading's own body. For a bare `file`, it searches the whole file. The
  first table it finds is used.
- **No table yet?** It creates one (`|   |` over `|---|`) and puts the row
  there, rather than dropping the note.
- **Where the row goes.** `table-line-pos = "II-1"` places it relative to the
  second hline, one line up, using org's syntax unchanged. `prepend = true`
  puts it first among the data rows. By default it goes last. A
  `table-line-pos` naming an hline that is not there puts the row last.
- **The row.** The body is trimmed and gets `| ` in front if it does not
  already start like a row. A body of several lines inserts several rows.

The table is **not realigned**. A ragged row is valid org, and realigning
would mean capture rewriting lines you did not capture.

##### Placeholders

| | |
|---|---|
| `%?` | where the cursor starts. A template without it puts your text on its own line at the end |
| `%U` | today, inactive: `[2026-08-26 Wed]` |
| `%T` | today, active: `<2026-08-26 Wed>`. The agenda sees this one |
| `%t` | today, active, date only. Same as `%T` for now: `%T` will grow a time of day, `%t` never will |
| `%<fmt>` | the current time through a `format-time-string` format: `%<%H:%M>`, `%<%Y%m%d%H%M%S>` |
| `%^{Question}` | a value you are asked for, in a prompt of its own. Several are asked one after another, in template order |
| `%a` | a link back to where you started the capture: `[[file:/path/notes.org::42][notes.org]]` |
| `%%` | a literal `%` |

Anything else is left alone, so a `%d` you meant as text stays `%d`.

`%a` is what makes capturing while reading code useful: the note remembers the
file and line you were looking at, in the link shape org itself writes, so
following it works in emacs too. A capture started from a buffer with no file,
such as a scratch buffer, expands `%a` to nothing. A link with an empty target
would look followable and not be.

##### When a template is wrong

A template that cannot be used is skipped, and the rest of the set still works.
That covers an empty `key` or `target.file`, a key another template already
took, `body` and `body-file` both set, an unknown `kind`, or a field the `kind`
does not take. The menu names each skipped template in its footer. A value
that does not fit the option's shape at all is reported when it is set, and
capture then refuses and names the option rather than filing through a
fallback you thought you had stopped using.

##### Without templates

The older single-template pair still works, and it is what runs when
`capture-templates` is unset:

```toml
[org]
capture-file = "~/org/inbox.org"
capture-template = "* TODO %?\n  %U"
```

With no templates configured, `<leader>oc` still opens the menu. It shows one
row, `t Task`, filing into `org.capture-file`. That is emacs's own behaviour:
`org-capture` substitutes a built-in `("t" "Task" …)` template when
`org-capture-templates` is nil, and its target is `org-default-notes-file`,
which is `org.capture-file` here. Capturing through that row says so ("org: no
capture templates; using org.capture-file → …"). If you meant to be using
templates and are not, you find out when it matters.

With neither `capture-templates` nor `capture-file` set, capture refuses and
names both. Emacs would fall back to `~/.notes`; lattice would rather ask than
put your notes somewhere you never chose.

##### What capture needs

- **Its targets under `org.directory` or `org.roam-directory`**, and its
  drafts directory too. This is the same file access archive and refile use;
  it also covers the reads a target needs to find its place.
- **`state:write`**, which is where each capture records its target and the
  buffer it came from. That record is what lets a draft be filed after a
  restart. Org's manifest asks for it; there is nothing to set.

`C-c C-c` saves the file it filed into, as emacs's finalize does. The agenda
reads files from disk, so an unsaved capture would not show up in `gr`.

## Tasks

These live in `org-todo-mode`, a minor mode that switches itself on in every
org buffer. `:org-todo-mode` toggles it, and `:set org.enabled=false` keeps it
off — the outliner above is unaffected either way.

| | |
|---|---|
| `<leader>ot` `<leader>oT` | cycle the TODO keyword forward / back |
| `<leader>oS` `C-c C-t` | choose a state from a menu |
| `<leader>os` `<leader>od` | schedule, or set a deadline (`C-c C-s` / `C-c C-d`) |
| `<leader>o,` | cycle the priority |
| `<leader>o:` | set tags, prompting with the current ones |

Cycling is the faster move when the next state is the one you want; the menu
is faster when it is not. `<leader>oS` lists every configured state under the
key its own declaration gives it, plus a row that clears the state — a menu
that could set every keyword but never remove one would be a one-way door. A
state you declared without a key still appears, with one derived from its
letters, so the menu can always reach a state your file can contain.

The empty state is part of both cycles too, so a keyword or priority can be
cleared by cycling past the end rather than deleting it by hand.

Each key acts on the headline you are *under*, so you can mark a task from
anywhere in its body without navigating to it first. Setting or cycling a
keyword leaves the priority and tags exactly where they were.

Above the first headline the entry is the **file**. There `<leader>o:` (or
`C-c C-q`) edits the file's `#+filetags:` line — in place, or added after the
title when there is none, and removed when you clear the tags — and
`C-c C-x p` (`:org-set-property`) writes to the drawer that opens the file,
creating it at the very top if there is none. That drawer is where an
org-roam note keeps its `:ID:`, aliases and properties.

### Tag completion

In the tags prompt, `<Tab>` completes the tag at the cursor — the one after
the last `:` — from the tags you have declared and the ones the file already
uses. One match is put in outright; several are listed, and `<Tab>` moves
through them, as on the `:` line.

Declare the tags in `org.tag-alist`, one line per element in `#+TAGS:`
syntax, as emacs' `org-tag-alist` would be written in a file:

```toml
[org]
tag-alist = [
  "{ @errand(e) @office(o) @home(H) }",
  "health(h) psychology(p) work(w)",
]
```

A file's own `#+TAGS:` lines replace the option for that file, and an empty
`#+TAGS:` turns it off. Groups and fast keys are accepted, so an emacs
declaration pastes unchanged, but the prompt does not act on them: it
completes tags as you type rather than selecting them a key at a time.

### Allowed values

A property can be given a fixed vocabulary, as in emacs: `NAME_ALL` lists the
values `NAME` may take. `:org-set-property` then offers a picker over them
instead of asking you to type one, so `moderat` and `Moderate` never get into
your notes. The values come from the first place that declares them:

1. a `:NAME_ALL:` property on the headline, or on any headline above it;
2. a `:NAME_ALL:` in the drawer that opens the file;
3. a `#+PROPERTY: NAME_ALL …` line in the file;
4. `org.global-properties`, for every file.

```toml
[org]
global-properties = [
  "EVIDENCE_ALL consensus strong moderate weak hypothesis",
  "STATUS_ALL seed draft evergreen \"in review\"",
]
```

Each element is what would follow `#+PROPERTY:`, so a line copied out of an
org file means the same thing here. Values are separated by spaces; quote one
that contains a space.

The set is the rule: a value outside it is refused, however it arrives. Put
`:ETC` among the values to allow others as well. The picker then offers a
`Use: …` row with whatever you typed.

A graded vocabulary is only useful while every grade means the same thing, so
a value can carry a note, shown beside it in the picker:

```toml
[[org.property-value-notes]]
property = "EVIDENCE"
value = "consensus"
note = "accepted by essentially all experts; replicated many times"
```

Emacs has no equivalent. A note changes nothing about what is allowed or
written, so files stay the same for emacs to read.

| | |
|---|---|
| `<S-Right>` `<S-Left>` | on a property line, step it to the next / previous allowed value |
| `:org-property-next-allowed-value [NAME]` | the same for `NAME` on the entry at point, or the property on the cursor's line |
| `:org-property-previous-allowed-value [NAME]` | |

Stepping wraps at either end. An unset property starts at the first value
going forward, or the last going back. Off a property line `<S-Right>` and
`<S-Left>` are not org's, and do what they do anywhere else.

### Declaring your states

`org.todo-keywords` takes emacs' `org-todo-keywords` syntax, a list with one
sequence per element:

```toml
[org]
todo-keywords = [
  "sequence: TODO(t) NEXT(n) | DONE(d)",
  "sequence: WAITING(w@/!) HOLD(h@/!) | CANCELLED(c@/!) PHONE MEETING",
  "type: PROJECT TO-READ READING(!/!) TO-WATCH WATCHING(!/!)",
]
```

A single string is refused with "expected list, got string" in `*messages*`,
and the default keywords stay in force.

| | |
|---|---|
| `sequence:` | a workflow, cycled in order |
| `type:` | a set of alternatives rather than a progression |
| `\|` | separates not-done from done; a line without one has no done states |
| `(t)` | the key this state gets in the `<leader>oS` menu |
| `(@)` `(!)` `(@/!)` | logging specs — **accepted and not yet acted on** |

A bare list with no `sequence:` or `type:` prefix is a sequence, so the old
flat `TODO | DONE` spelling still means what it always did.

Logging specs are parsed rather than rejected so that an emacs configuration
can be pasted whole with nothing silently misread — before, `WAITING(w@/!)`
became a state whose *name* was `WAITING(w@/!)`, and it matched nothing.
Writing the `:LOGBOOK:` notes they ask for is separate work.

A line that cannot be understood is skipped and the rest still loads. A
duplicate state keeps the first; a duplicate key costs the shortcut and never
the state.

### Colours

Every state is a theme element — `org.todo.TODO`, `org.todo.WAITING` — so a
colourscheme can style them and you can override any of them. Org's
conventional vocabulary comes coloured out of the box: `TODO` red, `NEXT`
blue, `WAITING` and `HOLD` amber, `DONE` green, `CANCELLED` receded. A state
org does not recognise inherits `org.todo.active` or `org.todo.done`, so it is
never unstyled.

`CANCELLED` is deliberately not `DONE`'s green. Emacs' own default paints both
green; achieved and abandoned are the distinction you actually want when
scanning an agenda.

To override, `org.todo-keyword-styles`, one state per line:

```
TODO: fg=red bold
WAITING: fg=orange italic
CANCELLED: fg=overlay dim
```

`fg=` and `bg=` take a palette key — which follows a colourscheme swap — or a
literal `#rrggbb`. Modifiers are `bold`, `italic`, `underline` and `dim`, and
`no-bold` and friends **clear** one the state inherits from its default. These
are applied above the theme, so they win.

### What is live and what needs a reload

| | |
|---|---|
| cycling, and the `<leader>oS` menu | follow `:set` immediately |
| the per-state **colours** | resolve at load |

Colours are fixed at load because the theme elements and the highlight query
are both registered once, when the plugin loads. Emacs works the same way —
`org-todo-keywords` is read at mode init and needs `org-mode-restart`. A
`:colorscheme` also clears `org.todo-keyword-styles` until the next reload.

`org.highest-priority` is the last priority letter, default `C` (so A, B, C),
and is read on each keypress.

## Repeating tasks and habits

A task with a **repeater** on its `SCHEDULED:` stamp does not stay done. Mark it
done and the stamp moves forward, the keyword goes back to a live state, and the
completion is written into the log:

```org
* NEXT Water the plants
  SCHEDULED: <2026-09-05 Sat .+2d/4d>
  :PROPERTIES:
  :STYLE: habit
  :END:
  :LOGBOOK:
  - State "DONE" from "NEXT" [2026-09-03 Thu 09:14]
  :END:
```

That the headline never stays `DONE` reads as a bug until you know it. **The
log line is the only record that the thing was done**, which is why marking one
done writes both halves as a single edit — `u` takes the whole completion back
in one step, and neither half can land without the other.

| repeater | means | counts from |
|---|---|---|
| `+1d` | every day | the old timestamp — may land in the past |
| `++1d` | every day, catching up to the future | the old timestamp |
| `.+1d` | a day after you *did* it | today |
| `.+1d/3d` | ready after a day, overdue after three | today |

Only `.+` counts from when you did it. That distinction is the difference
between "water the plants every 3 days" and "water them on the 1st, 4th and 7th
regardless", and it is why both spellings exist.

It works from the agenda as well as from the file — `<leader>ot` on an agenda
row rewrites the source, not the row.

### The consistency graph

A repeating task carrying `:STYLE: habit` gets a bar under its agenda row: one
cell per day, three weeks back and one forward.

**The repeater has to be on `SCHEDULED:`.** A habit whose repeater is on
`DEADLINE:` gets no graph — and that is org's rule, not a gap here: org checks
`:STYLE:` only in `org-agenda-get-scheduled`, `org-agenda-get-deadlines` has no
habit path at all, and `org-habit-parse-todo` errors outright on a habit with no
scheduled date. Emacs draws nothing for those either; they render as ordinary
deadline rows.

This is the single most likely reason a habit of yours shows no graph, so it is
worth checking first:

```org
* NEXT Pay the bill
DEADLINE: <2025-06-27 Fri +1m>     ← no graph, in lattice or in emacs
:PROPERTIES:
:STYLE:    habit
:END:

* NEXT Pay the bill
SCHEDULED: <2025-06-27 Fri +1m>    ← graph
:PROPERTIES:
:STYLE:    habit
:END:
```

The other thing to check is the property drawer's **position**. It must follow
the headline and its planning line immediately; a second `:PROPERTIES:` drawer
further down the entry is body text as far as org is concerned, so a `:STYLE:`
inside it is not read — by org or by lattice.

```
  ···○○!●●✓··○!●✓··○!✓··○✓··○  5× · 80% · Mon↓
```

| colour | when |
|---|---|
| blue | before it is due again |
| green | due, and not yet late |
| yellow | **the deadline day itself** |
| red | past the deadline day |

Yellow is a single day, not a mood and not a band — it is the day `MAX` falls
on, in every column of the window. Red only ever comes after it, and completing
*on* the deadline day is completing in time, so that cell is green.

Two things that look like bugs and are not. **The last few columns of even a
perfectly kept habit run green → yellow → red**: a future day assumes you have
not done it yet, so that run is the graph prompting you rather than a record of
failure. And **past days you simply kept are drawn pale**, while days you missed
and days you completed are solid — otherwise three weeks of ordinary days shout
as loudly as a miss.

A repeater with no `/MAX` never shows green: `MAX` defaults to `MIN`, so the
habit goes blue → yellow → red.

### The numbers beside it

| | |
|---|---|
| `5×` | five kept repetitions in a row — **not** five days |
| `80%` | completions over the repetitions the window had room for |
| `Mon↓` | the weekday you complete on least often |

The streak counts repetitions because "five days" is only true for a daily
habit; five in a row on a `.+3d` habit is fifteen days. A repetition counts as
kept if the next one lands within `MAX`. **A habit you are currently overdue on
shows `0×`** — a streak you have already broken is not a streak.

The weekday only appears for daily habits with at least three completions on
every weekday. A habit on any other cadence lands on a rotating subset of
weekdays however well you keep it, so naming one would be a confident wrong
answer.

### Options

| | |
|---|---|
| `org.log-into-drawer` | write log lines into `:LOGBOOK:` rather than loose under the headline. Default **on** |
| `org.habit-stats` | show `5× · 80% · Mon↓` beside the graph. Default **on** |

`org.log-into-drawer` defaults on where emacs' `org-log-into-drawer` defaults
off, because essentially every real org configuration turns it on — loose log
lines are what people migrate away from once a file has a few months of history.
Org reads both, so the cost is placement, not compatibility.

Everything here is byte-compatible with `org-habit`: the same repeaters, the
same `:LOGBOOK:` entries, the same `:LAST_REPEAT:`. Nothing new is written to
your files, which is also why the graph shows real history the first time you
open it — emacs has been writing those log lines for years.

## Checkboxes

| | |
|---|---|
| `<C-c><C-c>` | toggle the checkbox on this line |
| `<C-c><C-x><C-b>` | set every box in the region — or under this headline — to one state |
| `<M-S-CR>` | new checkbox item below this one — `<M-CR>` gives you a plain one |
| `<leader>o_` | drop the box, turning the item back into prose |

```org
* Shopping [1/3]
  - [X] bread
  - [ ] milk
  - [ ] eggs
```

Ticking a box updates the nearest statistics cookie above it in the **same
edit**, so one `u` puts both back — a list showing `[2/3]` above one ticked
box is a worse state to be left in than either end.

A cookie keeps its form: `[n/m]` stays a ratio, `[p%]` stays a percentage.
Percentages truncate, as org's do, so a cookie reads `100%` only when
everything is genuinely done.

Cookies count **direct children only**. In a nested list each level rolls up
to its own parent, because a grandchild's state is already reflected in its
parent's box.

### A parent's box is computed, not set

An item with checkboxes under it is a **parent**, and its box is a function of
its children rather than a value of its own:

| children | parent |
|---|---|
| some ticked, some not | `[-]` |
| any child showing `[-]` | `[-]` |
| all ticked | `[X]` |
| none ticked | `[ ]` |
| no boxes at all | left exactly as you wrote it |

```org
* Chores
  - [-] kitchen        ← computed from the two below
    - [X] dishes
    - [ ] bins
```

Tick `bins` and `kitchen` becomes `[X]` on its own. This is org's
`org-list-struct-fix-box`, and it cascades: a grandparent is computed from a
parent that was just computed, deepest first.

**So toggling a parent does not set it.** Whatever you ask for, it is
recomputed from children that did not move — which usually looks like nothing
happening, and is not: a box that disagreed with its children gets *corrected*.
Toggling a hand-written `[X]` over mixed children leaves `[-]`, neither the
value it had nor the one you asked for.

That is not a limitation bolted on — it is what "computed" means, and org
behaves the same way. To finish a whole list at once, use `<C-c><C-x><C-b>`.

An item whose children carry **no** boxes is not a parent, and toggles
normally.

### Setting many at once

`<C-c><C-x><C-b>` — org's `org-toggle-checkbox` — drives every box it reaches
to **one** state: unticked if the first box it finds is ticked, else ticked.
On a headline it reaches the whole subtree; over a region, that region; on a
lone item, just that item.

`<C-c><C-c>` is the other verb: it toggles the one box under the cursor. Both
are org's, and they are the only two — an earlier `<C-Space>` binding was
retired because it is not org's (in emacs `C-SPC` sets the mark) and evil-org
leaves org's checkbox keys alone.

Setting a region is one edit, so one `u` puts the whole thing back.

Items with no checkbox are left alone — neither key adds one.

Un-itemising a checkbox with `<leader>o_` drops its box, and every cookie
counting it is rewritten in the same edit — the box and the number above it
never disagree, not even for a keystroke. A new item from `<M-S-CR>` always
starts unticked, whatever the item you pressed it on: copying `[X]` would tick
a task nobody has done.

**Which of the two gives you a box is decided by the chord, not by the item you
are standing on.** `<M-CR>` never adds one — press it on `- [ ] milk` and you
get a plain `- ` — and `<M-S-CR>` always does. That is emacs' own split
(`org-meta-return` passes no checkbox to `org-insert-item`; `org-insert-todo-heading`
passes one), so a list of boxes is built by holding shift, and a stray `<M-CR>`
inside one does not silently start a task you never declared.

## Lists

| | |
|---|---|
| `<M-CR>` | new plain item below this one |
| `<M-S-CR>` | new item **with a checkbox** |
| `<M-Right>` `<M-Left>` | indent / outdent the item |
| `<M-S-Right>` `<M-S-Left>` | indent / outdent the item **and its children** |
| `<M-Up>` `<M-Down>` | move the item past its sibling, children and all |
| `<M-l>` `<M-h>` `<M-k>` `<M-j>` | the same four, without leaving the home row |
| `<C-t>` `<C-d>` | indent / outdent **while typing** (Insert mode) |
| `<leader>o-` `<C-c>-` | cycle every bullet in the list to the next shape |
| `<leader>o_` | turn this line into a list item, or back into prose |
| `<leader>o*` | turn this item into a headline |

```org
- milk
- bread
  - sourdough
1. first
2. second
```

Four bullet shapes cycle in order: `-` → `+` → `1.` → `1)` → `-`. Cycling
acts on the **whole list**, not the item under the cursor — a list with mixed
bullets is not something org produces, and cycling one item would create one.
A nested sublist keeps its own shape; it is its own list.

Ordered lists renumber themselves. Inserting, moving or indenting an item
rewrites the numbers **in the same edit**, so one `u` undoes the insert and
the renumbering together, and the numbers always describe positions rather
than following the items around: swapping `1. a` with `2. b` gives `1. b` and
`2. a`, never `2. b` and `1. a`.

Indenting nests the item under the item above it, so the new indent is that
item's *content* column — two under `- a`, three under `2. b`. That is what
makes a sublist line up with the text it belongs to.

Every one of these takes a **region**. Select lines in Visual mode and the
verb applies to every item the selection touches, in one edit, returning you
to Normal the way an operator does. A mixed-level region shifts by one level
and keeps its shape — a child stays a child — rather than flattening
everything to a common level.

Four refusals are deliberate:

- **Outdenting an item at column zero is refused**, not silently turned into a
  headline. `<leader>o*` is how an item becomes a headline, and it is a
  different gesture on purpose.
- **Indenting the first item of a list is refused.** There is nothing above it
  to nest under, and inventing a parent would produce a sublist with no owner.
- **Moving stops at the sibling chain.** At either end the item stays put
  rather than being spliced into a neighbouring list — `- b` sitting below
  `- a`'s child is `- a`'s peer, not the child's.
- **A region refuses whole.** If any item in the selection cannot move, none
  of them do. Applying to the two thirds that could move is not a state one
  `u` gets you out of.

Each refusal says so in the echo line, because a key that is bound and does
nothing is indistinguishable from one that is not bound at all.

`<C-t>` and `<C-d>` are the only org keys that get out of the way. Over
ordinary prose they fall through to vim's own indent, which is what you meant
by pressing them. On a headline they promote and demote instead: a headline's
level is its stars, and indenting one would push it off column zero and stop
it being a headline at all.

## Tables

These live in `org-table-mode`, a minor mode on org buffers.

| | |
|---|---|
| `<Tab>` `<S-Tab>` | align the table and step a cell forward / back |
| `<leader>o\|` | align without moving |

```org
| Name  | Qty |
|-------+-----|
| bread |   1 |
```

Alignment is a **whole-table** operation — a column is as wide as its widest
cell, so touching one cell can change every row — and it lands as one edit, so
`u` restores the table in a single step.

Stepping past the last cell of a row moves to the next row, so `<Tab>` walks
the table rather than stalling at its right edge. A ragged row is padded
rather than refused: mid-edit is exactly when a table *is* ragged, and that is
when the key is most wanted.

`<Tab>` here is the second hop of a chain. In a table it aligns; on a headline
it falls through to the outline cycle; anywhere else it means whatever `<Tab>`
usually means.

| | |
|---|---|
| `<leader>tK` `<leader>tJ` | move this row up / down |
| `<leader>tH` `<leader>tL` | move this column left / right |
| `<leader>tr` `<leader>tc` | insert a row below / column after |
| `<leader>tdr` `<leader>tdc` | delete this row / column |

The directional letters are the outliner's, so one mnemonic covers subtrees
and table rows alike. The caret follows what it moved.

A separator refuses to be dragged through the body — a rule marks a section,
and moving it would silently re-section the table. The last row and the last
column refuse deletion, because a table with neither is not a table.

Column widths are counted in characters, so accented Latin lines up. CJK and
emoji, which occupy two cells, do not yet.

## Links

| | |
|---|---|
| `<CR>` | follow the link under the cursor |
| `<leader>oo` | the same, explicitly |

`<CR>` is the one you will use. `<leader>oo` stays because it still works
when the caret is *beside* a link rather than inside it, and because taking
a working chord away to make room for a new one is not an improvement.

Off a link, `<CR>` does nothing — org hands the key back rather than
consuming it, so if `<CR>` ever grows another meaning in an ordinary buffer
it will simply work here too.

Four destinations, decided by what the link says:

| | |
|---|---|
| `[[file:notes.org]]`, `[[notes/a.org]]` | opens as a buffer |
| `[[https://example.com]]` | goes to the system handler |
| `[[*Some Heading]]` | jumps to that headline in this file |
| `[[id:6F398E54-…]]` | jumps to that note — file and line |

An `id:` link points at a note by its `:ID:` rather than by where it lives,
which is what makes the link survive renames — and what means resolving it
needs an index of every note you have. That index is org-roam's, so following
one needs `org.roam-directory` set; with it unset the link says so rather than
guessing at a filename. See [`org.roam`](help:org.roam).

Unlike an image, a link does **not** have to be alone on its line — opening
one mid-sentence is the whole point of the key.

### How links look

A link renders as the text you gave it. `[[id:6F39][Project Kickoff]]` reads
as **Project Kickoff**; the target and the brackets take up no room.

A link with no description keeps its target on screen —
`[[https://example.com]]` reads as `https://example.com` — because hiding
the only text a link has would leave nothing to see or click.

**And it is coloured**, so you can tell a link is under the cursor without
following it. That matters more here than it looks: once the brackets are
hidden, a link with no styling is indistinguishable from prose. The colour
comes from your colourscheme (a described link takes the reference style, a
bare one the URL style), so it changes with `:colorscheme` like everything
else.

**Insert mode shows the raw text again — on the line you are editing.** The
rest of the buffer stays rendered. That is vim's `concealcursor` behaviour and
the reason for it is the same: you reveal in order to edit the thing under the
cursor, and the other links on screen have no reason to turn back into
`[[id:…][…]]`. Leaving Insert puts the line back.

Internal references match the headline **title** exactly, so a `TODO` keyword
or priority on the target does not get in the way, and case matters. A
reference that resolves to nothing says so and leaves the cursor where it is;
jumping to the wrong heading would be worse than not jumping.

## Timestamps

| | |
|---|---|
| `<C-a>` `<C-x>` | step the component under the cursor forward / back |

```org
SCHEDULED: <2026-08-25 Tue>
[2026-08-25 Tue 10:30]
```

The cursor picks the component: the year, month, day, hour or minute it sits
on. Anywhere else in the stamp — including on a bracket or the day name — it
means the **day**, which is what you usually want.

The day name is recomputed on every edit, so it can never disagree with the
date. `31 Jan` stepped by a month lands on the end of February rather than an
impossible `31 Feb`, and a time crossing midnight moves the date rather than
wrapping in place and quietly meaning the wrong day.

These are the one pair of org keys that **fall through**. `<C-a>` / `<C-x>`
are vim's increment and decrement, so off a timestamp they are left to mean
that — org shadows them only where a timestamp actually is. (Lattice has no
increment command yet, so today they simply do nothing off a stamp.)

## Images

`[[file:diagram.png]]` on a line of its own draws the image inline, in the
GPUI build. `<leader>oI` toggles them; `:set org.inline-images=true` is the
persistent form.

| | |
|---|---|
| `<leader>oI` | show / hide inline images |
| `org.inline-images` | bool, default **off** |

Off by default for two reasons. An org file can reference anything, and a
buffer that silently reads and decodes every referenced file the moment it
opens is a surprise. And the terminal build cannot draw images at all — it
shows the link's description (or the file name) in a box of the same height,
so the two builds scroll identically and only one shows pictures.

Only a link **alone on its line** becomes an image. A block occupies whole
rows, so it can only hang below a line; a link inside a sentence would put its
picture on the following row, detached from the text that introduced it.
Emacs draws the same line for the same reason.

`png`, `jpg`, `gif`, `webp`, `svg` and `bmp` are treated as images. Anything
else stays a link — `[[file:notes.org]]` is not a broken picture, and probing
every linked file to find out would read files you never asked about.
Remote links (`[[https://…/a.png]]`) stay links too: fetching them would mean
network traffic you did not ask for.

## Agenda

Archives are **not** scanned. `.org_archive` files highlight and fold like any
other org file, but the agenda skips them — archiving an entry is how you take
it out of the agenda, so scanning archives would put everything you ever
finished back into the view you archived it to escape. Emacs behaves the same
way; its `org-agenda-archives-mode` (`v a`) toggle for temporarily including
them is not implemented here yet.

`:org-agenda` collects your headlines across every org file into one view,
grouped into **sections**.

**One line per entry.** A row is the headline — its keyword, priority, title
and tags — and nothing else. A `SCHEDULED:` or `DEADLINE:` line dates the row
and decides which block it lands in, but is not shown under it: the row is
already grouped by that date, and repeating it would cost every dated entry a
second line in a view whose job is to be scannable. Press `<CR>` for the rest.

| | |
|---|---|
| `:org-agenda` | build it over your configured agenda files |
| `:org-agenda ~/notes` | build it over somewhere else instead |
| `<leader>oa` / `C-c a` | choose an agenda, from any buffer |
| `<CR>` | jump to the entry's file and line |
| `<Tab>` `<S-Tab>` | collapse or expand the block at the cursor / every block |
| `gr` | re-scan |
| `<leader>ot` `<leader>oT` `<leader>o,` | change the TODO state or priority, **from the agenda** |
| `m` `M` `~` `*` | mark the row for a bulk action / unmark everything / invert / mark all |
| `x` | act on the marked rows |

The agenda opens **expanded**, every entry visible, as emacs' does — the rows
are the content, and a plan you have to unfold to read is a plan you do not
read. `<Tab>` collapses a block from there. Emacs binds `<Tab>` in the agenda to
"go to this entry" instead; that is on `g TAB` here, which is where
evil-org-agenda also puts it.

### It follows your files

An open agenda **re-scans itself** when one of its files changes outside
lattice: a `git pull`, a sync tool bringing in another machine's edits, emacs
running alongside. It is the same re-scan as `gr`: it keeps the span and
filters, it does not move focus, and it leaves unsaved buffers alone. Your own
`:w` does not trigger it, so the view does not reshuffle while you work from it.

It follows the files in `org.agenda-files`. An agenda opened over a different
folder (`:org-agenda ~/elsewhere`) or over the project root still needs `gr`.
Turn it off with `:set org.agenda-auto-refresh=false`.

Files open in a buffer reload by themselves through `autoread`, and capture,
refile and the clock read the file when you use them. So everything else org
does already sees what a sync brought in.

### Marking rows, and acting on all of them

`m` marks the row under the cursor and steps down one, so marking a run is
`mmm`. `m` again on a marked row takes it back, `M` unmarks everything, `~`
inverts every mark and `*` marks the lot. A marked row carries a `>` in the
gutter.

`x` then acts on the marked set. Today it offers one verb — `t`, a TODO state
written into every marked entry — and each edit lands in the file that entry
lives in, not in the view.

**A mark names the entry, not the row.** Refresh with `gr`, change the span,
add a filter: the marks stay on the entries you put them on, and reappear
wherever those entries land. Filtering an entry out of sight does not unmark it;
it just means `x` skips it this time. Marks also survive restarting the editor,
and `M` is how you clear them.

**`x` with nothing marked does nothing but say so.** Emacs falls back to
marking the row at point and acting on that; here a key that rewrites entries
never guesses which ones from where the cursor happens to be. The single-entry
verbs are all bound already.

### Which files it scans

Set `org.agenda-files`, one path per line. An entry is a **directory** — the
org files *in* it, not its subtree — or a **file**, scanned as given whatever
its extension:

```toml
[org]
agenda-files = """
# everything I keep
~/src/dhruvasagar/org-files
# and the one that lives elsewhere
~/src/dhruvasagar/org-files/anniversaries.org
"""
```

`~` is expanded; blank lines and `#` comments are ignored. A path that does not
exist is skipped and the rest still scan — one bad entry must not cost you the
whole agenda.

**A directory is one level deep**, as in emacs. A `roam/`, `journal/` or
`archive/` folder under your org directory is not scanned unless you say so —
list it as its own entry when you want it. That is why there is no "recursive"
setting: the list already says it. Hidden files and anything your `.gitignore`
excludes stay out either way.

**Unset, it scans the current project.** That is the old behaviour and it is
still the right one for a repo with org files in it; the option is for the
agenda that follows you between checkouts, which is what org means by an
agenda. `:org-agenda ~/notes` overrides the option for one invocation.

**Other plugins can add to it.** A plugin that extends org (one that keeps a
folder of client files, say) contributes its folder to `org.agenda-files`
rather than setting it. Your own entries come first and are never changed; the
plugin's are scanned beside them, and with none of your own the current
project is still scanned. `:describe-option org.agenda-files` lists every
contribution by the plugin that made it, and unloading the plugin takes its
entries away.

### Sections

The view ships as four blocks, in this order:

| Block | What it holds |
|---|---|
| **Overdue** | dated in the past and not done — first, because a deadline the view stays quiet about is the failure the tool exists to prevent |
| **Agenda** | today through `org.agenda-span` days out, grouped by day |
| **Unscheduled** | TODOs with no date at all |
| **Priority A** | `[#A]` items, whenever they are due |

A headline can appear in **more than one** block — an overdue `[#A]` TODO is in
Overdue and in Priority A. That is what a dashboard is for; each row is a live
excerpt of the same source line, so editing either one edits the file.

`org.agenda-span` is how far forward the dated block reaches. `7` (the default,
as in emacs) is a week counting today; `0` gives the daily agenda. Overdue items
have their own block regardless, so a short span never hides a missed deadline.

```toml
[org]
agenda-span = "0"   # just today
```

**Changing the span while you are looking at it**, without touching the option:

| | |
|---|---|
| `f` / `b` | move one span forward / back |
| `.` | back to today |
| `gD` | the **view menu**, below |

The `f` / `b` / `.` keys are per view: they do not rewrite `org.agenda-span`, so
glancing at next month does not change what every future agenda means, and two
open agendas can sit on different windows.

The headerline names the span and the dates it covers — `Week 2026-09-03 –
2026-09-09` — so the view always says what it is showing.

### Narrowing what you are looking at

Filtering lives under **`s`**, which is where `evil-org-agenda` puts it — and
the reason it is not on `/` is that `/` is your search key. An agenda is a
buffer you want to search; taking `/` away inside it to buy one filter is a bad
trade, and emacs only makes it because emacs has no `/` to lose.

| | |
|---|---|
| `st` | tag |
| `sT` | title — the headline's own text |
| `sb` | body — the text *under* the headline |
| `sc` | category |
| `sf` | file |
| `sr` | regexp, over the row's line |
| `\` | narrow further by another tag |
| `S` or `\|` | drop every filter |

Each key prompts, and an **empty answer clears that kind** — so `sT <CR>` is how
you back out of a title filter without touching the others.

Each key also **replaces its own kind**: `sT ship` then `sT invoice` shows the
invoice rows, because pressing a filter key twice is how you fix a typo. `\` is
the exception — it *adds* a tag, so `st work` then `\urgent` is work **and**
urgent.

Filters compose across kinds: `sc work` then `sT ship` is the work category
**and** a title containing "ship". Two files or two categories are an **or** — a
row has only one of each, so requiring both could never match anything.

**The headerline always names the filter that is on.** A narrowed agenda that
looked unfiltered would be this view saying "you have nothing to do" when you
have plenty.

#### What the text filters read

`sT` matches the headline's title — not its keyword or tags, so `sT todo` does
not match every unfinished row. `sr` matches the whole source line, keyword and
tags included, which is what emacs' regexp filter matches too.

`sb` is the one that reads text the agenda does not show: everything under the
headline down to the next one, planning and property lines included. It is for
"the task where I wrote down the account number".

`sc` uses org's own category order — the entry's `CATEGORY` property, else the
file's `#+CATEGORY:`, else the file's name. So a corpus of `work.org` and
`home.org` already has two categories in it without configuring anything.

Substring filters ignore case; `sr` does not, because a regexp is exact by
nature. Write `(?i)` when you want it to fold case. A pattern that does not
compile is refused at the prompt rather than applied — it would otherwise empty
the agenda while the header claimed it was filtering.

#### `gD` — the view menu

`gD` opens a menu of everything that changes **how the agenda is shown**, and
you pick from it with one more key:

| | |
|---|---|
| `d` | one day |
| `w` | one week |
| `m` | one month |
| `y` | one year |
| `l` | log mode on / off (below) |
| `r` | the clock report on / off |
| `q` | close the menu |

So `gD d` is the day view and `gD r` puts a clocked-time summary at the top of
the agenda. Both are per view, like `f` and `b`.

Emacs opens the same menu on `v` and calls it `org-agenda-view-mode-dispatch`;
**lattice puts it on `gD`**, which is where `evil-org-agenda` puts it and for
the same reason: `v` is Visual mode and an editor with vim keys cannot spend it
as a prefix. Emacs' letters are unchanged, so `v d` there is `gD d` here.

#### `l` — what you did, beside what you plan to do

The agenda shows work you have **not** finished; that is what makes it a plan
rather than a list. `l` turns on **log mode**, which adds what your files record
about the window's past: headlines you closed, time you clocked, and — if you
ask for it — TODO states you changed. `l` again turns it off, and
`:org-agenda-log-mode` is the same switch.

Log rows are ordinary agenda rows, not a read-only strip. `<CR>` jumps to the
headline, `<leader>ot` cycles its state, and the line under each one says what
happened and when:

```
* DONE Ship the thing
  Closed 14:32
* TODO Write the docs
  Clocked 2:15
```

Which entries it admits:

```toml
[org]
agenda-log-mode-items = "closed clock"   # the default, as in emacs
# agenda-log-mode-items = "all"          # ...plus state changes
```

`closed`, `clock` and `state`, separated by commas or spaces. State changes are
off by default because they are the noisiest of the three — a task walked
through four keywords logs four lines, and most of them say nothing the closure
did not.

**The log looks backward over the same span the plan looks forward.** A daily
agenda logs today; a week view logs the last seven days. Nothing is ever logged
in the future, so a forward window would only ever have shown you today. `f` and
`b` walk it exactly as they walk the plan.

One difference from emacs worth knowing if you are coming from it: emacs mixes
log items into each day's block alongside that day's plan. Here they get a block
of their own, after the rest. Your blocks are yours to configure, and a set with
no day-grouped block in it would have had nowhere to put them.

#### Writing your own

`org.agenda-sections` replaces the built-in set with yours. One `[[section]]`
per block, rendered in the order you write them:

```toml
[org]
agenda-sections = '''
[[section]]
title = "Inbox"
when = "undated"
todo-only = true

[[section]]
title = "Late"
when = "overdue"
todo-only = true

[[section]]
title = "This week"
when = "days"
days = 7

[[section]]
title = "Big rocks"
when = "any"
todo-only = true
min-priority = "B"
'''
```

| Key | Means |
|---|---|
| `title` | the block's header. Required |
| `when` | `overdue`, `days`, `undated` or `any`. Required |
| `days` | for `when = "days"`: how far forward. Defaults to `org.agenda-span` |
| `todo-only` | only headlines carrying a TODO keyword. Default `false`, which also admits plain dated headlines — appointments |
| `min-priority` | a single letter: `"B"` admits `[#A]` and `[#B]`. Unprioritised is unranked, not urgent, so it is never admitted |
| `match` | org's tags/todo query — `"-CANCELLED+WAITING\|HOLD/!"`. Absent means the block does not ask about tags, which is not the same as requiring none |

`when = "overdue"` and `when = "days"` group their rows **by day**, with a date
header each. `undated` and `any` render one header — their own title.

### Matching on tags

`match` takes org's own query syntax, so a block can say what it is about
rather than only when:

```toml
[[section]]
title = "Waiting on someone"
when = "any"
match = "-CANCELLED+WAITING|HOLD/!"
```

| Piece | Means |
|---|---|
| `work` | has the tag |
| `-work` | does not |
| `a+b` | both — juxtaposition is AND |
| `a\|b` | either — `\|` is the *lowest* precedence, so `-a+b\|c` reads `(-a AND b) OR c` |
| `/!` | only headlines in a not-done TODO state |
| `/NEXT` | keyword is `NEXT`; `/!NEXT` additionally requires it be a not-done one |
| `STYLE="habit"` | a property equals a value; `<>` for not-equal. Values must be quoted |

**Tags inherit.** A task under a headline tagged `:CANCELLED:` carries that tag
too, so `-CANCELLED` removes the whole subtree without you touching any of it —
which is org's default (`org-use-tag-inheritance`) and the reason that idiom
works. Properties do **not** inherit; `STYLE="habit"` asks about the headline
itself.

Anything org supports that this does not — regexp tags like `{^work}`, numeric
comparisons like `LEVEL>2` — is refused with a message naming it, and that
block is skipped while the rest of your set still loads. A query that quietly
meant something narrower than it says would hide rows, which is the one thing
this view must not do.

The same string works from `init.rs`, which is the same option by another door:

```rust
config::set_option("org.agenda-sections", r#"
[[section]]
title = "Inbox"
when = "undated"
todo-only = true
"#);
```

Set it in neither place and you get the four built-in blocks. Set it in both and
your `init.rs` wins, because that is how every option layers.

If the TOML does not parse, the agenda **falls back to the built-in blocks and
says so in the first header** rather than showing you nothing — an empty agenda
and a genuinely empty agenda look identical, and "you have no tasks" is the
worst thing this view can say incorrectly. One unusable section is skipped and
the rest still render.

### Named agendas

One section set answers one question. `org.agenda-custom-commands` lets you keep
several and pick between them — org's `org-agenda-custom-commands`, in the same
TOML-in-a-string shape as everything else here:

```toml
[org]
agenda-custom-commands = '''
[[command]]
key = "w"
description = "Waiting on someone"

  [[command.section]]
  title = "Waiting"
  when = "any"
  match = "-CANCELLED+WAITING|HOLD/!"

[[command]]
key = "r"
description = "Refile"

  [[command.section]]
  title = "Tasks to refile"
  when = "any"
  match = "REFILE"
'''
```

| Key | Means |
|---|---|
| `key` | the keystroke that selects it. Required |
| `description` | the menu row's label. Defaults to the key |
| `[[command.section]]` | a block, exactly as under `org.agenda-sections` — same keys, same rules |
| `choose` | a folder: the agenda shows one of its `.org` files at a time. See below |

**`<leader>oa` (or `C-c a`) opens the chooser**, and the built-in agenda is on
`a`. That is a change: those chords used to open the agenda directly. It is
what emacs does — `C-c a` has always meant "choose an agenda" and `C-c a a` the
built-in one — so the spelling your fingers already know still works, one
keystroke longer. `:org-agenda` still opens the default agenda with no menu at
all.

**A command with `choose` is about one file at a time.** Opening it asks for
one of the folder's `.org` files, with the guess first (the buffer's file if it
is in the folder, else the running clock's, as for a [capture
group](#choosing-the-file)), and shows the command's sections filtered to that
file. Inside the view, `sf` re-filters to another file as in any agenda. The
folder's files must also be in `org.agenda-files`.

`:org-agenda-command <key> <terms…>` opens a command with filter terms in the
agenda's own spelling, so `:org-agenda-command e file:acme.org` opens it on
`acme.org` directly, and a choosing command named with a file does not ask.

A command's sections are sections: `when`, `days`, `todo-only`,
`min-priority` and `match` all mean what they mean above, because they are
literally the same thing being read.

Failure behaves the way the rest of this file does. A set that does not parse
leaves you the default agenda and says so; one unusable command is skipped and
named in the menu's footer while the others still work; and a key that names
nothing tells you which keys *do* exist. A broken configuration costs you your
layout, never your rows.

Other plugins can contribute named agendas too. Yours come first, so a key you
already use keeps meaning yours; the plugin's agenda with the same key is
skipped and named in the first header.

### What counts as a row

An **open** headline that carries a date, a TODO keyword, or both:

```org
* TODO Ship the thing
  DEADLINE: <2026-08-25 Tue>
* TODO Water the plants
  SCHEDULED: <2026-08-29 Sat>
* Standup <2026-08-26 Wed 09:30>
* TODO Write the thing
```

The last one has no date, and it is still a row — the Unscheduled block is
where it lands. A plain headline with neither a date nor a keyword is **not** a
row; that is prose structure, and admitting it would make the agenda a table of
contents.

The rows are real excerpts of the files they came from, not rendered text.
That is what makes the last row of the table above possible: editing in the
agenda edits the file, so you can mark something DONE without opening it.
An agenda you can only read would be a lesser feature wearing the name.

Three things are deliberately **not** rows:

- **A done headline**, however dated. An agenda that lists what you finished
  is a log, not a plan. What counts as done is the right-hand side of the `|`
  in `org.todo-keywords`; a keyword list with no `|` has no done states at all,
  which is org's own rule.
- **An inactive `[2026-08-25 Tue]` stamp.** That is what inactive means —
  counting them would drag every `CLOSED:` line and every logbook entry in.
- **A `SCHEDULED:` that is not directly under its headline.** Only the line
  immediately below counts, because one under a *child* headline belongs to
  the child, and dating the parent with it would send `<CR>` to the wrong line.

Within a block: by day, then deadlines before scheduled items before bare
timestamps, then `[#A]` before `[#B]` before no priority — unranked rather than
urgent. Days you have missed are labelled as such.

The scan runs off the UI thread and reads only the files this plugin claims,
so `:org-agenda` in a source checkout with no org files in it costs a directory
walk. One malformed file is skipped and the scan continues; if the plugin
stops answering entirely the view keeps the rows it collected and the
headerline says it is partial.

Lattice itself contributes the walk, the ordering and the view — see
`:help agenda-view-mode`. What a *dated row* is comes entirely from here.

## Org-roam

Id-addressed notes, backlinks, a journal and note templates — a zettelkasten
layer over the same org files everything above works on. It is inert until you
set `org.roam-directory`, and it has its own page:
[`org.roam`](help:org.roam).

## What this plugin is not

Table formulas and column view are out of scope rather than pending. Babel
and export are here, each on its own page: [`org.babel`](help:org.babel) and
[`org.export`](help:org.export).

Everything above rides seams that already exist (`language`, `modes`,
`grammar`, `config`, `media`, `agenda-source`, `help`) — nothing in lattice
knows what a headline is.
