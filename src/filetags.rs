//! A file's own tags: the `#+filetags:` line above the first headline.
//!
//! Design: `docs/dev/architecture/org-properties.md` §4 in the lattice tree.
//!
//! Above the first headline the entry is the file, so the tags are the file's.
//! Org keeps them on one keyword line, and every reader here — the agenda's
//! tag inheritance, the roam index — reads that line, so it is what
//! `:org-set-tags` writes there.
//!
//! The preamble is read through a line accessor and only as far as the first
//! headline: it is a handful of lines, and the file below it is not consulted.

/// What setting the file's tags comes to, as an edit over lines.
///
/// `text` is a whole line with no trailing newline, as
/// [`crate::properties::PropertyEdit`] has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FiletagsEdit {
    /// Insert `text` before line `at`.
    Insert { at: u32, text: String },
    /// Replace line `at` with `text`.
    Replace { at: u32, text: String },
    /// Remove line `at`: the tags were cleared.
    Delete { at: u32 },
    /// Nothing to do: no tags asked for, and none there.
    Unchanged,
}

/// The keyword, if `text` is a `#+filetags:` line: `(keyword, value)` with
/// the keyword as written, so an edit keeps its case.
fn filetags_line(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("#+")?;
    let (name, value) = rest.split_once(':')?;
    name.eq_ignore_ascii_case("filetags")
        .then(|| (&text[..2 + name.len() + 1], value))
}

/// Is `text` a keyword line (`#+title:`), as opposed to a block (`#+begin_src`)?
fn is_keyword(text: &str) -> bool {
    text.strip_prefix("#+")
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(name, _)| !name.is_empty() && !name.contains(char::is_whitespace))
}

fn is_headline(text: &str) -> bool {
    let stars = text.chars().take_while(|&c| c == '*').count();
    stars > 0 && text[stars..].starts_with(' ')
}

/// The line of the file's `#+filetags:`, before the first headline.
fn find(line: &dyn Fn(u32) -> Option<String>) -> Option<(u32, String)> {
    let mut n = 0;
    while let Some(text) = line(n) {
        if is_headline(&text) {
            return None;
        }
        if filetags_line(&text).is_some() {
            return Some((n, text));
        }
        n += 1;
    }
    None
}

/// The file's tags as the `:a:b:` string a prompt is pre-filled with.
pub fn current(line: &dyn Fn(u32) -> Option<String>) -> String {
    find(line)
        .and_then(|(_, text)| filetags_line(&text).map(|(_, v)| normalise(v)))
        .unwrap_or_default()
}

/// Typed tags in any of the spellings a tags prompt takes — `:a:b:`, `a b`,
/// `a:b` — as org writes them, `:a:b:`. Empty for no tags.
fn normalise(tags: &str) -> String {
    let split: Vec<&str> = tags
        .split(|c: char| c == ':' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .collect();
    if split.is_empty() {
        String::new()
    } else {
        format!(":{}:", split.join(":"))
    }
}

/// Where a new `#+filetags:` goes: after the file's leading keywords, the
/// file's own drawer included, so it joins `#+title:` rather than landing
/// above it. At the top when the file opens with neither.
fn insertion_line(line: &dyn Fn(u32) -> Option<String>) -> u32 {
    let mut n = 0;
    // The file's drawer, which org-roam puts first.
    if line(0).is_some_and(|t| t.trim().eq_ignore_ascii_case(":properties:")) {
        let mut end = 1;
        loop {
            match line(end) {
                Some(t) if t.trim().eq_ignore_ascii_case(":end:") => {
                    n = end + 1;
                    break;
                }
                // An unclosed drawer: do not guess where it ends.
                Some(t) if is_headline(&t) => return 0,
                None => return 0,
                Some(_) => end += 1,
            }
        }
    }
    while line(n).is_some_and(|t| is_keyword(&t)) {
        n += 1;
    }
    n
}

/// The edit that makes the file's tags `tags`.
///
/// An existing line is rewritten in place, its keyword's case kept. Without
/// one, a line is added after the leading keywords. Clearing the tags removes
/// the line rather than leaving an empty keyword behind.
pub fn set(line: &dyn Fn(u32) -> Option<String>, tags: &str) -> FiletagsEdit {
    let tags = normalise(tags);
    match (find(line), tags.is_empty()) {
        (Some((at, _)), true) => FiletagsEdit::Delete { at },
        (Some((at, text)), false) => {
            let keyword = filetags_line(&text)
                .map(|(k, _)| k)
                .unwrap_or("#+filetags:");
            FiletagsEdit::Replace {
                at,
                text: format!("{keyword} {tags}"),
            }
        }
        (None, true) => FiletagsEdit::Unchanged,
        (None, false) => FiletagsEdit::Insert {
            at: insertion_line(line),
            text: format!("#+filetags: {tags}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> impl Fn(u32) -> Option<String> + '_ {
        let owned: Vec<String> = text.lines().map(str::to_string).collect();
        move |n: u32| owned.get(n as usize).cloned()
    }

    const NOTE: &str =
        ":PROPERTIES:\n:ID: X\n:END:\n#+title: Note\n#+FILETAGS: :old:\n\nbody\n* Heading\n";

    #[test]
    fn an_existing_line_is_rewritten_keeping_its_case() {
        assert_eq!(
            set(&lines(NOTE), "health  work"),
            FiletagsEdit::Replace {
                at: 4,
                text: "#+FILETAGS: :health:work:".to_string()
            }
        );
        assert_eq!(current(&lines(NOTE)), ":old:");
    }

    #[test]
    fn clearing_the_tags_removes_the_line() {
        assert_eq!(set(&lines(NOTE), ""), FiletagsEdit::Delete { at: 4 });
        assert_eq!(set(&lines("#+title: x\n"), " "), FiletagsEdit::Unchanged);
    }

    /// After the drawer and the keywords: beside `#+title:`, not above it.
    #[test]
    fn a_new_line_follows_the_leading_keywords() {
        let l = lines(":PROPERTIES:\n:ID: X\n:END:\n#+title: Note\n#+date: today\n\nbody\n");
        assert_eq!(
            set(&l, ":a:"),
            FiletagsEdit::Insert {
                at: 5,
                text: "#+filetags: :a:".to_string()
            }
        );
        assert!(matches!(
            set(&lines("body\n"), "a"),
            FiletagsEdit::Insert { at: 0, .. }
        ));
    }

    /// A `#+filetags:` below the first headline is a headline's body text,
    /// not the file's tags; and a block is not a keyword line to skip past.
    #[test]
    fn only_the_preamble_counts() {
        let l = lines("#+title: x\n* H\n#+filetags: :no:\n");
        assert_eq!(current(&l), "");
        assert!(matches!(set(&l, "a"), FiletagsEdit::Insert { at: 1, .. }));
        let l = lines("#+begin_src sh\necho\n#+end_src\n");
        assert!(matches!(set(&l, "a"), FiletagsEdit::Insert { at: 0, .. }));
    }
}
