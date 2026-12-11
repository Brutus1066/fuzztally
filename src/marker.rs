//! Marker words: the upper-case names (default `TALLY`) that stand for a wordlist entry
//! anywhere in a request. Nothing here uses ffuf's `FUZZ` unless the user asks for it.

use std::fmt;

pub const DEFAULT_MARKER: &str = "TALLY";

/// A marker name must be upper case: A-Z, then A-Z, 0-9 or `_`.
pub fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('A'..='Z'))
        && chars.all(|c| matches!(c, 'A'..='Z' | '0'..='9' | '_'))
}

/// A wordlist argument: `file` (uses the default marker) or `file:NAME`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordlistSpec {
    pub path: String,
    pub name: String,
}

impl WordlistSpec {
    /// Splits on the last `:` only when what follows is a valid marker name, so
    /// Windows paths such as `C:\lists\a.txt` are left alone.
    pub fn parse(arg: &str, default_name: &str) -> WordlistSpec {
        if let Some((path, name)) = arg.rsplit_once(':')
            && !path.is_empty()
            && is_valid_name(name)
        {
            return WordlistSpec { path: path.to_string(), name: name.to_string() };
        }
        WordlistSpec { path: arg.to_string(), name: default_name.to_string() }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum MarkerError {
    InvalidName(String),
    DuplicateName(String),
    /// A wordlist is given for a name that appears nowhere in the request.
    NotInRequest(String),
}

impl fmt::Display for MarkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MarkerError::InvalidName(n) => write!(
                f,
                "marker name '{n}' is not valid: use upper case letters, digits and _, starting with a letter"
            ),
            MarkerError::DuplicateName(n) => write!(
                f,
                "two wordlists use the marker '{n}': give each one its own name, like -w a.txt:PATH -w b.txt:EXT"
            ),
            MarkerError::NotInRequest(n) => write!(
                f,
                "the marker '{n}' appears nowhere in the URL, headers, method or body, so the scan would send the same request every time"
            ),
        }
    }
}

impl std::error::Error for MarkerError {}

/// Checks names are valid and unique.
pub fn check_names(specs: &[WordlistSpec]) -> Result<(), MarkerError> {
    for (i, s) in specs.iter().enumerate() {
        if !is_valid_name(&s.name) {
            return Err(MarkerError::InvalidName(s.name.clone()));
        }
        if specs[..i].iter().any(|o| o.name == s.name) {
            return Err(MarkerError::DuplicateName(s.name.clone()));
        }
    }
    Ok(())
}

/// Replaces every marker in `text` in one left-to-right pass. A substituted word is never
/// scanned again, so a word that happens to equal another marker name stays as it is.
/// When names overlap (`PATH`, `PATHX`) the longest one wins.
pub fn substitute(text: &str, assignment: &[(&str, &str)]) -> String {
    let mut order: Vec<&(&str, &str)> = assignment.iter().collect();
    order.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'outer: while i < text.len() {
        let rest = &text[i..];
        for (name, word) in &order {
            if rest.starts_with(name) {
                out.push_str(word);
                i += name.len();
                continue 'outer;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// True if `name` occurs in `text`.
pub fn contains(text: &str, name: &str) -> bool {
    text.contains(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names() {
        assert!(is_valid_name("TALLY"));
        assert!(is_valid_name("PATH2"));
        assert!(is_valid_name("MY_EXT"));
        assert!(!is_valid_name("tally"));
        assert!(!is_valid_name("2PATH"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name("A-B"));
    }

    #[test]
    fn parse_spec() {
        let s = WordlistSpec::parse("words.txt", "TALLY");
        assert_eq!((s.path.as_str(), s.name.as_str()), ("words.txt", "TALLY"));
        let s = WordlistSpec::parse("words.txt:PATH", "TALLY");
        assert_eq!((s.path.as_str(), s.name.as_str()), ("words.txt", "PATH"));
    }

    #[test]
    fn windows_paths_are_not_split() {
        let s = WordlistSpec::parse(r"C:\lists\a.txt", "TALLY");
        assert_eq!((s.path.as_str(), s.name.as_str()), (r"C:\lists\a.txt", "TALLY"));
        let s = WordlistSpec::parse(r"C:\lists\a.txt:EXT", "TALLY");
        assert_eq!((s.path.as_str(), s.name.as_str()), (r"C:\lists\a.txt", "EXT"));
        // a bare drive letter followed by a path: 'C' is not split off as a name
        let s = WordlistSpec::parse(r"D:", "TALLY");
        assert_eq!(s.path, "D:");
    }

    #[test]
    fn duplicate_and_invalid() {
        let a = WordlistSpec::parse("a:PATH", "TALLY");
        let b = WordlistSpec::parse("b:PATH", "TALLY");
        assert_eq!(check_names(&[a, b]), Err(MarkerError::DuplicateName("PATH".into())));
        let c = WordlistSpec { path: "c".into(), name: "bad".into() };
        assert_eq!(check_names(&[c]), Err(MarkerError::InvalidName("bad".into())));
    }

    #[test]
    fn substitutes_in_one_pass() {
        let out = substitute("/PATH.EXT", &[("PATH", "EXT"), ("EXT", "php")]);
        // the word "EXT" put in for PATH is not replaced again
        assert_eq!(out, "/EXT.php");
    }

    #[test]
    fn longest_name_wins() {
        let out = substitute("/PATHX/PATH", &[("PATH", "a"), ("PATHX", "b")]);
        assert_eq!(out, "/b/a");
    }

    #[test]
    fn keeps_non_ascii() {
        assert_eq!(substitute("é/TALLY/ü", &[("TALLY", "x")]), "é/x/ü");
    }
}
