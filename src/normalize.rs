//! Body normalisation, so that responses that only differ in noise compare as equal.
//!
//! Removed or replaced, in this order:
//! 1. the words that were put into the request (raw, URL-encoded, HTML-escaped);
//! 2. UUIDs;
//! 3. long tokens that mix letters and digits (CSRF values, base64, session ids);
//! 4. hex runs of 8+ characters that contain a digit (request ids);
//! 5. every run of digits (timestamps, dates, counters) becomes `0`.

use regex::Regex;
use std::sync::LazyLock;

const WORD: &str = "\u{0}w";

static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}").unwrap()
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_=-]{16,}").unwrap());
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{8,}\b").unwrap());
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").unwrap());

fn has_digit(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
}

fn has_alpha(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_alphabetic())
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// Replaces `form` with the placeholder, but only where it stands alone: an edge of `form`
/// that is a letter or digit must not touch another letter or digit. So "js" is removed
/// from "/api/js" but not from "jsonp", and "a" is not removed from inside "page".
fn replace_bounded(s: &str, form: &str) -> String {
    let first_w = form.chars().next().is_some_and(is_word_char);
    let last_w = form.chars().last().is_some_and(is_word_char);
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(pos) = s[i..].find(form) {
        let start = i + pos;
        let end = start + form.len();
        let before_ok = !first_w || !s[..start].chars().last().is_some_and(is_word_char);
        let after_ok = !last_w || !s[end..].chars().next().is_some_and(is_word_char);
        if before_ok && after_ok {
            out.push_str(&s[i..start]);
            out.push_str(WORD);
            i = end;
        } else {
            let step = s[start..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&s[i..start + step]);
            i = start + step;
        }
    }
    out.push_str(&s[i..]);
    out
}

/// `strip` holds what was sent: put the longest first (full URL, then path, then the words)
/// so a reflected path is removed whole before its parts are looked at.
pub fn normalize(text: &str, strip: &[&str]) -> String {
    let mut forms: Vec<String> = Vec::new();
    for w in strip {
        if w.is_empty() {
            continue;
        }
        for f in [w.to_string(), url_encode(w), html_escape(w)] {
            if !forms.contains(&f) {
                forms.push(f);
            }
        }
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let mut s = text.to_string();
    for f in &forms {
        s = replace_bounded(&s, f);
    }
    let s = UUID.replace_all(&s, "\u{0}u");
    let s = TOKEN.replace_all(&s, |c: &regex::Captures| {
        let m = &c[0];
        if has_digit(m) && has_alpha(m) { "\u{0}t".to_string() } else { m.to_string() }
    });
    let s = HEX.replace_all(&s, |c: &regex::Captures| {
        let m = &c[0];
        if has_digit(m) { "\u{0}h".to_string() } else { m.to_string() }
    });
    DIGITS.replace_all(&s, "0").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_reflected_word_in_all_forms() {
        let a = normalize("no 'x y<z' here, x%20y%3Cz, x y&lt;z", &["x y<z"]);
        assert!(!a.contains("x y"), "{a:?}");
    }

    #[test]
    fn timestamps_and_ids_compare_equal() {
        let a = normalize("at 1765411200 id 9f8e7d6c5b4a token abc123DEF456ghi789", &[]);
        let b = normalize("at 1765411299 id 0a1b2c3d4e5f token zzz999YYY888xxx777", &[]);
        assert_eq!(a, b);
    }

    #[test]
    fn uuids_and_dates() {
        let a = normalize("2026-12-11 550e8400-e29b-41d4-a716-446655440000", &[]);
        let b = normalize("2027-01-02 123e4567-e89b-12d3-a456-426614174000", &[]);
        assert_eq!(a, b);
    }

    #[test]
    fn plain_words_survive() {
        assert_eq!(normalize("Admin login page", &[]), "Admin login page");
        // long letter-only words and letter-only hex-looking words are kept
        assert_eq!(normalize("internationalization facade", &[]), "internationalization facade");
    }

    #[test]
    fn short_words_removed_only_when_standing_alone() {
        assert_eq!(normalize("page a, jsonp js", &["a", "js"]), "page \u{0}w, jsonp \u{0}w");
    }

    #[test]
    fn reflected_path_removed_whole() {
        // the word "api" also appears in the folder name; removing the path first keeps
        // the real word and a random probe word equal after normalising
        let real = normalize(r#"{"path":"/api/api"}"#, &["/api/api", "api"]);
        let probe = normalize(r#"{"path":"/api/kq81jzz0"}"#, &["/api/kq81jzz0", "kq81jzz0"]);
        assert_eq!(real, probe);
    }

    #[test]
    fn non_ascii_text_is_safe() {
        assert_eq!(normalize("é js ü", &["js"]), "é \u{0}w ü");
        assert_eq!(normalize("éjs", &["js"]), "éjs");
    }

    #[test]
    fn soft_404_pages_match_after_normalising() {
        let a = normalize("Sorry, 'kq81jzz0' not found. Generated at 1765411200 (token 18a3f0c9b2e7d4)", &["kq81jzz0"]);
        let b = normalize("Sorry, 'mmz02bq4lp' not found. Generated at 1765411201 (token 18a3f0d12f9e55)", &["mmz02bq4lp"]);
        assert_eq!(a, b);
    }
}
