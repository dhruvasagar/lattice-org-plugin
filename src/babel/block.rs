//! Where a source block is (OB.4).
//!
//! Read from the LINES, not the syntax tree. The tree is a cache the host
//! fills off the keystroke path, so straight after an edit an action may be
//! handed none, or one a parse behind — and `C-c C-c` deciding whether it is
//! babel's from parse timing would mean the same key on the same text runs a
//! block once and falls through to org the next. The lines are always the
//! text the user sees, and a block's bounds are two marker lines: there is
//! nothing the tree knows here that the text does not.

/// A `#+begin_src` … `#+end_src` pair around a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SrcBounds {
    /// The `#+begin_src` line.
    pub(crate) begin_line: u32,
    /// The `#+end_src` line.
    pub(crate) end_line: u32,
    /// The word after `#+begin_src`, as written; empty when there is none.
    pub(crate) lang: String,
}

/// Whether `text` starts with `lower`, ASCII case ignored; `lower` is
/// lowercase ASCII. What `eq_ignore_ascii_case` on a prefix answers, as a
/// plain byte loop: that costs about a quarter of the fuel in the plugin's
/// wasm, and the markers are tested on every `#+` line of a file.
fn starts_with_ci(text: &str, lower: &str) -> bool {
    let (t, p) = (text.as_bytes(), lower.as_bytes());
    if t.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        let (c, q) = (t[i], p[i]);
        // A lowercase letter matches itself and its capital, which differ
        // only in 0x20; anything else matches only itself.
        let same = if q.is_ascii_lowercase() {
            c | 0x20 == q
        } else {
            c == q
        };
        if !same {
            return false;
        }
        i += 1;
    }
    true
}

/// The rest of `line` after a case-insensitive `#+<marker>` that starts it
/// (after indentation), when the marker is followed by a space or the end.
fn after_marker<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let trimmed = line.trim_start();
    // An ASCII match, so the marker's end is a character boundary.
    if !starts_with_ci(trimmed, marker) {
        return None;
    }
    let rest = &trimmed[marker.len()..];
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

/// `#+begin_src`'s header: everything after the marker, or `None` for any
/// other line.
pub(crate) fn begin_src_header(line: &str) -> Option<&str> {
    after_marker(line, "#+begin_src")
}

/// Whether `line` is a block's `#+end_src`.
pub(crate) fn is_end_src(line: &str) -> bool {
    after_marker(line, "#+end_src").is_some_and(|rest| rest.trim().is_empty())
}

/// A headline: one or more `*` at column 0, then a space. A block cannot
/// span one, so the search for a marker stops there.
fn is_headline(line: &str) -> bool {
    let stars = line.bytes().take_while(|b| *b == b'*').count();
    stars > 0 && line[stars..].starts_with(' ')
}

/// The source block `at` is in — on its `#+begin_src` line, its body, or its
/// `#+end_src` line — or `None`.
///
/// Bounded by the nearest headline either way, so the cost is the size of
/// the section, not of the file. An unterminated `#+begin_src` is not a block
/// (org does not run one either).
pub(crate) fn src_bounds_at(
    line: &dyn Fn(u32) -> Option<String>,
    line_count: u32,
    at: u32,
) -> Option<SrcBounds> {
    let mut begin = None;
    for i in (0..=at.min(line_count.saturating_sub(1))).rev() {
        let text = line(i)?;
        if let Some(header) = begin_src_header(&text) {
            let lang = header.split_whitespace().next().unwrap_or("").to_string();
            begin = Some((i, lang));
            break;
        }
        // An `#+end_src` above the cursor closes some other block — unless it
        // is the cursor's own line, which belongs to the block above it.
        if (is_end_src(&text) && i != at) || is_headline(&text) {
            return None;
        }
    }
    let (begin_line, lang) = begin?;
    for j in begin_line + 1..line_count {
        let text = line(j)?;
        if is_end_src(&text) {
            return (at <= j).then_some(SrcBounds {
                begin_line,
                end_line: j,
                lang,
            });
        }
        if is_headline(&text) {
            return None;
        }
    }
    None
}

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use super::header_args::HeaderArgs;

/// A source block, read whole (OB.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SrcBlock {
    /// The word after `#+begin_src`, as written.
    pub(crate) lang: String,
    /// `#+NAME:` above it.
    pub(crate) name: Option<String>,
    /// Its OWN header arguments: its `#+HEADER:` lines, then its
    /// `#+begin_src` line, later winning. Inherited ones are
    /// [`effective_header_args`]'s.
    pub(crate) header: HeaderArgs,
    /// The code, with org's comma-escapes (`,*`, `,#+`) undone.
    pub(crate) body: String,
    /// The first line that belongs to the block: its `#+NAME:` / `#+HEADER:`
    /// lines when it has them, else its `#+begin_src`.
    pub(crate) first_line: u32,
    /// The `#+begin_src` line.
    pub(crate) begin_line: u32,
    /// The `#+end_src` line.
    pub(crate) end_line: u32,
    /// Its `#+RESULTS:`, when it has one.
    pub(crate) results: Option<Results>,
}

/// A `#+RESULTS:` block: the keyword line and what follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Results {
    /// The `#+RESULTS:` (or `#+RESULTS[hash]:`) line.
    pub(crate) keyword_line: u32,
    /// The last line of the result, inclusive — the keyword line itself for
    /// an empty result, or one whose shape this cannot tell (raw output),
    /// which is then left in place rather than guessed at.
    pub(crate) end_line: u32,
    /// The `[hash]` emacs's `:cache` writes. Read so such a result is
    /// replaced cleanly; never written (design §8).
    pub(crate) hash: Option<String>,
}

/// The value after a case-insensitive `#+<keyword>:` (indentation allowed).
///
/// The keyword is cut with `get`, never an index: this reads every `#+` line
/// in the buffer, and a `#+TITLE: É…` puts a multibyte character exactly
/// where a longer keyword's colon would be. Nothing is allocated, since it
/// runs on every line of a plan.
pub(crate) fn keyword_value<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix("#+")?;
    if !starts_with_ci(rest, keyword) {
        return None;
    }
    Some(rest[keyword.len()..].strip_prefix(':')?.trim())
}

/// `#+RESULTS:` / `#+RESULTS[hash]:`, as `(hash, name)`.
fn results_keyword(line: &str) -> Option<(Option<String>, String)> {
    let t = line.trim_start();
    if !starts_with_ci(t, "#+results") {
        return None;
    }
    let rest = &t[9..];
    let (hash, rest) = match rest.strip_prefix('[') {
        Some(r) => {
            let close = r.find(']')?;
            (Some(r[..close].to_string()), &r[close + 1..])
        }
        None => (None, rest),
    };
    let name = rest.strip_prefix(':')?.trim().to_string();
    Some((hash, name))
}

/// Undo org's escape of code lines that would otherwise read as org:
/// `,*` and `,#+` (and `,,*` for a line that really began `,*`). One comma
/// goes, the indentation stays. Borrowed when there is nothing to undo,
/// which is almost every line.
pub(crate) fn unescape(line: &str) -> Cow<'_, str> {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    match rest.strip_prefix(',') {
        Some(r) if r.starts_with('*') || r.starts_with("#+") || r.starts_with(",*") => {
            Cow::Owned(format!("{}{}", &line[..indent], r))
        }
        _ => Cow::Borrowed(line),
    }
}

/// Whether `line` opens a result that runs to a closing line: a
/// `:results:` drawer or a `#+begin_<kind>` block.
pub(crate) fn opens_block(line: &str) -> bool {
    let t = line.trim_start();
    t.trim_end().eq_ignore_ascii_case(":results:")
        || t.get(..8)
            .is_some_and(|h| h.eq_ignore_ascii_case("#+begin_"))
}

/// The extent of the result whose keyword is on `k`.
fn results_extent(lines: &[&str], k: usize) -> usize {
    let Some(first) = lines.get(k + 1) else {
        return k;
    };
    let t = first.trim_start();
    let run = |pred: &dyn Fn(&str) -> bool| {
        let mut j = k + 1;
        while lines.get(j).is_some_and(|l| pred(l)) {
            j += 1;
        }
        j - 1
    };
    let fixed = |l: &str| {
        let t = l.trim_start();
        t == ":" || t.starts_with(": ")
    };
    if fixed(first) {
        return run(&fixed);
    }
    if t.starts_with('|') {
        let end = run(&|l: &str| l.trim_start().starts_with('|'));
        let mut j = end + 1;
        while lines
            .get(j)
            .is_some_and(|l| keyword_value(l, "tblfm").is_some())
        {
            j += 1;
        }
        return j - 1;
    }
    if t.eq_ignore_ascii_case(":results:") {
        return (k + 2..lines.len())
            .find(|&j| lines[j].trim().eq_ignore_ascii_case(":end:"))
            .unwrap_or(k);
    }
    if let Some(kind) = t
        .get(..8)
        .filter(|h| h.eq_ignore_ascii_case("#+begin_"))
        .map(|_| {
            t[8..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        })
    {
        let end = format!("#+end_{kind}");
        return (k + 2..lines.len())
            .find(|&j| lines[j].trim().eq_ignore_ascii_case(&end))
            .unwrap_or(k);
    }
    if t.starts_with("- ") {
        return run(&|l: &str| l.trim_start().starts_with("- "));
    }
    if t.starts_with("[[") {
        return k + 1;
    }
    k
}

/// The first `#+RESULTS: <name>` line of each name in the file, with its
/// `[hash]`: what a named block whose result is not under it reads, so
/// reading every block is one pass rather than one per named block.
type NamedResults = HashMap<String, (usize, Option<String>)>;

/// The block's `#+RESULTS:`: the one after `#+end_src` (blank lines between
/// allowed) unless it names another block, else — for a named block — a
/// `#+RESULTS: <name>` anywhere in the file, from `named` when the file has
/// been indexed and by a scan when it has not.
fn find_results(
    lines: &[&str],
    end_line: usize,
    name: Option<&str>,
    named: Option<&NamedResults>,
) -> Option<Results> {
    let mut i = end_line + 1;
    while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
        i += 1;
    }
    let at = |k: usize, hash: Option<String>| Results {
        keyword_line: k as u32,
        end_line: results_extent(lines, k) as u32,
        hash,
    };
    if let Some((hash, kw_name)) = lines.get(i).and_then(|l| results_keyword(l)) {
        if kw_name.is_empty() || Some(kw_name.as_str()) == name {
            return Some(at(i, hash));
        }
    }
    let name = name?;
    if let Some(named) = named {
        let (k, hash) = named.get(name)?;
        return Some(at(*k, hash.clone()));
    }
    lines.iter().enumerate().find_map(|(k, l)| {
        let (hash, kw_name) = results_keyword(l)?;
        (kw_name == name).then(|| at(k, hash))
    })
}

/// The language of a block whose `#+begin_src` header is `header_text`:
/// its first word, unless that is already a header argument.
fn lang_of(header_text: &str) -> &str {
    let b = header_text.as_bytes();
    let space = |c: u8| matches!(c, 0x09..=0x0D | b' ');
    let start = b.iter().position(|&c| !space(c)).unwrap_or(b.len());
    let len = b[start..]
        .iter()
        .position(|&c| space(c))
        .unwrap_or(b.len() - start);
    let word = &b[start..start + len];
    if !word.is_ascii() || b[..start].iter().any(|c| !c.is_ascii()) {
        // Unicode whitespace may sit in or around it.
        return header_text
            .split_whitespace()
            .next()
            .filter(|w| !w.starts_with(':'))
            .unwrap_or("");
    }
    // An ASCII run between ASCII whitespace: character boundaries.
    let word = &header_text[start..start + len];
    if word.starts_with(':') {
        ""
    } else {
        word
    }
}

/// The affiliated keywords of the block whose `#+begin_src` is on `begin`:
/// the `#+NAME:` and `#+HEADER:` lines directly above it, in any order.
/// Returns its first line and its name (the topmost `#+NAME:`), and hands
/// each header line to `header`, nearest first.
fn affiliated<'a>(
    lines: &[&'a str],
    begin: usize,
    mut header: impl FnMut(&'a str),
) -> (usize, Option<&'a str>) {
    let mut first = begin;
    let mut name = None;
    while first > 0 {
        let l = lines[first - 1];
        if let Some(v) = keyword_value(l, "name") {
            name = Some(v);
        } else if let Some(v) = keyword_value(l, "header").or_else(|| keyword_value(l, "headers")) {
            header(v);
        } else {
            break;
        }
        first -= 1;
    }
    (first, name)
}

/// The `fnv` of the body of the block whose markers are on `begin` and
/// `end`, hashed as it is read rather than built first: the body
/// [`read_block`] builds hashes the same.
fn body_hash(lines: &[&str], begin: usize, end: usize) -> u64 {
    let mut h = Fnv::new();
    for (n, l) in lines[begin + 1..end].iter().enumerate() {
        if n > 0 {
            h.write("\n");
        }
        h.write(&unescape(l));
    }
    h.0
}

/// Read the block whose markers are on `begin` and `end`.
fn read_block(lines: &[&str], begin: usize, end: usize, named: Option<&NamedResults>) -> SrcBlock {
    let header_text = begin_src_header(lines[begin]).unwrap_or("");
    let lang = lang_of(header_text).to_string();
    let mut headers = Vec::new();
    let (first, name) = affiliated(lines, begin, |h| headers.push(h));
    let name = name.map(str::to_string);
    let mut header = HeaderArgs::default();
    for h in headers.iter().rev() {
        header.merge(&HeaderArgs::parse(h));
    }
    header.merge(&HeaderArgs::parse(header_text));
    let mut body = String::new();
    for (n, l) in lines[begin + 1..end].iter().enumerate() {
        if n > 0 {
            body.push('\n');
        }
        body.push_str(&unescape(l));
    }
    let results = find_results(lines, end, name.as_deref(), named);
    SrcBlock {
        lang,
        name,
        header,
        body,
        first_line: first as u32,
        begin_line: begin as u32,
        end_line: end as u32,
        results,
    }
}

/// The block `at` is in, read whole. `lines` is the whole buffer.
pub(crate) fn src_block_at(lines: &[&str], at: u32) -> Option<SrcBlock> {
    let line = |n: u32| lines.get(n as usize).map(|l| l.to_string());
    let b = src_bounds_at(&line, lines.len() as u32, at)?;
    Some(read_block(
        lines,
        b.begin_line as usize,
        b.end_line as usize,
        None,
    ))
}

/// Every source block in `lines`, in document order.
pub(crate) fn src_blocks(lines: &[&str]) -> Vec<SrcBlock> {
    Parsed::new(lines).index.into_owned().blocks
}

/// A headline's level, or `None` for any other line.
pub(crate) fn headline_level(line: &str) -> Option<usize> {
    let stars = line.bytes().take_while(|b| *b == b'*').count();
    (stars > 0 && line[stars..].starts_with(' ')).then_some(stars)
}

/// The subtree the line `at` is in: `(headline line, end)`, `end` being the
/// next headline at its level or above (or the line count). `None` above
/// the first headline.
pub(crate) fn subtree_at(lines: &[&str], at: u32) -> Option<(u32, u32)> {
    SubtreeSearch::new(lines, at)
        .step(lines, usize::MAX)
        .flatten()
}

/// [`subtree_at`], a bounded number of lines a step: up from the line to
/// its headline, then down to the next headline at that level or above.
#[derive(Debug)]
pub(crate) struct SubtreeSearch {
    /// The line looked at next.
    next: usize,
    /// The headline found, and its level.
    head: Option<(usize, usize)>,
}

impl SubtreeSearch {
    pub(crate) fn new(lines: &[&str], at: u32) -> Self {
        SubtreeSearch {
            next: (at as usize).min(lines.len().saturating_sub(1)),
            head: None,
        }
    }

    /// Look at up to `budget` more lines: `None` while the search goes on,
    /// then the subtree, `Some(None)` when the line is under no headline.
    pub(crate) fn step(&mut self, lines: &[&str], budget: usize) -> Option<Option<(u32, u32)>> {
        let mut left = budget.max(1);
        loop {
            if left == 0 {
                return None;
            }
            left -= 1;
            match self.head {
                None => {
                    if let Some(level) = lines.get(self.next).and_then(|l| headline_level(l)) {
                        self.head = Some((self.next, level));
                    } else if self.next == 0 {
                        return Some(None);
                    } else {
                        self.next -= 1;
                        continue;
                    }
                    self.next += 1;
                }
                Some((h, level)) => {
                    let ends = lines
                        .get(self.next)
                        .is_none_or(|l| headline_level(l).is_some_and(|l| l <= level));
                    if ends {
                        let end = self.next.min(lines.len());
                        return Some(Some((h as u32, end as u32)));
                    }
                    self.next += 1;
                }
            }
        }
    }
}

/// The `:NAME: value` properties in the drawer under the headline on `h`.
pub(crate) fn drawer_properties<'a>(lines: &[&'a str], h: usize) -> Vec<(String, &'a str)> {
    let mut i = h + 1;
    // Planning lines sit between a headline and its drawer.
    while lines.get(i).is_some_and(|l| {
        let t = l.trim_start();
        ["SCHEDULED:", "DEADLINE:", "CLOSED:"]
            .iter()
            .any(|p| t.starts_with(p))
    }) {
        i += 1;
    }
    if !lines
        .get(i)
        .is_some_and(|l| l.trim().eq_ignore_ascii_case(":properties:"))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for l in &lines[i + 1..] {
        let t = l.trim();
        if t.eq_ignore_ascii_case(":end:") || headline_level(l).is_some() {
            break;
        }
        let Some(rest) = t.strip_prefix(':') else {
            continue;
        };
        let Some(colon) = rest
            .find(": ")
            .or_else(|| rest.strip_suffix(':').map(|r| r.len()))
        else {
            continue;
        };
        out.push((rest[..colon].to_ascii_lowercase(), rest[colon + 1..].trim()));
    }
    out
}

/// Babel's defaults, the base every block's header arguments merge onto.
const DEFAULT_HEADER_ARGS: &str =
    ":results replace :session none :noweb no :tangle no :cache no :exports code";

thread_local! {
    /// [`DEFAULT_HEADER_ARGS`], parsed once: every block's merge starts from
    /// it, and parsing it is most of what a merge costs.
    static DEFAULTS: HeaderArgs = HeaderArgs::parse(DEFAULT_HEADER_ARGS);
}

/// What `levels` (as [`inherit`] takes them) add up to for a `lang` block:
/// the `header-args` value and the `header-args:<lang>` one. Org's rule: a
/// plain key replaces what was inherited and `key+` appends to it. Keys are
/// lowercase, as the readers of properties leave them.
fn inherited<'a>(
    levels: impl IntoIterator<Item = (&'a str, &'a str)>,
    lang: &str,
) -> (String, String) {
    let mut general = String::new();
    let mut specific = String::new();
    for (key, value) in levels {
        let (name, append) = match key.strip_suffix('+') {
            Some(name) => (name, true),
            None => (key, false),
        };
        let acc = if name == "header-args" {
            &mut general
        } else if name.strip_prefix("header-args:").is_some_and(|l| {
            l.len() == lang.len()
                && l.bytes()
                    .zip(lang.bytes())
                    .all(|(a, b)| a == b.to_ascii_lowercase())
        }) {
            &mut specific
        } else {
            continue;
        };
        if !append {
            acc.clear();
        } else if !acc.is_empty() {
            acc.push(' ');
        }
        acc.push_str(value);
    }
    (general, specific)
}

/// Babel's defaults under the inherited `general` and `specific` values.
fn inherited_base(general: &str, specific: &str) -> HeaderArgs {
    let mut args = DEFAULTS.with(HeaderArgs::clone);
    for level in [general, specific] {
        if !level.is_empty() {
            args.merge(&HeaderArgs::parse(level));
        }
    }
    args
}

/// The header arguments of a `lang` block whose own are `own`, under
/// `levels`: the properties above it, outermost first — the file's
/// `#+PROPERTY:` lines, then each headline's drawer down to the block's.
/// Only `header-args` and `header-args:<lang>` (and their `+` forms) count.
pub(crate) fn inherit<'a>(
    levels: impl IntoIterator<Item = (&'a str, &'a str)>,
    lang: &str,
    own: &HeaderArgs,
) -> HeaderArgs {
    let (general, specific) = inherited(levels, lang);
    let mut args = inherited_base(&general, &specific);
    args.merge(own);
    args
}

/// A `#+PROPERTY:` line's value as `(key, value)`, the key lowercased.
fn property(value: &str) -> (String, String) {
    let (k, rest) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    (k.to_ascii_lowercase(), rest.trim().to_string())
}

/// [`Parsed::header`] for one block, by walking up from it: the reference
/// the indexed merge is tested against.
#[cfg(test)]
pub(crate) fn effective_header_args(lines: &[&str], block: &SrcBlock) -> HeaderArgs {
    let file_props: Vec<(String, String)> = lines
        .iter()
        .filter_map(|l| keyword_value(l, "property"))
        .map(property)
        .collect();
    effective_in(&file_props, lines, block)
}

/// The merge for a block [`Parsed`] did not read: the headlines above it
/// found by walking up from it.
fn effective_in(file_props: &[(String, String)], lines: &[&str], block: &SrcBlock) -> HeaderArgs {
    // The headlines above the block, innermost first: each one shallower
    // than the last one found.
    let mut ancestors = Vec::new();
    let mut shallowest = usize::MAX;
    for h in (0..block.first_line as usize).rev() {
        if let Some(level) = headline_level(lines[h]) {
            if level < shallowest {
                ancestors.push(h);
                shallowest = level;
                if level == 1 {
                    break;
                }
            }
        }
    }

    let drawers: Vec<Vec<(String, &str)>> = ancestors
        .iter()
        .rev()
        .map(|&h| drawer_properties(lines, h))
        .collect();
    let levels = file_props
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .chain(drawers.iter().flatten().map(|(k, v)| (k.as_str(), *v)));
    inherit(levels, &block.lang, &block.header)
}

/// Which block a run belongs to, so its result finds it again after the
/// buffer moved (design §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BlockKey {
    /// A block with a `#+NAME:` is that name.
    Named(String),
    /// An unnamed one is its language and its body as it was. Identical
    /// blocks are told apart by which of them it was (`ordinal` of `twins`),
    /// which an edit elsewhere does not move; when the number of twins
    /// changed, by the line it was on instead.
    Anonymous {
        lang: String,
        body_hash: u64,
        ordinal: u32,
        twins: u32,
        line: u32,
    },
}

/// FNV-1a: stable across runs and builds, which `std`'s hasher is not —
/// the key is stored, and outlives the instance that made it.
fn fnv(text: &str) -> u64 {
    let mut h = Fnv::new();
    h.write(text);
    h.0
}

/// The unnamed blocks a [`find_by_keys`] could be asked for: for each body
/// hash a key holds, the blocks of each language with that body, in order.
/// A hash is already FNV, so it is its own hash, not hashed again.
type Twins<'a> = HashMap<u64, Vec<(&'a str, Vec<usize>)>, BuildHasherDefault<Prehashed>>;

/// A hasher for keys that are already hashes: the key is the hash.
#[derive(Default)]
struct Prehashed(u64);

impl Hasher for Prehashed {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8) | u64::from(b);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

/// The hash of `block`'s body that keys and [`Index::near`] compare.
pub(crate) fn body_hash_of(block: &SrcBlock) -> u64 {
    fnv(&block.body)
}

/// How far [`line_near`] looks each way: what can be typed or pasted in
/// the moment between a key and its plan's read, with room to spare, and a
/// bounded search on a file where the line is gone.
const NEAR_LINES: usize = 10_000;

/// The line nearest `line` (of `lines`) whose text is `text`, searched
/// outward up to [`NEAR_LINES`] each way: a line a key saw, wherever text
/// typed since has moved it.
pub(crate) fn line_near(lines: &[&str], line: u32, text: &str) -> Option<u32> {
    let at = line as usize;
    let reach = NEAR_LINES.min(at.max(lines.len()));
    (0..=reach).find_map(|d| {
        [at.checked_sub(d), at.checked_add(d).filter(|_| d > 0)]
            .into_iter()
            .flatten()
            .find(|&i| lines.get(i) == Some(&text))
            .map(|i| i as u32)
    })
}

/// [`fnv`] fed a piece at a time: byte-wise, so the pieces hash as their
/// concatenation does.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, text: &str) {
        for b in text.bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// The most lines, bytes and `#+` lines of a file [`find_by_keys`] is
/// given in one events-seam call. Measured in the plugin's wasm, the split
/// and the find cost about 360 fuel a short line (13 a byte of long ones)
/// and 1,200 more a `#+` line; a whole read with its marker count, about
/// 900 a line on a file of named blocks with results. The three bounds hold
/// the worst file within them near 65M of the call's 100M (70,000 lines:
/// 60M at 1.4 MB, 65M at 2.5 MB; 100,000 lines was 84M), while a large
/// prose file with a few blocks is read. Past any, a result is not written:
/// the file cannot be read in one call, and an edit must be worked out from
/// the text it lands on (`org-babel.md` §5.5).
pub(crate) const FIND_LINES: usize = 70_000;
/// See [`FIND_LINES`].
pub(crate) const FIND_BYTES: usize = 3 << 20;
/// See [`FIND_LINES`].
pub(crate) const FIND_MARKERS: usize = 20_000;

/// Whether at most `max` of `lines` could be a `#+` marker or keyword: the
/// lines [`find_by_keys`] spends on, counted for a few fuel a line first.
pub(crate) fn markers_within(lines: &[&str], max: usize) -> bool {
    let mut n = 0;
    for line in lines {
        if keyword_initial(line).is_some() {
            n += 1;
            if n > max {
                return false;
            }
        }
    }
    true
}

/// `text`'s lines, when there are at most `max_lines` of them in at most
/// `max_bytes`: split no further than the bound, so a file past it costs
/// no more than one at it.
pub(crate) fn lines_within(text: &str, max_lines: usize, max_bytes: usize) -> Option<Vec<&str>> {
    if text.len() > max_bytes {
        return None;
    }
    let lines: Vec<&str> = text.lines().take(max_lines.saturating_add(1)).collect();
    (lines.len() <= max_lines).then_some(lines)
}

/// The blocks `keys` name, each as [`Parsed::find`] finds it, without
/// reading every block.
///
/// The full read costs thousands of fuel a block, almost all of it header
/// arguments; finding a block by key needs none. One pass pairs each
/// `#+begin_src` with its `#+end_src` exactly as the full read does and
/// notes the first `#+RESULTS: <name>` of each name. Of the blocks, only
/// those a key could name are looked at further (a named key's names; an
/// unnamed key's language, whose bodies are hashed in place), and only the
/// blocks found are read whole. Writing a result and placing the running
/// signs find their blocks this way.
pub(crate) fn find_by_keys(lines: &[&str], keys: &[BlockKey]) -> Vec<Option<SrcBlock>> {
    let mut named: NamedResults = HashMap::new();
    // `(begin, end, language)` of every block, in order.
    let mut pairs: Vec<(usize, usize, &str)> = Vec::new();
    let mut open: Option<(usize, &str)> = None;
    for (i, &line) in lines.iter().enumerate() {
        let Some((at, initial)) = keyword_initial(line) else {
            continue;
        };
        // From the `#+` on, when the indentation before it is ASCII: what
        // `trim_start` leaves, without trimming again.
        let line = &line[at..];
        let may_be = |c: u8| initial == 0 || initial | 0x20 == c;
        match open {
            None if may_be(b'b') => {
                if let Some(header) = begin_src_header(line) {
                    open = Some((i, lang_of(header)));
                }
            }
            Some((begin, lang)) if may_be(b'e') && is_end_src(line) => {
                pairs.push((begin, i, lang));
                open = None;
            }
            _ => {}
        }
        if may_be(b'r') {
            if let Some((hash, name)) = results_keyword(line) {
                if !name.is_empty() {
                    named.entry(name).or_insert((i, hash));
                }
            }
        }
    }
    let names: HashSet<&str> = keys
        .iter()
        .filter_map(|k| match k {
            BlockKey::Named(n) => Some(n.as_str()),
            BlockKey::Anonymous { .. } => None,
        })
        .collect();
    let mut langs: Vec<&str> = Vec::new();
    let mut hashes: HashSet<u64, BuildHasherDefault<Prehashed>> = HashSet::default();
    for k in keys {
        if let BlockKey::Anonymous {
            lang, body_hash, ..
        } = k
        {
            if !langs.contains(&lang.as_str()) {
                langs.push(lang);
            }
            hashes.insert(*body_hash);
        }
    }
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    // The unnamed blocks of each body hash a key holds, by language.
    let mut twins: Twins = HashMap::default();
    for (n, &(begin, end, lang)) in pairs.iter().enumerate() {
        // Cheapest first: most blocks are no key's, and are let go of
        // before their names are read.
        let twin = langs
            .contains(&lang)
            .then(|| body_hash(lines, begin, end))
            .filter(|h| hashes.contains(h));
        let name = if twin.is_some() || !names.is_empty() {
            affiliated(lines, begin, |_| {}).1
        } else {
            None
        };
        match (name, twin) {
            (Some(name), _) => {
                if names.contains(name) {
                    by_name.entry(name).or_insert(n);
                }
            }
            (None, Some(hash)) => {
                let langs = twins.entry(hash).or_default();
                match langs.iter_mut().find(|(l, _)| *l == lang) {
                    Some((_, blocks)) => blocks.push(n),
                    None => langs.push((lang, vec![n])),
                }
            }
            (None, None) => {}
        }
    }
    keys.iter()
        .map(|key| {
            let n = match key {
                BlockKey::Named(name) => by_name.get(name.as_str()).copied(),
                BlockKey::Anonymous {
                    lang,
                    body_hash,
                    ordinal,
                    twins: was,
                    line,
                } => {
                    let found = &twins
                        .get(body_hash)?
                        .iter()
                        .find(|(l, _)| *l == lang.as_str())?
                        .1;
                    if found.len() as u32 == *was {
                        found.get(*ordinal as usize).copied()
                    } else {
                        found
                            .iter()
                            .copied()
                            .min_by_key(|&n| (pairs[n].0 as u32).abs_diff(*line))
                    }
                }
            }?;
            let (begin, end, _) = pairs[n];
            Some(read_block(lines, begin, end, Some(&named)))
        })
        .collect()
}

/// Where `line`'s `#+` starts and the byte after it: what the `#+` tests
/// are told apart by, so each line meets only the one it could pass.
/// `(0, 0)` when the indentation is not all ASCII, where only the tests
/// themselves can tell; `None` when no `#+` test could pass.
fn keyword_initial(line: &str) -> Option<(usize, u8)> {
    let b = line.as_bytes();
    let mut i = 0;
    // `trim_start`'s whitespace, as far as it is ASCII.
    while i < b.len() && matches!(b[i], 0x09..=0x0D | b' ') {
        i += 1;
    }
    match b.get(i) {
        Some(b'#') if b.get(i + 1) == Some(&b'+') => {
            b.get(i + 2).copied().filter(|&c| c != 0).map(|c| (i, c))
        }
        Some(&c) if !c.is_ascii() => Some((0, 0)),
        _ => None,
    }
}
impl BlockKey {
    /// One string, for the store and for a confirm's single argument slot
    /// (design §2): `n:<name>` or `a:<hash>:<ordinal>:<twins>:<line>:<lang>`.
    /// The free-text part goes last so it may hold anything.
    pub(crate) fn encode(&self) -> String {
        match self {
            BlockKey::Named(n) => format!("n:{n}"),
            BlockKey::Anonymous {
                lang,
                body_hash,
                ordinal,
                twins,
                line,
            } => format!("a:{body_hash:016x}:{ordinal}:{twins}:{line}:{lang}"),
        }
    }

    /// The inverse of [`encode`](Self::encode).
    pub(crate) fn decode(text: &str) -> Option<Self> {
        if let Some(n) = text.strip_prefix("n:") {
            return Some(BlockKey::Named(n.to_string()));
        }
        let mut parts = text.strip_prefix("a:")?.splitn(5, ':');
        let body_hash = u64::from_str_radix(parts.next()?, 16).ok()?;
        let ordinal = parts.next()?.parse().ok()?;
        let twins = parts.next()?.parse().ok()?;
        let line = parts.next()?.parse().ok()?;
        let lang = parts.next()?.to_string();
        Some(BlockKey::Anonymous {
            lang,
            body_hash,
            ordinal,
            twins,
            line,
        })
    }
}

/// What reading a document finds: its blocks, each block's merged header
/// arguments and body hash, and the names in it, so that keying, finding,
/// merging and resolving a block cost what that block costs, not a read of
/// the file each (design §5.5). Planning a run or a tangle reads every block
/// and asks about each one, so anything that read the file per block would
/// make the plan quadratic in the file.
///
/// Owned rather than borrowed from the lines, so that a read done over
/// several calls ([`IndexBuild`]) keeps what it found between them.
/// [`Parsed`] is an index over the lines it was read from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Index {
    /// Every source block, in document order.
    pub(crate) blocks: Vec<SrcBlock>,
    /// `blocks[i]`'s effective header arguments. Blocks under the same
    /// headlines with no header of their own share one.
    headers: Vec<Rc<HeaderArgs>>,
    /// `fnv` of `blocks[i]`'s body.
    hashes: Vec<u64>,
    /// The first block of each `#+NAME:`.
    by_name: HashMap<String, usize>,
    /// The unnamed blocks of each language and body hash, in order: the
    /// twins an anonymous key tells apart.
    twins: HashMap<(String, u64), Vec<usize>>,
    /// Where `blocks[i]` is among its twins (0 for a named block), so a
    /// key is made without searching a group that may be thousands long.
    ranks: Vec<u32>,
    /// The first `#+NAME:` line of each name, a block's or not.
    name_lines: HashMap<String, usize>,
    /// The `#+PROPERTY:` lines, as `(key, value)`.
    file_props: Vec<(String, String)>,
}

/// A read of a document that can stop and resume: [`step`](Self::step)
/// reads about as many lines as it is told and says whether it is done, so
/// a caller with a fuel budget per call reads a file of any size over as
/// many calls as it takes. One step with an unbounded budget is
/// [`Parsed::new`], so the read in steps and the read in one go are the same
/// code.
///
/// Two passes. The first reads the keywords any block's read can need from
/// anywhere in the file: `#+PROPERTY:` (the outermost level of every block's
/// header arguments), `#+NAME:` and `#+RESULTS: <name>` (a named block's
/// result need not be under it). The second reads the blocks, merging each
/// with the headlines above it. Each pass touches a line once, and a line
/// that does not start with `#+` costs a glance.
#[derive(Debug, Default)]
pub(crate) struct IndexBuild {
    blocks_pass: bool,
    /// The line the pass resumes at.
    next: usize,
    /// The `#+begin_src` line of the block whose `#+end_src` the blocks
    /// pass is looking for.
    open: Option<usize>,
    named: NamedResults,
    index: Index,
    /// The headlines above [`walked`](Self::walked), outermost first.
    stack: Vec<Ancestor>,
    /// How far the headline walk has gone.
    walked: usize,
    /// The merge of each distinct `(header-args, header-args:<lang>)`
    /// inheritance onto babel's defaults: a file's blocks mostly share a
    /// few, and parsing them is most of what a merge costs.
    bases: HashMap<(String, String), Rc<HeaderArgs>>,
}

/// A headline above the line a read has reached.
#[derive(Debug)]
struct Ancestor {
    line: usize,
    level: usize,
    /// Its drawer's properties, once a block under it has needed them.
    drawer: Option<Rc<Vec<(String, String)>>>,
}

/// Whether `line` may be a `#+` keyword, from its first byte: one that is
/// ASCII, not whitespace and not `#` rules it out, which is almost every
/// line of prose. Exact, not a heuristic: such a line is its own
/// `trim_start`, and does not start `#+`. `trim_start` strips Unicode
/// `White_Space`, whose ASCII members are tab to carriage return and space.
fn may_be_keyword(line: &str) -> bool {
    match line.as_bytes().first() {
        Some(&b) => !b.is_ascii() || matches!(b, 0x09..=0x0D | b' ' | b'#'),
        None => false,
    }
}

/// What reading one block counts for against a step's budget, on top of
/// its lines: its header merge and hash are worth about this many lines'
/// glance.
pub(crate) const BLOCK_LINES: usize = 40;

impl Index {
    /// The block of `lang` whose body hashes to `body_hash` with its
    /// `#+begin_src` nearest `line`: the block a key saw there, wherever an
    /// edit since has moved it, as [`Parsed::find`] finds a result's block
    /// once its twins have changed.
    pub(crate) fn near(&self, line: u32, lang: &str, body_hash: u64) -> Option<&SrcBlock> {
        self.blocks
            .iter()
            .zip(&self.hashes)
            .filter(|(b, &h)| h == body_hash && b.lang == lang)
            .map(|(b, _)| b)
            .min_by_key(|b| b.begin_line.abs_diff(line))
    }
}

impl IndexBuild {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Read about `budget` more of `lines` — the same lines every step.
    /// `true` once the read is done.
    pub(crate) fn step(&mut self, lines: &[&str], budget: usize) -> bool {
        let budget = budget.max(1);
        if !self.blocks_pass {
            let end = self.next.saturating_add(budget).min(lines.len());
            for (i, line) in lines.iter().enumerate().take(end).skip(self.next) {
                self.keywords(i, line);
            }
            self.next = end;
            if end == lines.len() {
                self.blocks_pass = true;
                self.next = 0;
            }
            return false;
        }
        // A line at a time, so a step is bounded however the file is laid
        // out: the headline walk keeps pace with the scan, and the search
        // for a block's end goes on in the next step. Only reading a block
        // once its end is found is one piece, as long as the block.
        let mut spent = 0;
        while self.next < lines.len() && spent < budget {
            let i = self.next;
            self.next += 1;
            match self.open {
                None => {
                    spent += self.walk(lines, i + 1);
                    if may_be_keyword(lines[i]) && begin_src_header(lines[i]).is_some() {
                        self.open = Some(i);
                    }
                }
                Some(begin) => {
                    spent += 1;
                    if is_end_src(lines[i]) {
                        self.open = None;
                        let block = read_block(lines, begin, i, Some(&self.named));
                        spent += self.add(lines, block) + (i - begin) + BLOCK_LINES;
                    }
                }
            }
        }
        // A `#+begin_src` still open at the end has no `#+end_src`: it is
        // not a block.
        self.next >= lines.len()
    }

    /// Follow the headlines down to line `to`: the stack is then the
    /// headlines above it. How many lines that took.
    fn walk(&mut self, lines: &[&str], to: usize) -> usize {
        let from = self.walked;
        while self.walked < to {
            if let Some(level) = headline_level(lines[self.walked]) {
                while self.stack.last().is_some_and(|a| a.level >= level) {
                    self.stack.pop();
                }
                self.stack.push(Ancestor {
                    line: self.walked,
                    level,
                    drawer: None,
                });
            }
            self.walked += 1;
        }
        self.walked.saturating_sub(from)
    }

    /// The first pass's read of line `i`.
    fn keywords(&mut self, i: usize, line: &str) {
        if !may_be_keyword(line) || !line.trim_start().starts_with("#+") {
            return;
        }
        if let Some((hash, name)) = results_keyword(line) {
            if !name.is_empty() {
                self.named.entry(name).or_insert((i, hash));
            }
        } else if let Some(v) = keyword_value(line, "property") {
            self.index.file_props.push(property(v));
        } else if let Some(n) = keyword_value(line, "name") {
            if !self.index.name_lines.contains_key(n) {
                self.index.name_lines.insert(n.to_string(), i);
            }
        }
    }

    /// Index `block`, merging it with the headlines above it. Returns the
    /// lines the headline walk read.
    ///
    /// The headlines above a line are a stack: a headline pops every one at
    /// its level or deeper and goes on top. At a block's first line the
    /// stack is exactly the ancestors the walk up from it finds, outermost
    /// first, so the merge reads each ancestor's drawer once per headline
    /// however many blocks are under it.
    fn add(&mut self, lines: &[&str], block: SrcBlock) -> usize {
        // The walk has usually passed the block's first line already: the
        // lines from there to its `#+begin_src` are `#+` keywords, never
        // headlines, so the stack is the same either way.
        let walked = self.walk(lines, (block.first_line as usize).min(lines.len()));
        for Ancestor { line, drawer, .. } in &mut self.stack {
            if drawer.is_none() {
                let props = drawer_properties(lines, *line)
                    .into_iter()
                    .map(|(k, v)| (k, v.to_string()))
                    .collect();
                *drawer = Some(Rc::new(props));
            }
        }
        let levels = self
            .index
            .file_props
            .iter()
            .chain(
                self.stack
                    .iter()
                    .filter_map(|a| a.drawer.as_deref())
                    .flatten(),
            )
            .map(|(k, v)| (k.as_str(), v.as_str()));
        let key = inherited(levels, &block.lang);
        let base = match self.bases.get(&key) {
            Some(base) => Rc::clone(base),
            None => {
                let base = Rc::new(inherited_base(&key.0, &key.1));
                self.bases.insert(key, Rc::clone(&base));
                base
            }
        };
        let header = if block.header.is_empty() {
            base
        } else {
            let mut merged = HeaderArgs::clone(&base);
            merged.merge(&block.header);
            Rc::new(merged)
        };
        let index = &mut self.index;
        let at = index.blocks.len();
        let hash = fnv(&block.body);
        let rank = match &block.name {
            Some(n) => {
                if !index.by_name.contains_key(n) {
                    index.by_name.insert(n.clone(), at);
                }
                0
            }
            None => {
                let twins = index.twins.entry((block.lang.clone(), hash)).or_default();
                twins.push(at);
                twins.len() - 1
            }
        };
        index.ranks.push(rank as u32);
        index.headers.push(header);
        index.hashes.push(hash);
        index.blocks.push(block);
        walked
    }

    /// What the read found. Only meaningful once [`step`](Self::step) has
    /// said it is done.
    pub(crate) fn finish(self) -> Index {
        self.index
    }
}

/// A document read for planning: its lines and the [`Index`] of them.
pub(crate) struct Parsed<'a> {
    /// The buffer, one entry per line.
    pub(crate) lines: &'a [&'a str],
    index: Cow<'a, Index>,
}

impl<'a> std::ops::Deref for Parsed<'a> {
    type Target = Index;

    fn deref(&self) -> &Index {
        &self.index
    }
}

impl<'a> Parsed<'a> {
    /// Read `lines` in one go. Linear in the file.
    pub(crate) fn new(lines: &'a [&'a str]) -> Self {
        let mut build = IndexBuild::new();
        while !build.step(lines, usize::MAX) {}
        Parsed {
            lines,
            index: Cow::Owned(build.finish()),
        }
    }

    /// `lines` with the index an [`IndexBuild`] made of them.
    pub(crate) fn over(lines: &'a [&'a str], index: &'a Index) -> Self {
        Parsed {
            lines,
            index: Cow::Borrowed(index),
        }
    }

    /// Where `block` is in [`blocks`](Index::blocks), when it is one of them.
    fn index_of(&self, block: &SrcBlock) -> Option<usize> {
        self.blocks
            .binary_search_by_key(&block.begin_line, |b| b.begin_line)
            .ok()
    }

    /// The block whose `#+begin_src` is on `line`, as the read found it.
    pub(crate) fn block_at(&self, line: u32) -> Option<&SrcBlock> {
        self.blocks
            .binary_search_by_key(&line, |b| b.begin_line)
            .ok()
            .map(|i| &self.blocks[i])
    }

    /// The header arguments `block` runs with, in babel's order, later
    /// winning: babel's defaults → `#+PROPERTY: header-args` →
    /// `header-args:<lang>` (each inherited down the headlines above the
    /// block, org's property rule) → the block's own `#+HEADER:` lines and
    /// `#+begin_src` line (design §5.1).
    pub(crate) fn header(&self, block: &SrcBlock) -> Cow<'_, HeaderArgs> {
        match self.index_of(block) {
            Some(i) => Cow::Borrowed(&*self.headers[i]),
            None => Cow::Owned(effective_in(&self.file_props, self.lines, block)),
        }
    }

    /// The block named `name`, the first when two share it.
    pub(crate) fn named(&self, name: &str) -> Option<&SrcBlock> {
        self.by_name.get(name).map(|&i| &self.blocks[i])
    }

    /// The `#+NAME: name` line, whatever it names.
    pub(crate) fn name_line(&self, name: &str) -> Option<usize> {
        self.name_lines.get(name).copied()
    }

    /// The key of `block`, one of these blocks.
    pub(crate) fn key(&self, block: &SrcBlock) -> BlockKey {
        if let Some(n) = &block.name {
            return BlockKey::Named(n.clone());
        }
        let at = self.index_of(block);
        let body_hash = at.map_or_else(|| fnv(&block.body), |i| self.hashes[i]);
        let twins = self
            .twins
            .get(&(block.lang.clone(), body_hash))
            .map_or(&[][..], Vec::as_slice);
        // A block from elsewhere (not one of these) is looked for.
        let ordinal = at.map_or_else(
            || {
                twins
                    .iter()
                    .position(|&i| self.blocks[i].begin_line == block.begin_line)
                    .unwrap_or(0) as u32
            },
            |i| self.ranks[i],
        );
        BlockKey::Anonymous {
            lang: block.lang.clone(),
            body_hash,
            ordinal,
            twins: twins.len() as u32,
            line: block.begin_line,
        }
    }

    /// The block `key` names in these lines, or `None` when it is gone or
    /// its body changed — never a guess (design §5.3).
    pub(crate) fn find(&self, key: &BlockKey) -> Option<&SrcBlock> {
        match key {
            BlockKey::Named(n) => self.named(n),
            BlockKey::Anonymous {
                lang,
                body_hash,
                ordinal,
                twins: was,
                line,
            } => {
                let found = self.twins.get(&(lang.clone(), *body_hash))?;
                let pick = if found.len() as u32 == *was {
                    found.get(*ordinal as usize).copied()
                } else {
                    found
                        .iter()
                        .copied()
                        .min_by_key(|&i| self.blocks[i].begin_line.abs_diff(*line))
                };
                pick.map(|i| &self.blocks[i])
            }
        }
    }
}

#[cfg(test)]
mod tests {

    /// A multibyte character where a longer keyword's colon would be. Every
    /// `#+` line is read for `property`, `name` and `header`.
    #[test]
    fn a_non_ascii_keyword_line_is_read_not_split() {
        for line in [
            "#+TITLE: Écrire",
            "#+NAMÉ: x",
            "#+name:é",
            "  #+TITLE:Über",
            "#+É",
        ] {
            for keyword in ["property", "name", "header", "headers", "tblfm"] {
                let _ = keyword_value(line, keyword);
            }
        }
        assert_eq!(keyword_value("#+NAME: Écrire", "name"), Some("Écrire"));
        assert_eq!(keyword_value("#+name:é", "name"), Some("é"));
        let doc = "#+TITLE: Écrire\n#+begin_src sh\necho hi\n#+end_src\n";
        let lines: Vec<&str> = doc.lines().collect();
        let block = src_blocks(&lines).remove(0);
        assert!(effective_header_args(&lines, &block)
            .get("session")
            .is_some());
    }

    use super::*;

    /// A line the key saw is found where text typed since moved it: the
    /// copy nearest where it was, or none once it is gone.
    #[test]
    fn a_line_is_found_nearest_where_it_was() {
        let lines = ["a", "* H", "b", "c", "* H", "d"];
        assert_eq!(line_near(&lines, 1, "* H"), Some(1));
        assert_eq!(line_near(&lines, 3, "* H"), Some(4));
        assert_eq!(line_near(&lines, 2, "* H"), Some(1));
        assert_eq!(line_near(&lines, 40, "a"), Some(0));
        assert_eq!(line_near(&lines, 1, "* gone"), None);
    }

    fn bounds(text: &str, at: u32) -> Option<SrcBounds> {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let line = |n: u32| lines.get(n as usize).cloned();
        src_bounds_at(&line, lines.len() as u32, at)
    }

    const DOC: &str = "* H\n\
                       text\n\
                       #+begin_src sh :results output\n\
                       echo hi\n\
                       #+end_src\n\
                       after\n\
                       #+BEGIN_SRC Python\n\
                       print(1)\n\
                       #+END_SRC\n";

    #[test]
    fn every_line_of_a_block_is_in_it_and_nothing_around_it_is() {
        for at in 2..=4 {
            assert_eq!(
                bounds(DOC, at),
                Some(SrcBounds {
                    begin_line: 2,
                    end_line: 4,
                    lang: "sh".to_string()
                }),
                "line {at}"
            );
        }
        for at in [0, 1, 5] {
            assert_eq!(bounds(DOC, at), None, "line {at}");
        }
    }

    #[test]
    fn markers_are_case_insensitive_and_the_language_is_kept_as_written() {
        assert_eq!(bounds(DOC, 7).map(|b| b.lang), Some("Python".to_string()));
    }

    #[test]
    fn other_blocks_and_near_misses_are_not_src_blocks() {
        let text = "#+begin_quote\nq\n#+end_quote\n#+begin_srcx\nx\n#+end_src\n";
        for at in 0..6 {
            assert_eq!(bounds(text, at), None, "line {at}");
        }
    }

    #[test]
    fn an_unterminated_block_or_one_cut_by_a_headline_is_none() {
        assert_eq!(bounds("#+begin_src sh\necho\n", 1), None);
        assert_eq!(bounds("#+begin_src sh\necho\n* H\n#+end_src\n", 1), None);
        assert_eq!(bounds("#+begin_src sh\n* H\necho\n#+end_src\n", 2), None);
    }

    #[test]
    fn a_block_with_no_language_has_an_empty_one() {
        assert_eq!(
            bounds("#+begin_src\nx\n#+end_src\n", 1).map(|b| b.lang),
            Some(String::new())
        );
    }

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn a_block_reads_its_name_headers_body_and_results() {
        let text = "#+NAME: disk\n\
                    #+HEADER: :dir /tmp\n\
                    #+begin_src sh :results output\n\
                    ,* not a headline\n\
                    df -h .\n\
                    #+end_src\n\
                    \n\
                    #+RESULTS: disk\n\
                    : one\n\
                    : two\n\
                    after\n";
        let l = lines(text);
        let b = src_block_at(&l, 4).unwrap();
        assert_eq!(b.name.as_deref(), Some("disk"));
        assert_eq!(b.lang, "sh");
        assert_eq!((b.first_line, b.begin_line, b.end_line), (0, 2, 5));
        assert_eq!(b.body, "* not a headline\ndf -h .");
        assert_eq!(b.header.get("dir"), Some(&["/tmp".to_string()][..]));
        assert_eq!(b.header.results(), ["output"]);
        assert_eq!(
            b.results,
            Some(Results {
                keyword_line: 7,
                end_line: 9,
                hash: None
            })
        );
    }

    fn results_of(text: &str) -> Option<(u32, u32, Option<String>)> {
        let l = lines(text);
        src_blocks(&l)
            .into_iter()
            .next()?
            .results
            .map(|r| (r.keyword_line, r.end_line, r.hash))
    }

    #[test]
    fn every_result_shape_has_its_extent() {
        let block = "#+begin_src sh\nx\n#+end_src\n";
        let cases = [
            (": a\n:\n: b\nafter\n", 6),
            ("| a | b |\n|---+---|\n| 1 | 2 |\n#+TBLFM: $2=1\nafter\n", 7),
            (":RESULTS:\nanything\n* even this\n:END:\nafter\n", 7),
            ("#+begin_example\n* x\n#+end_example\nafter\n", 6),
            ("- one\n- two\nafter\n", 5),
            ("[[file:plot.png]]\nafter\n", 4),
            ("raw text\n", 3),
            ("", 3),
        ];
        for (after, end) in cases {
            let text = format!("{block}#+RESULTS:\n{after}");
            assert_eq!(results_of(&text), Some((3, end, None)), "{after:?}");
        }
    }

    #[test]
    fn an_emacs_cached_result_is_read_with_its_hash() {
        let text = "#+begin_src sh\nx\n#+end_src\n#+RESULTS[3f2a9c]:\n: 1\n";
        assert_eq!(results_of(text), Some((3, 4, Some("3f2a9c".to_string()))));
    }

    #[test]
    fn a_named_blocks_results_may_be_elsewhere_but_another_blocks_are_not_its() {
        let text = "#+NAME: a\n#+begin_src sh\nx\n#+end_src\n#+RESULTS: b\n: no\n\
                    text\n#+RESULTS: a\n: yes\n";
        assert_eq!(results_of(text), Some((7, 8, None)));
        let anon = "#+begin_src sh\nx\n#+end_src\n#+RESULTS: b\n: no\n";
        assert_eq!(results_of(anon), None);
    }

    #[test]
    fn the_merge_honours_babels_order() {
        let text = "#+PROPERTY: header-args :dir /file :results output\n\
                    #+PROPERTY: header-args:sh :session file-sh\n\
                    * One\n\
                    :PROPERTIES:\n\
                    :header-args: :dir /one :noweb yes\n\
                    :END:\n\
                    ** Two\n\
                    *** Three\n\
                    SCHEDULED: <2026-11-22>\n\
                    :PROPERTIES:\n\
                    :header-args+: :tangle out.sh\n\
                    :header-args:sh: :session three\n\
                    :END:\n\
                    #+begin_src sh :results table\n\
                    x\n\
                    #+end_src\n";
        let l = lines(text);
        let b = src_block_at(&l, 14).unwrap();
        let h = effective_header_args(&l, &b);
        // `* One`'s plain `header-args` REPLACES the file's (org's property
        // rule), so `/file` and `output` are gone; `*** Three`'s `+` adds.
        assert_eq!(h.get("dir"), Some(&["/one".to_string()][..]));
        assert_eq!(h.get("noweb"), Some(&["yes".to_string()][..]));
        assert_eq!(h.get("tangle"), Some(&["out.sh".to_string()][..]));
        assert_eq!(h.get("session"), Some(&["three".to_string()][..]));
        // The block's own word joins the default's group-wise.
        assert_eq!(h.results(), ["replace", "table"]);
    }

    #[test]
    fn a_sibling_headlines_drawer_is_not_inherited() {
        let text = "* A\n:PROPERTIES:\n:header-args: :dir /a\n:END:\n* B\n\
                    #+begin_src sh\nx\n#+end_src\n";
        let l = lines(text);
        let b = src_block_at(&l, 6).unwrap();
        assert_eq!(effective_header_args(&l, &b).get("dir"), None);
    }

    #[test]
    fn block_keys_round_trip_and_tell_identical_blocks_apart_by_line() {
        let text = "#+begin_src sh\necho\n#+end_src\nmid\n#+begin_src sh\necho\n#+end_src\n";
        let l = lines(text);
        let doc = Parsed::new(&l);
        let (a, b) = (doc.key(&doc.blocks[0]), doc.key(&doc.blocks[1]));
        assert_ne!(a, b);
        for key in [&a, &b, &BlockKey::Named("x:y".to_string())] {
            assert_eq!(BlockKey::decode(&key.encode()).as_ref(), Some(key));
        }
        let at =
            |lines: &[&str], key: &BlockKey| Parsed::new(lines).find(key).map(|b| b.begin_line);
        assert_eq!(at(&l, &a), Some(0));
        assert_eq!(at(&l, &b), Some(4));
        // Two lines inserted above: each still finds its own.
        let shifted = format!("new\nnew\n{text}");
        let l2 = lines(&shifted);
        assert_eq!(at(&l2, &a), Some(2));
        assert_eq!(at(&l2, &b), Some(6));
        // One twin's body changed: the count moved, so the line decides —
        // and the edited block is not a candidate at all.
        let edited = text.replacen("echo", "echo changed", 1);
        let l3 = lines(&edited);
        assert_eq!(at(&l3, &b), Some(4));
        let both = text.replace("echo", "other");
        assert_eq!(at(&lines(&both), &a), None);
    }

    /// A file shaped to catch a merge that reads the wrong drawers: blocks
    /// above the first headline, under siblings, under a deeper headline
    /// that closes before a shallower one, behind `#+NAME:` / `#+HEADER:`
    /// lines, and a `#+PROPERTY:` after them all (it still counts).
    const NESTED: &str = "#+begin_src sh\ntop\n#+end_src\n\
        * A\n:PROPERTIES:\n:header-args: :dir /a\n:END:\n\
        #+NAME: in-a\n#+HEADER: :results table\n#+begin_src sh\na\n#+end_src\n\
        ** A1\n:PROPERTIES:\n:header-args+: :noweb yes\n:END:\n\
        *** A1x\n#+begin_src python :session s\nx\n#+end_src\n\
        ** A2\n#+begin_src sh\na2\n#+end_src\n\
        * B\nSCHEDULED: <2026-11-22>\n:PROPERTIES:\n:header-args:sh: :session b\n:END:\n\
        **** deep\n#+begin_src sh\ndeep\n#+end_src\n\
        ** B1\n#+begin_src sh\nb1\n#+end_src\n\
        #+begin_src sh\nb1 again\n#+end_src\n\
        #+NAME: late\n#+begin_src sh\nl\n#+end_src\n\
        * C\n#+RESULTS: late\n: 1\n\
        #+PROPERTY: header-args :tangle yes\n";

    #[test]
    fn the_one_pass_merge_is_the_walk_up_from_each_block() {
        let l = lines(NESTED);
        let doc = Parsed::new(&l);
        assert_eq!(doc.blocks.len(), 8);
        for b in &doc.blocks {
            assert_eq!(
                *doc.header(b),
                effective_header_args(&l, b),
                "the block on line {}",
                b.begin_line
            );
        }
    }

    /// A read in steps is the read in one go, wherever a step stops: inside
    /// a block, between a headline and its drawer, before the `#+PROPERTY:`
    /// or the `#+RESULTS: late` a block needs.
    #[test]
    fn the_read_in_steps_is_the_read_in_one() {
        let doc = format!(
            "{NESTED}#+begin_src sh\ntwin\n#+end_src\n#+begin_src sh\ntwin\n#+end_src\n\
             #+begin_src sh\nnever closed\n"
        );
        let l = lines(&doc);
        let whole = Parsed::new(&l).index.into_owned();
        assert_eq!(whole.blocks.len(), 10);
        for budget in 0..=l.len() + 1 {
            let mut build = IndexBuild::new();
            let mut steps = 0;
            while !build.step(&l, budget) {
                steps += 1;
                assert!(steps <= 2 * l.len() + 2, "budget {budget} never finishes");
            }
            assert_eq!(build.finish(), whole, "budget {budget}");
        }
    }

    #[test]
    fn the_language_is_the_first_word_unless_an_argument() {
        for header in [
            "",
            " sh",
            " sh :x 1",
            "\tpython",
            " :results none",
            "  sh\t",
            " \u{a0}sh",
            " sh\u{a0}x",
            " ész",
            "\u{3000}",
            " :",
            " \x0bsh",
        ] {
            let by_words = header
                .split_whitespace()
                .next()
                .filter(|w| !w.starts_with(':'))
                .unwrap_or("");
            assert_eq!(lang_of(header), by_words, "{header:?}");
        }
    }

    #[test]
    fn the_byte_compare_is_eq_ignore_ascii_case() {
        let pattern = "#+_:abcdefghijklmnopqrstuvwxyz";
        for c in (0u8..128).map(char::from).chain(['é', 'Ä', 'ſ', 'K']) {
            for q in pattern.chars() {
                let (text, lower) = (c.to_string(), q.to_string());
                assert_eq!(
                    starts_with_ci(&text, &lower),
                    text.get(..1)
                        .is_some_and(|h| h.eq_ignore_ascii_case(&lower)),
                    "{c:?} against {q:?}"
                );
            }
        }
        for text in [
            "#+BEGIN_src sh",
            "#+Begin_Src",
            "#+begin_srcé",
            "#+begin_sr",
            "#+bégin_src",
            "#+RESULTS:",
            "#+results[ab]: x",
            "#+resultsé",
            "#+END_SRC",
            "#+end-src",
            "#+begın_src",
        ] {
            for marker in ["#+begin_src", "#+end_src", "#+results"] {
                assert_eq!(
                    starts_with_ci(text, marker),
                    text.get(..marker.len())
                        .is_some_and(|h| h.eq_ignore_ascii_case(marker)),
                    "{text:?} against {marker:?}"
                );
            }
        }
        assert!(starts_with_ci("#+BEGIN_src sh", "#+begin_src"));
        assert!(!starts_with_ci("#+begin", "#+begin_src"));
        assert!(!starts_with_ci("#+begin\x7fsrc", "#+begin_src"));
    }

    /// Every key the full read makes finds the same block by the light
    /// read, and so does each with its twin count stale (found by line),
    /// over names shared, twins, escapes, a result kept elsewhere and an
    /// unclosed block.
    #[test]
    fn finding_by_key_is_the_full_reads_find() {
        let doc = format!(
            "{NESTED}#+begin_src sh\ntwin\n#+end_src\n#+NAME: dup\n#+begin_src sh\nfirst\n\
             #+end_src\n#+begin_src sh\ntwin\n#+end_src\n#+name: dup\n#+BEGIN_SRC sh :x 1\n\
             ,* escaped\n#+END_SRC\n  #+begin_src python\n  twin\n  #+end_src\n#+begin_src sh\n,#+ unnamed\n#+end_src\n\u{3000}#+begin_src sh\nwide\n\u{a0}#+END_src\n\
             #+begin_src\u{a0}sh\nnbsp\n#+end_src\n\t#+begin_src sh :x\ntab\n #+end_src\n\
             #+begin_src sh\nnever closed\n"
        );
        let l = lines(&doc);
        let full = Parsed::new(&l);
        assert!(full.blocks.len() > 10);
        let mut keys: Vec<BlockKey> = Vec::new();
        for b in &full.blocks {
            let key = full.key(b);
            if let BlockKey::Anonymous {
                lang,
                body_hash,
                ordinal,
                twins,
                line,
            } = &key
            {
                for line in [*line, line + 1, line.saturating_sub(4), 0, 10_000] {
                    keys.push(BlockKey::Anonymous {
                        lang: lang.clone(),
                        body_hash: *body_hash,
                        ordinal: *ordinal,
                        twins: twins + 1,
                        line,
                    });
                }
            }
            keys.push(key);
        }
        keys.push(BlockKey::Named("nobody".into()));
        keys.push(BlockKey::Anonymous {
            lang: "sh".into(),
            body_hash: 1,
            ordinal: 0,
            twins: 1,
            line: 0,
        });
        let light = find_by_keys(&l, &keys);
        for (key, found) in keys.iter().zip(&light) {
            assert_eq!(found.as_ref(), full.find(key), "{}", key.encode());
            // Alone, as a result's write asks.
            let alone = find_by_keys(&l, std::slice::from_ref(key)).pop().flatten();
            assert_eq!(alone.as_ref(), full.find(key), "alone: {}", key.encode());
        }
    }

    #[test]
    fn the_results_index_finds_what_the_scan_finds() {
        let l = lines(NESTED);
        let doc = Parsed::new(&l);
        for b in &doc.blocks {
            assert_eq!(
                Some(b),
                src_block_at(&l, b.begin_line).as_ref(),
                "the block on line {}",
                b.begin_line
            );
        }
        let late = doc.named("late").unwrap();
        assert!(late.results.is_some(), "a result under another headline");
    }

    #[test]
    fn a_block_from_elsewhere_is_merged_by_the_walk() {
        let l = lines(NESTED);
        let doc = Parsed::new(&l);
        let mut stray = doc.blocks[3].clone();
        stray.begin_line += 1;
        assert_eq!(*doc.header(&stray), effective_header_args(&l, &stray));
    }

    /// What planning pays, over files of 50, 200 and 1,000 blocks: one
    /// parse, then each block's key, merge, noweb and `:var` — what a whole
    /// buffer run asks of every block. Linear means the per-block time stays
    /// flat as the file grows. `cargo test --release plan_timing --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "timing; run with --release --ignored --nocapture"]
    fn plan_timing() {
        for blocks in [50, 200, 1_000] {
            let mut text = String::from("#+PROPERTY: header-args :results output\n");
            for i in 0..blocks {
                if i % 10 == 0 {
                    text.push_str(&format!(
                        "* Section {i}\n:PROPERTIES:\n:header-args+: :dir /tmp\n:END:\n"
                    ));
                }
                text.push_str(&format!("prose before block {i}\nmore prose\n"));
                let var = if i > 0 {
                    format!(" :var x=b{}", i - 1)
                } else {
                    String::new()
                };
                text.push_str(&format!(
                    "#+NAME: b{i}\n#+begin_src sh :noweb yes{var}\necho {i}\n#+end_src\n\n#+RESULTS: b{i}\n: {i}\n\n"
                ));
            }
            let n = 20;
            let start = std::time::Instant::now();
            for _ in 0..n {
                let l: Vec<&str> = text.lines().collect();
                let doc = Parsed::new(&l);
                for b in &doc.blocks {
                    let header = doc.header(b);
                    std::hint::black_box(doc.key(b));
                    std::hint::black_box(
                        super::super::noweb::expand(&doc, b, super::super::noweb::Context::Run)
                            .unwrap(),
                    );
                    std::hint::black_box(super::super::vars::resolve(&doc, &header, &[]).unwrap());
                }
            }
            let per = start.elapsed() / n;
            println!(
                "{blocks} blocks, {} lines: plan {per:?}, {:?} per block",
                text.lines().count(),
                per / blocks
            );
        }
    }

    /// OB.5's measurement: `C-c C-c` reads the whole buffer and merges, so
    /// this is what one run pays before anything spawns. A 5 000-line file
    /// with the drawer six levels up — the far end of what a real org file
    /// nests. The crate is a cdylib, which `benches/` cannot link, so it is
    /// a timing test: `cargo test --release block_merge_timing -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "timing; run with --release --ignored --nocapture"]
    fn block_merge_timing() {
        let mut text = String::from("#+PROPERTY: header-args :results output\n");
        for level in 1..=6 {
            text.push_str(&format!("{} Level {level}\n", "*".repeat(level)));
            if level == 1 {
                text.push_str(":PROPERTIES:\n:header-args+: :dir /tmp\n:END:\n");
            }
            for i in 0..830 {
                text.push_str(&format!("prose line {i} at level {level}\n"));
            }
        }
        text.push_str("#+begin_src sh :results table\necho hi\n#+end_src\n");
        let at = text.lines().count() as u32 - 2;
        let n = 200;
        let start = std::time::Instant::now();
        for _ in 0..n {
            let l: Vec<&str> = text.lines().collect();
            let b = src_block_at(&l, at).unwrap();
            let h = effective_header_args(&l, &b);
            assert_eq!(h.get("dir"), Some(&["/tmp".to_string()][..]));
        }
        let per = start.elapsed() / n;
        println!(
            "{} lines: split + find + merge = {per:?} per run",
            text.lines().count()
        );
    }

    #[test]
    fn a_subtree_runs_to_the_next_headline_at_its_level() {
        let l = lines("pre\n* A\nx\n** A1\ny\n* B\nz\n");
        assert_eq!(subtree_at(&l, 0), None);
        assert_eq!(subtree_at(&l, 2), Some((1, 5)));
        assert_eq!(subtree_at(&l, 4), Some((3, 5)));
        assert_eq!(subtree_at(&l, 6), Some((5, 7)));
    }

    /// The search in steps finds what the search in one go does, from every
    /// line and at every step size.
    #[test]
    fn the_subtree_search_in_steps_is_the_search_in_one() {
        for text in ["pre\n* A\nx\n** A1\ny\n* B\nz\n", "", "* only", "a\nb\n"] {
            let l = lines(text);
            for at in 0..=l.len() as u32 + 1 {
                for budget in 1..=4 {
                    let mut search = SubtreeSearch::new(&l, at);
                    let found = loop {
                        if let Some(found) = search.step(&l, budget) {
                            break found;
                        }
                    };
                    assert_eq!(found, subtree_at(&l, at), "{text:?} at {at} by {budget}");
                }
            }
        }
        let l = lines("pre\n* A\nx\n** A1\ny\n* B\nz\n");
        assert_eq!(subtree_at(&l, 2), Some((1, 5)));
    }
}
