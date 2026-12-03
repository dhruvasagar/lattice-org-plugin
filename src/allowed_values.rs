//! A property's allowed values: org's `NAME_ALL`.
//!
//! Design: `docs/dev/architecture/org-properties.md` §2 in the lattice tree.
//!
//! This module is the parsing and the stepping. Which declaration applies —
//! entry, ancestors, file drawer, `#+PROPERTY:`, `org.global-properties`, in
//! that order — is decided by the caller, which holds the document; each
//! source hands this module the text after `NAME_ALL`.

/// A property's allowed values, in declaration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    pub values: Vec<String>,
    /// `:ETC` was among them: a value outside the set is also accepted.
    pub etc: bool,
}

impl Allowed {
    /// The values in `spec`, split as org splits them. `None` when nothing is
    /// left once `:ETC` is taken out: there is no set to restrict to or step
    /// through.
    pub fn parse(spec: &str) -> Option<Allowed> {
        let mut etc = false;
        let values: Vec<String> = split_values(spec)
            .into_iter()
            .filter(|v| {
                let is_etc = v == ":ETC";
                etc |= is_etc;
                !is_etc
            })
            .collect();
        (!values.is_empty()).then_some(Allowed { values, etc })
    }

    /// Whether `value` may be written. Empty is always allowed: it is how a
    /// value is cleared.
    pub fn admits(&self, value: &str) -> bool {
        self.etc || value.is_empty() || self.values.iter().any(|v| v == value)
    }

    /// The value after `current`, or before it stepping back, wrapping at the
    /// ends as org does. An unset value, or one outside the set, steps to the
    /// first value in the direction of travel.
    pub fn step(&self, current: Option<&str>, forward: bool) -> &str {
        let n = self.values.len();
        let at = current.and_then(|c| self.values.iter().position(|v| v == c));
        let next = match (at, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        &self.values[next]
    }
}

/// One `[[org.property-value-notes]]` entry: what a value of a property
/// means, shown beside it when the value is chosen.
///
/// Not org's: org has no annotation for allowed values. It never changes what
/// is allowed or written — a note for a value outside the set is not shown,
/// because the set alone decides the rows.
#[derive(Debug, Clone, PartialEq, Eq, lattice_plugin_sdk::ConfigShape)]
pub struct ValueNote {
    /// The property, as in its `NAME_ALL` — `EVIDENCE`.
    pub property: String,
    /// One of its allowed values — `consensus`.
    pub value: String,
    /// What the value means.
    pub note: String,
}

/// The declared shape of `org.property-value-notes`.
pub type DeclaredNotes = Vec<ValueNote>;

/// The note for `value` of property `key`. The property compares without
/// case, as property names do; the value exactly, as values do.
pub fn note_for<'a>(notes: &'a [ValueNote], key: &str, value: &str) -> Option<&'a str> {
    notes
        .iter()
        .find(|n| n.property.eq_ignore_ascii_case(key) && n.value == value)
        .map(|n| n.note.as_str())
}

/// Values separated by whitespace, with `"double quotes"` around one that
/// contains spaces — org's `org-split-string` plus its quote handling.
pub fn split_values(spec: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut chars = spec.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut value = String::new();
        if c == '"' {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                value.push(c);
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                value.push(c);
                chars.next();
            }
        }
        values.push(value);
    }
    values
}

/// The allowed-values text in a `NAME_ALL rest` declaration — an element of
/// `org.global-properties`, or a `#+PROPERTY:` line after its keyword — when
/// it declares `key`'s. Names compare without case, as org's do.
pub fn spec_for<'a>(declaration: &'a str, key: &str) -> Option<&'a str> {
    let declaration = declaration.trim_start();
    let (name, rest) = declaration
        .split_once(char::is_whitespace)
        .unwrap_or((declaration, ""));
    let base = name
        .strip_suffix("_ALL")
        .or_else(|| name.strip_suffix("_all"))?;
    base.eq_ignore_ascii_case(key).then_some(rest)
}

/// [`spec_for`] on a `#+PROPERTY:` line.
pub fn keyword_spec<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix("#+")?;
    let (name, value) = rest.split_once(':')?;
    if !name.eq_ignore_ascii_case("property") {
        return None;
    }
    spec_for(value, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_split_on_whitespace_and_keep_quoted_spaces() {
        assert_eq!(
            split_values(r#"seed  draft "in review" done"#),
            vec!["seed", "draft", "in review", "done"]
        );
        assert!(split_values("   ").is_empty());
    }

    #[test]
    fn etc_opens_the_set_and_is_not_a_value() {
        let a = Allowed::parse("low high :ETC").unwrap();
        assert_eq!(a.values, vec!["low", "high"]);
        assert!(a.etc && a.admits("medium"));
        let a = Allowed::parse("low high").unwrap();
        assert!(!a.admits("medium") && a.admits("low") && a.admits(""));
        assert_eq!(Allowed::parse(":ETC"), None, "no values, no set");
    }

    #[test]
    fn stepping_wraps_and_starts_from_the_end_it_travels_from() {
        let a = Allowed::parse("seed draft evergreen").unwrap();
        assert_eq!(a.step(Some("seed"), true), "draft");
        assert_eq!(a.step(Some("evergreen"), true), "seed");
        assert_eq!(a.step(Some("seed"), false), "evergreen");
        assert_eq!(a.step(None, true), "seed");
        assert_eq!(a.step(Some("other"), false), "evergreen");
    }

    #[test]
    fn a_note_is_found_by_property_without_case_and_value_exactly() {
        let notes = vec![ValueNote {
            property: "EVIDENCE".to_string(),
            value: "weak".to_string(),
            note: "few studies".to_string(),
        }];
        assert_eq!(note_for(&notes, "evidence", "weak"), Some("few studies"));
        assert_eq!(note_for(&notes, "EVIDENCE", "Weak"), None);
        assert_eq!(note_for(&notes, "STATUS", "weak"), None);
    }

    #[test]
    fn declarations_name_their_property() {
        assert_eq!(
            spec_for("STATUS_ALL seed draft", "status"),
            Some("seed draft")
        );
        assert_eq!(spec_for("STATUS_ALL seed", "EVIDENCE"), None);
        assert_eq!(spec_for("STATUS seed", "STATUS"), None, "not an _ALL");
        assert_eq!(
            keyword_spec("#+property: Status_ALL a b", "STATUS"),
            Some("a b")
        );
        assert_eq!(keyword_spec("#+title: STATUS_ALL a", "STATUS"), None);
    }
}
