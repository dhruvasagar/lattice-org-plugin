//! The tags `:org-set-tags` offers for completion.
//!
//! Design: `docs/dev/architecture/org-properties.md` §3 in the lattice tree.
//!
//! Org's order: a file's own `#+TAGS:` lines are its vocabulary, and the
//! global one (`org.tag-alist`, org's `org-tag-alist`) applies only to a file
//! with none. A `#+TAGS:` line with nothing after it is still a declaration:
//! it is how a file says it has no predefined tags. The tags the file already
//! uses are offered after the vocabulary, as org's own completion does, so a
//! tag typed once is offered the next time without being declared.
//!
//! Both are written in `#+TAGS:` syntax, so an emacs line pasted into the
//! option means what it meant: `{ }` and `[ ]` group markers, a fast key in
//! parentheses (`@home(h)`), `\n` line breaks and a group tag's `:` separator
//! are layout, and only the names are tags. Exclusive groups and fast keys
//! are read past, not acted on: the prompt types tags, it does not select
//! them a key at a time.

/// The tag names a `#+TAGS:` value declares, in order, each once.
pub fn parse(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in value.split_whitespace() {
        let token = token.trim_matches(|c| matches!(c, '{' | '}' | '[' | ']'));
        if token.is_empty() || token == ":" || token == "\\n" {
            continue;
        }
        let name = match token.find('(') {
            Some(at) if at > 0 && token.ends_with(')') => &token[..at],
            _ => token,
        };
        if !out.iter().any(|t| t == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// The value of a `#+TAGS:` line, if `text` is one. `#+FILETAGS:` is not:
/// those are the file's own tags, not its vocabulary.
fn tags_keyword(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix("#+")?;
    let (name, value) = rest.split_once(':')?;
    name.eq_ignore_ascii_case("tags").then_some(value)
}

/// The file's own vocabulary, or `None` when it declares none.
///
/// Every `#+TAGS:` line counts, wherever it is, as in-buffer settings do in
/// org; several lines add up.
pub fn declared(line: &dyn Fn(u32) -> Option<String>) -> Option<Vec<String>> {
    let mut found = false;
    let mut out: Vec<String> = Vec::new();
    let mut n = 0;
    while let Some(text) = line(n) {
        if let Some(value) = tags_keyword(&text) {
            found = true;
            for tag in parse(value) {
                if !out.contains(&tag) {
                    out.push(tag);
                }
            }
        }
        n += 1;
    }
    found.then_some(out)
}

/// The tags the file already uses: its `#+FILETAGS:` and every headline's.
pub fn used(line: &dyn Fn(u32) -> Option<String>, keywords: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |tag: &str| {
        if !tag.is_empty() && !out.iter().any(|t| t == tag) {
            out.push(tag.to_string());
        }
    };
    for tag in crate::filetags::current(line).split(':') {
        add(tag);
    }
    let mut n = 0;
    while let Some(text) = line(n) {
        if text.starts_with('*') {
            if let Some(h) = crate::todo::parse(&text, keywords) {
                for tag in h.tags {
                    add(tag);
                }
            }
        }
        n += 1;
    }
    out
}

/// What the prompt completes from: the vocabulary — the file's, or else
/// `alist`'s — then the used tags it does not already hold.
pub fn candidates(
    declared: Option<Vec<String>>,
    alist: &[String],
    used: Vec<String>,
) -> Vec<String> {
    let mut out = declared.unwrap_or_else(|| alist.iter().flat_map(|line| parse(line)).collect());
    let mut seen = std::collections::HashSet::new();
    out.retain(|t| seen.insert(t.clone()));
    for tag in used {
        if seen.insert(tag.clone()) {
            out.push(tag);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> impl Fn(u32) -> Option<String> + '_ {
        move |n| text.lines().nth(n as usize).map(str::to_string)
    }

    fn kws() -> Vec<String> {
        vec!["TODO".to_string(), "DONE".to_string()]
    }

    /// The user's emacs `org-tag-alist`, as `#+TAGS:` writes it: the group
    /// markers and fast keys are layout, the names are the tags.
    #[test]
    fn groups_and_fast_keys_are_read_past() {
        assert_eq!(
            parse(
                "{ @errand(e) @office(o) } WAITING(w) health(h) \\n [ GTD : Control Persp ] crypt"
            ),
            vec!["@errand", "@office", "WAITING", "health", "GTD", "Control", "Persp", "crypt"],
        );
        assert_eq!(
            parse("{@home(H)}"),
            vec!["@home"],
            "markers against the name"
        );
        assert_eq!(parse("a a b"), vec!["a", "b"], "each once");
    }

    /// Only `#+TAGS:`, in any case and anywhere in the file; several add up.
    #[test]
    fn the_file_declares_its_vocabulary_on_tags_lines() {
        let text =
            "#+title: T\n#+FILETAGS: :own:\n#+tags: seed draft\n* A\n#+TAGS: evergreen seed\n";
        assert_eq!(
            declared(&lines(text)),
            Some(vec![
                "seed".to_string(),
                "draft".to_string(),
                "evergreen".to_string()
            ]),
        );
        assert_eq!(declared(&lines("#+FILETAGS: :own:\n* A\n")), None);
    }

    /// An empty `#+TAGS:` is a declaration of no vocabulary, not the absence
    /// of one: the global list must not come back.
    #[test]
    fn an_empty_tags_line_turns_the_global_list_off() {
        let file = declared(&lines("#+TAGS:\n* A :mine:\n"));
        assert_eq!(file, Some(Vec::new()));
        assert_eq!(
            candidates(file, &["health work".to_string()], vec!["mine".to_string()]),
            vec!["mine"],
        );
    }

    #[test]
    fn the_used_tags_are_the_files_and_every_headlines() {
        let text =
            "#+FILETAGS: :project:\n* TODO One :work:health:\n** Two :work:\nbody :not:a:tag:\n";
        assert_eq!(
            used(&lines(text), &kws()),
            vec!["project", "work", "health"]
        );
    }

    /// The vocabulary first, from the file when it has one and the option
    /// otherwise, then what the file uses that the vocabulary lacks.
    #[test]
    fn candidates_are_the_vocabulary_then_the_rest_of_the_used() {
        let alist = vec!["{ @home(h) @work(w) }".to_string(), "health(e)".to_string()];
        assert_eq!(
            candidates(None, &alist, vec!["health".to_string(), "misc".to_string()]),
            vec!["@home", "@work", "health", "misc"],
        );
        assert_eq!(
            candidates(
                Some(vec!["seed".to_string()]),
                &alist,
                vec!["misc".to_string()]
            ),
            vec!["seed", "misc"],
            "a file's own vocabulary replaces the option's",
        );
    }
}
