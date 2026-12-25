//! Random words that look like the real ones, and what to cut out of a reply before two
//! replies are compared.

use crate::fingerprint::Response;
use crate::request::Request;

/// Calibration is learned per shape of the word that goes into the probe marker.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ShapeKey {
    /// What stays in front of the random part (see [`front`]). Empty in calibration, where
    /// a list with many folders would cost too many probes; set when a hit is checked.
    pub(super) front: String,
    pub(super) ext: Option<String>,
    pub(super) slash: bool,
    /// The word is a number. A site that takes only numbers refuses anything else, which
    /// says nothing about the numbers it does not know.
    pub(super) number: bool,
    /// For the other markers: the real word index when its list is small, else random.
    pub(super) fixed: Vec<Option<usize>>,
}

/// The part of a word that says where the page is: its folders, and the dot of a hidden
/// file. `api/users` has `api/`, `x/.env` has `x/.`, and `admin/` has nothing.
pub(super) fn front(w: &str) -> &str {
    let path = &w[..w.find(['?', '#']).unwrap_or(w.len())];
    let folders = path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
    let dot = usize::from(path[folders..].starts_with('.') && !path[folders..].starts_with(".."));
    &w[..folders + dot]
}

/// (extension, trailing slash, length of the base word)
pub(super) fn word_shape(w: &str) -> (Option<String>, bool, usize) {
    let w = &w[..w.find('?').unwrap_or(w.len())];
    let slash = w.ends_with('/');
    let core = w.trim_end_matches('/');
    let ext = core.rsplit_once('.').and_then(|(base, e)| {
        (!base.is_empty() && (1..=10).contains(&e.len()) && e.trim_end_matches('~').bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| e.to_string())
    });
    let base_len = match &ext {
        Some(e) => core.len() - e.len() - 1,
        None => core.len(),
    };
    (ext, slash, base_len)
}

/// True for `42`, `42/` and `42.json`.
pub(super) fn is_number(w: &str) -> bool {
    let base = w.get(..word_shape(w).2).unwrap_or("");
    !base.is_empty() && base.bytes().all(|b| b.is_ascii_digit())
}

/// A number no site is likely to know, of 7 to 9 digits so that it fits where numbers are
/// kept in 32 bits.
pub(super) fn random_number(ext: Option<&str>, slash: bool, len: usize) -> String {
    let digits = len.clamp(7, 9) as u32;
    let n = fastrand::u32(10u32.pow(digits - 1)..10u32.pow(digits));
    format!("{n}{}{}", ext.map_or(String::new(), |e| format!(".{e}")), if slash { "/" } else { "" })
}

/// True if two replies differ only in pieces of the `words` that were sent, which the page
/// shows in a way that was not cut out.
pub(super) fn only_the_word_differs<'a>(a: &str, b: &str, words: impl Iterator<Item = &'a String>) -> bool {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let words: Vec<String> = words.map(|w| plain(w)).collect();
    let mut count = std::collections::HashMap::<String, i64>::new();
    for (text, step) in [(a, 1), (b, -1)] {
        for t in text.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()) {
            *count.entry(plain(t)).or_default() += step;
        }
    }
    // a word shown in another way is there on both sides; text that only one side has is not it
    let (more, less) = (count.values().any(|n| *n > 0), count.values().any(|n| *n < 0));
    more == less && count.iter().filter(|(_, n)| **n != 0).all(|(t, _)| t == "w" || words.iter().any(|w| w.contains(t.as_str())))
}

pub(super) fn random_word(ext: Option<&str>, slash: bool, len: usize) -> String {
    let mut w: String = (0..len)
        .map(|_| {
            let i = fastrand::usize(..36);
            if i < 26 { (b'a' + i as u8) as char } else { (b'0' + (i - 26) as u8) as char }
        })
        .collect();
    if let Some(e) = ext {
        w.push('.');
        w.push_str(e);
    }
    if slash {
        w.push('/');
    }
    w
}

/// What to strip from a reply before comparing: the full URL, its path with and without
/// the query, then the words themselves.
pub(super) fn strip_list(req: &Request, words: &[String]) -> Vec<String> {
    let mut v = vec![req.url.clone()];
    if let Some((_, rest)) = req.url.split_once("://")
        && let Some(slash) = rest.find('/')
    {
        let pq = &rest[slash..];
        v.push(pq.to_string());
        if let Some((p, _)) = pq.split_once('?') {
            v.push(p.to_string());
        }
    }
    // The host name, whole: a page often repeats it, and with --vhost it ends in the same
    // domain for every word, so a word such as `test` for `test.site.test` must be cut out
    // together with the name, not on its own in both places.
    if let Some((_, rest)) = req.url.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
        v.push(authority.to_string());
        if let Some((host, port)) = authority.rsplit_once(':')
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            v.push(host.to_string());
        }
    }
    for w in words {
        v.push(w.clone());
        // a page may name only the last part of `api/users`
        let last = &w[front(w).len()..];
        if last.len() < w.len() && !last.is_empty() {
            v.push(last.to_string());
        }
        // or leave out the last slash and the extension: `config` for `api/config.php`
        for part in [last.trim_end_matches('/'), stem(last)] {
            if !part.is_empty() && !v.iter().any(|x| x == part) {
                v.push(part.to_string());
            }
        }
    }
    // or show `Copy%20of%20a.php` as `Copy of a.php`
    for i in 0..v.len() {
        if v[i].contains('%') {
            let plain = String::from_utf8_lossy(&crate::prepare::percent_decoded(&v[i])).into_owned();
            if !v.contains(&plain) {
                v.push(plain);
            }
        }
    }
    v
}

/// The last part of a word without its extension and slash.
fn stem(last: &str) -> &str {
    let core = last.trim_end_matches('/');
    match word_shape(last).0 {
        Some(ext) => &core[..core.len() - ext.len() - 1],
        None => core,
    }
}

/// The reply to random `probe` words as it would read for `words`: each random word that
/// the reply shows is replaced by the word in the same place, also where the page shows it
/// in capitals or with a capital first letter. Random words are lower-case letters and
/// digits (with the word's extension or slash), so no other text of the reply can change.
pub(super) fn with_words(r: &Response, probe: &[String], words: &[String]) -> Response {
    fn capital(s: &str) -> String {
        let mut c = s.chars();
        c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
    }
    let mut out = r.clone();
    for (p, w) in probe.iter().zip(words) {
        if p == w {
            continue;
        }
        // the whole word, then its last part where that stands alone, then without extension
        let (last_p, last_w) = (&p[front(p).len()..], &w[front(w).len()..]);
        for (p, w) in [(p.as_str(), w.as_str()), (last_p, last_w), (stem(last_p), stem(last_w))] {
            for (from, to) in [(p.to_string(), w.to_string()), (p.to_uppercase(), w.to_uppercase()), (capital(p), capital(w))] {
                out.body = out.body.replace(&from, &to);
                out.location = out.location.map(|l| l.replace(&from, &to));
            }
        }
    }
    out
}

pub(super) fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_words_puts_the_word_where_the_random_word_was() {
        let r = Response {
            status: 404,
            content_type: "text/html".into(),
            location: Some("/login?next=/q7x2k9a1b0".into()),
            body: "q7x2k9a1b0, Q7x2k9a1b0, Q7X2K9A1B0, q7x2k9a1b0q7x2k9a1b0 and page".into(),
            raw_len: 0,
            elapsed_ms: 0,
            meta: Default::default(),
            leftover: None,
        };
        let out = with_words(&r, &["q7x2k9a1b0".into(), "same".into()], &["server".into(), "same".into()]);
        assert_eq!(out.body, "server, Server, SERVER, serverserver and page");
        assert_eq!(out.location.as_deref(), Some("/login?next=/server"));
    }

    #[test]
    fn strip_list_has_url_path_and_words() {
        let r = Request { method: "GET".into(), url: "https://h.test/api/js?x=1".into(), headers: vec![], body: None };
        assert_eq!(strip_list(&r, &["js".into()]), vec!["https://h.test/api/js?x=1", "/api/js?x=1", "/api/js", "h.test", "js"]);
    }

    #[test]
    fn shapes() {
        assert_eq!(word_shape("admin"), (None, false, 5));
        assert_eq!(word_shape("config.php"), (Some("php".into()), false, 6));
        assert_eq!(word_shape("backup/"), (None, true, 6));
        assert_eq!(word_shape(".htaccess"), (None, false, 9));
        assert_eq!(word_shape("a.verylongext"), (None, false, 13));
        assert_eq!(word_shape("Old.PHP"), (Some("PHP".into()), false, 3));
    }

    #[test]
    fn fronts() {
        for (word, want) in [
            ("admin", ""),
            ("admin/", ""),
            ("api/users", "api/"),
            ("api/v1/users/", "api/v1/"),
            ("/admin", "/"),
            (".env", "."),
            ("x/.git/", "x/."),
            ("../etc", "../"),
            ("..", ""),
            ("page?next=a/b", ""),
            ("", ""),
        ] {
            assert_eq!(front(word), want, "{word}");
        }
    }

    #[test]
    fn the_last_part_of_a_word_is_cut_out_on_its_own_too() {
        let r = Request { method: "GET".into(), url: "http://h/api/js".into(), headers: vec![], body: None };
        assert_eq!(strip_list(&r, &["api/js".into()])[3..], ["api/js", "js"]);
    }

    #[test]
    fn random_word_shape() {
        let w = random_word(Some("bak"), true, 8);
        assert_eq!(w.len(), 8 + 4 + 1);
        assert!(w.ends_with(".bak/"));
        assert_eq!(word_shape(&w), (Some("bak".into()), true, 8));
    }
}
