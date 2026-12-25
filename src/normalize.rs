//! Body normalisation, so that responses that only differ in noise compare as equal.
//!
//! Removed or replaced, in this order:
//! 1. the words that were put into the request (raw, URL-encoded, HTML-escaped);
//! 2. UUIDs;
//! 3. long tokens that mix letters and digits, or change case again and again (CSRF values,
//!    base64, session ids);
//! 4. hex runs of 8+ characters that contain a digit (request ids);
//! 5. every run of digits (timestamps, dates, counters) becomes `0`.

use regex::Regex;
use std::sync::LazyLock;

const WORD: &str = "\u{0}w";

/// Normalised text for people: the placeholders written out.
pub fn readable(s: &str) -> String {
    [(WORD, "[word]"), ("\u{0}u", "[id]"), ("\u{0}t", "[id]"), ("\u{0}h", "[id]")]
        .iter()
        .fold(s.to_string(), |s, (from, to)| s.replace(from, to))
}

static UUID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}").unwrap());
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_=-]{16,}").unwrap());
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{8,}\b").unwrap());
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").unwrap());

fn has_digit(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
}

fn has_alpha(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_alphabetic())
}

/// Three or more capitals right behind a small letter, as in `kQzRtLmvWpHs`: by chance, a
/// random token has no digit in it now and then.
fn changes_case(s: &str) -> bool {
    s.as_bytes().windows(2).filter(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase()).count() >= 3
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
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// `%XX` escapes read back; `None` if there are none, or the result is not text.
fn url_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16)).map(|d| d as u8);
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push(hi << 4 | lo);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|d| d != s)
}

/// The ways a page may show a word that was sent: as it is, decoded, escaped, as a value in
/// another address (`?next=%2Fadmin`), or with spaces for its dashes and dots. ASCII letters
/// are compared without regard to case, so only other letters need their cases listed.
fn shown_as(w: &str) -> Vec<String> {
    let mut v = Vec::new();
    for w in [Some(w.to_string()), url_decode(w)].into_iter().flatten() {
        let mut cases = vec![w.clone()];
        if !w.is_ascii() {
            cases.extend([w.to_lowercase(), w.to_uppercase(), capital(&w)]);
        }
        for w in cases {
            let value = url_encode(&w).replace('/', "%2F");
            v.extend([url_encode(&w), value.replace("%20", "+"), value, html_escape(&w), w]);
        }
        let spaced = w.replace(['-', '_', '.', '/', '+'], " ");
        let spaced = spaced.trim();
        if spaced.contains(' ') && !w.contains("://") {
            v.push(spaced.to_string());
        }
    }
    v
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// `text` ends with a character that touches a word: a letter or digit, but not one that
/// is the end of an escape such as `%2F`.
fn touches(text: &str) -> bool {
    let b = text.as_bytes();
    let escape = b.len() >= 3 && b[b.len() - 3] == b'%' && b[b.len() - 2..].iter().all(u8::is_ascii_hexdigit);
    !escape && text.chars().last().is_some_and(is_word_char)
}

/// Replaces `form` with the placeholder, but only where it stands alone: an edge of `form`
/// that is a letter or digit must not touch another letter or digit. So "js" is removed
/// from "/api/js" but not from "jsonp", and "a" is not removed from inside "page".
/// Capitals do not matter: sites show a word in small letters, in capitals or as a title.
/// The names of HTML tags stay: `HEAD` is not shown by `<head>`.
/// `low` is `s` and `form` the text to find, both with ASCII letters in lower case, which
/// keeps every character in its place.
fn replace_bounded(s: &str, low: &str, form: &str) -> String {
    let first_w = form.chars().next().is_some_and(is_word_char);
    let last_w = form.chars().last().is_some_and(is_word_char);
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(pos) = low[i..].find(form) {
        let start = i + pos;
        let end = start + form.len();
        let before_ok = !first_w || !touches(&s[..start]);
        let after_ok = !last_w || !s[end..].chars().next().is_some_and(is_word_char);
        let tag = s[..start].ends_with('<') || s[..start].ends_with("</");
        if before_ok && after_ok && !tag {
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

/// The start of a sent text that a page shows cut short: `performance-da...` for
/// `performance-dashboard`. Not-found pages do this to long words, and what is left must be
/// cut out too, or every long word would seem to have a page of its own. Dots right behind
/// the piece show that it was cut; without them it has to be long.
pub fn cut_forms(text: &str, strip: &[&str]) -> Vec<String> {
    const DOTS: &[&str] = &["...", "\u{2026}", "&hellip;", "&#8230;"];
    const WITH_DOTS: usize = 4;
    const WITHOUT: usize = 16;
    /// Places looked at in one page, so that a page full of dots costs little.
    const MAX_PLACES: usize = 200;
    // the longest start of `w` that `end` ends with
    let start_at = |w: &str, end: &str, least: usize| {
        w.char_indices().map(|(i, _)| i).rev().find(|&i| i >= least && end.ends_with(&w[..i])).map(|i| w[..i].to_string())
    };
    let mut out = Vec::new();
    for dots in DOTS {
        for (at, _) in text.match_indices(dots).take(MAX_PLACES) {
            for w in strip {
                if let Some(piece) = start_at(w, &text[..at], WITH_DOTS) {
                    out.push(piece + dots);
                }
            }
        }
    }
    for w in strip.iter().filter(|w| w.len() > WITHOUT) {
        let Some(first) = w.get(..WITHOUT) else { continue };
        for (at, _) in text.match_indices(first).take(MAX_PLACES) {
            let same = w.char_indices().zip(text[at..].chars()).take_while(|((_, a), b)| a == b).last();
            let end = same.map_or(0, |((i, c), _)| i + c.len_utf8());
            if end < w.len() && !text[at + end..].chars().next().is_some_and(is_word_char) {
                out.push(w[..end].to_string());
            }
        }
    }
    out.sort_unstable();
    out.dedup();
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
        for f in shown_as(w) {
            let f = f.to_ascii_lowercase();
            if !forms.contains(&f) {
                forms.push(f);
            }
        }
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let mut s = text.to_string();
    let mut low = s.to_ascii_lowercase();
    for f in &forms {
        if low.contains(f.as_str()) {
            s = replace_bounded(&s, &low, f);
            low = s.to_ascii_lowercase();
        }
    }
    let s = UUID.replace_all(&s, "\u{0}u");
    let s = TOKEN.replace_all(&s, |c: &regex::Captures| {
        let m = &c[0];
        if (has_digit(m) && has_alpha(m)) || changes_case(m) { "\u{0}t".to_string() } else { m.to_string() }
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
    fn the_names_of_tags_are_not_the_word() {
        let page = "<head><title>Head</title></head>";
        assert_eq!(normalize(page, &["HEAD"]), "<head><title>\u{0}w</title></head>");
    }

    #[test]
    fn a_token_without_a_digit_is_still_a_token() {
        let next = |state: &str| normalize(&format!("/auth?rd=x&state={state}"), &[]);
        assert_eq!(next("kQzRtLmvWpHsaYbTcNde"), next("k3zRtLmvWpHsaYbTcNd9"));
        assert_eq!(normalize("internationalization-settings", &[]), "internationalization-settings");
        assert_eq!(normalize("ApplicationSettings", &[]), "ApplicationSettings");
    }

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
    fn words_a_page_cuts_short() {
        let page = |w: &str| format!("<title>{}... missing</title>nothing at /cut/{}\u{2026}", &w[..10], &w[..6]);
        let norm = |w: &str| {
            let path = format!("/cut/{w}");
            let sent = [path.as_str(), w];
            let cut = cut_forms(&page(w), &sent);
            let all: Vec<&str> = sent.into_iter().chain(cut.iter().map(String::as_str)).collect();
            normalize(&page(w), &all)
        };
        assert_eq!(norm("performance-dashboard"), norm("q8x7k2m1p0a9b8c7d6e5f"));
        // cut with no sign of it: only a long piece counts
        assert_eq!(cut_forms("no administration-pan here", &["administration-panel"]), ["administration-pan"]);
        assert!(cut_forms("the performance page", &["performance-dashboard"]).is_empty());
        // the start of a longer word is not a cut
        assert!(cut_forms("internationalizations", &["internationalization-x"]).is_empty());
        assert!(cut_forms("wait... and see", &["admin"]).is_empty());
    }

    #[test]
    fn soft_404_pages_match_after_normalising() {
        let a = normalize("Sorry, 'kq81jzz0' not found. Generated at 1765411200 (token 18a3f0c9b2e7d4)", &["kq81jzz0"]);
        let b = normalize("Sorry, 'mmz02bq4lp' not found. Generated at 1765411201 (token 18a3f0d12f9e55)", &["mmz02bq4lp"]);
        assert_eq!(a, b);
    }
}
