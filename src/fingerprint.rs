//! What a response looks like, reduced to the parts that tell pages apart.

use crate::normalize::{cut_forms, normalize};
use regex::Regex;
use std::sync::LazyLock;

static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());

/// A response as the engine sees it.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub location: Option<String>,
    pub body: String,
    /// Body length in bytes as received (capped at the read limit).
    pub raw_len: usize,
    /// Milliseconds from sending the request to the end of the body. Not part of the
    /// fingerprint: it is shown and can be filtered on.
    pub elapsed_ms: u64,
    /// Headers that say something about the server. Not part of the fingerprint.
    pub meta: crate::insight::Meta,
    /// Set when the body is a file that lists the names of other files, read from its bytes
    /// as they came. Not part of the fingerprint.
    pub leftover: Option<crate::leftover::Leftover>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub status: u16,
    /// Media type only, lower case, without parameters.
    pub content_type: String,
    /// Normalised like the redirect: for telling pages apart, not for showing.
    pub title: Option<String>,
    /// Redirect target, normalised (the words replaced).
    pub redirect: Option<String>,
    pub len: usize,
    pub words: usize,
    pub lines: usize,
    pub simhash: u64,
    /// Of the whole normalised body: equal only for the same page.
    pub digest: u64,
}

/// The page's title as it was sent, on one line and at most 200 characters.
pub fn title_of(html: &str) -> Option<String> {
    let c = TITLE.captures(html)?;
    Some(c[1].split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect())
}

impl Fingerprint {
    /// The body as it is compared.
    pub fn text(r: &Response, words: &[&str]) -> String {
        let cut = cut_forms(&r.body, words);
        let all: Vec<&str> = words.iter().copied().chain(cut.iter().map(String::as_str)).collect();
        normalize(&r.body, &all)
    }

    pub fn of(r: &Response, words: &[&str]) -> Fingerprint {
        let norm = Fingerprint::text(r, words);
        Fingerprint {
            status: r.status,
            content_type: r.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase(),
            title: title_of(&norm),
            redirect: r.location.as_deref().map(|l| normalize(l, words)),
            len: norm.len(),
            words: norm.split_whitespace().count(),
            lines: norm.lines().count(),
            simhash: simhash(&norm),
            digest: fnv1a(&norm),
        }
    }
}

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// SimHash over lower-cased words and word pairs. Similar texts give hashes a few bits apart.
pub fn simhash(text: &str) -> u64 {
    let toks: Vec<String> = text.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(|t| t.to_lowercase()).collect();
    if toks.is_empty() {
        return 0;
    }
    let mut acc = [0i64; 64];
    let mut add = |f: &str| {
        let h = fnv1a(f);
        for (i, a) in acc.iter_mut().enumerate() {
            if h >> i & 1 == 1 { *a += 1 } else { *a -= 1 }
        }
    };
    for t in &toks {
        add(t);
    }
    for p in toks.windows(2) {
        add(&format!("{} {}", p[0], p[1]));
    }
    acc.iter().enumerate().fold(0u64, |h, (i, &a)| if a > 0 { h | 1 << i } else { h })
}

pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, body: &str) -> Response {
        Response {
            status,
            content_type: "text/html; charset=utf-8".into(),
            location: None,
            body: body.into(),
            raw_len: body.len(),
            elapsed_ms: 0,
            meta: Default::default(),
            leftover: None,
        }
    }

    #[test]
    fn fields() {
        let f = Fingerprint::of(&resp(200, "<html><TITLE>\n Admin   login </TITLE>\nhello world\n"), &[]);
        assert_eq!(f.content_type, "text/html");
        assert_eq!(f.title.as_deref(), Some("Admin login"));
        assert_eq!(f.lines, 3);
    }

    #[test]
    fn same_text_same_hash_different_text_far() {
        let a = simhash("the page you asked for was not found on this server");
        let b = simhash("the page you asked for was not found on this server");
        let c = simhash("welcome to the admin control panel please sign in");
        assert_eq!(a, b);
        assert!(distance(a, c) > 12, "{}", distance(a, c));
    }

    #[test]
    fn small_edit_is_close() {
        let a = simhash("one two three four five six seven eight nine ten eleven twelve thirteen fourteen");
        let b = simhash("one two three four five six seven eight nine ten eleven twelve thirteen fifteen");
        assert!(distance(a, b) <= 12, "{}", distance(a, b));
    }

    #[test]
    fn redirect_with_word_normalised() {
        let mut r = resp(301, "");
        r.location = Some("/backup/".into());
        let f1 = Fingerprint::of(&r, &["backup"]);
        r.location = Some("/zzqq81/".into());
        let f2 = Fingerprint::of(&r, &["zzqq81"]);
        assert_eq!(f1.redirect, f2.redirect);
    }
}
