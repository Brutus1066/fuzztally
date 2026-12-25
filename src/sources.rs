//! Paths from outside the site: a web archive (`--archive`) and a list the user has
//! (`--url-list`). Both only suggest names. Each one is asked for and checked like a word
//! of the wordlist, so a page that is long gone is not reported.

use crate::engine::{Options, build_client, describe};
use reqwest::Url;

pub const ARCHIVE: &str = "https://web.archive.org";
/// Lines asked of the archive.
const ARCHIVE_LINES: usize = 20_000;
const ARCHIVE_BYTES: usize = 8 << 20;
/// Tries when the archive says it is offline (503), which it often is for some seconds.
const ARCHIVE_TRIES: u32 = 3;

/// The paths of a list, moved onto the site that is scanned.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Paths {
    pub urls: Vec<String>,
    /// How many entries belong to another host.
    pub elsewhere: usize,
    /// How many entries are no web address.
    pub unreadable: usize,
}

/// `example.com` and `www.example.com` count as the same host here: lists mix them.
fn bare(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// Turns full URLs and paths into URLs on the site of `target`. The scheme and port of an
/// entry do not matter; a query string is dropped, since what is looked for are pages.
pub fn onto(target: &str, entries: impl IntoIterator<Item = String>) -> Paths {
    let mut out = Paths::default();
    let Ok(site) = Url::parse(target) else { return out };
    let mut seen = std::collections::HashSet::new();
    for e in entries {
        let Ok(url) = (if e.starts_with('/') && !e.starts_with("//") { site.join(&e) } else { Url::parse(&e) }) else {
            out.unreadable += 1;
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            out.unreadable += 1;
            continue;
        }
        if url.host_str().map(bare) != site.host_str().map(bare) {
            out.elsewhere += 1;
            continue;
        }
        let mut on_site = site.clone();
        on_site.set_path(url.path());
        on_site.set_query(None);
        on_site.set_fragment(None);
        if url.path() != "/" && seen.insert(url.path().to_string()) {
            out.urls.push(on_site.to_string());
        }
    }
    out
}

/// The URLs in a file: a HAR recording from a browser or proxy, an OpenAPI or Swagger
/// description (its GET endpoints), or text with one URL or path on each line.
pub fn read_list(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('{')
        && let Ok(doc) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(entries) = doc["log"]["entries"].as_array()
    {
        return entries.iter().filter_map(|e| e["request"]["url"].as_str()).map(str::to_string).collect();
    }
    let api = crate::insight::api_endpoints_up_to(text, usize::MAX);
    if !api.is_empty() {
        return api.iter().filter(|e| e.method == "GET").map(|e| crate::insight::filled(&e.path)).collect();
    }
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        // `mailto:x` and the like
        .filter(|l| l.contains("://") || !l.split('/').next().unwrap_or("").contains(':'))
        // `/path`, a URL, or a path without its slash
        .map(|l| if l.starts_with('/') || l.contains("://") { l.to_string() } else { format!("/{l}") })
        .collect()
}

/// True for a name that means something on the public internet. Any other name is private
/// to somebody's network, and no archive has seen it.
fn is_public_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    let last = host.rsplit('.').next().unwrap_or("");
    host.contains('.')
        && host.parse::<std::net::Ipv4Addr>().is_err()
        && !host.starts_with('[')
        && !["local", "localhost", "internal", "intranet", "lan", "home", "corp", "test", "invalid", "example", "arpa", "onion"]
            .contains(&last)
}

/// Asks a web archive which URLs it has seen on the host of `target`. Only the host name is
/// sent: none of the scan's headers or cookies.
pub fn archive(target: &str, server: &str, opts: &Options) -> Result<Paths, String> {
    let site = Url::parse(target).map_err(|e| e.to_string())?;
    let host = site.host_str().unwrap_or("");
    let public_archive = Url::parse(server).is_ok_and(|s| s.host_str().is_some_and(|h| h.trim_end_matches('.').ends_with("archive.org")));
    if public_archive && !is_public_name(host) {
        return Err(format!("'{host}' is not a public host name, so it was not sent"));
    }
    let url = Url::parse_with_params(
        &format!("{}/cdx/search/cdx", server.trim_end_matches('/')),
        [
            ("url", host),
            ("matchType", "host"),
            ("collapse", "urlkey"),
            ("fl", "original"),
            ("filter", "statuscode:200"),
            ("limit", &ARCHIVE_LINES.to_string()),
        ],
    )
    .map_err(|e| format!("--archive-server '{server}': {e}"))?;
    // the archive is slow: its own limit is a minute. Its certificate is checked even with -k
    let opts =
        Options { insecure: false, follow_redirects: true, connect_to: None, timeout: std::time::Duration::from_secs(90), ..opts.clone() };
    let client = build_client(&opts, opts.proxy.as_deref())?;
    let text = crate::engine::runtime()?.block_on(async {
        let mut tries = 0;
        let mut resp = loop {
            let resp = client.get(url.clone()).send().await.map_err(|e| describe(&e))?;
            tries += 1;
            match resp.status().as_u16() {
                200 => break resp,
                503 if tries < ARCHIVE_TRIES => tokio::time::sleep(std::time::Duration::from_secs(2 * u64::from(tries))).await,
                status @ (429 | 500..=599) => return Err(format!("the archive is busy, HTTP {status}; try again later")),
                status => return Err(format!("HTTP {status}")),
            }
        };
        let mut body = Vec::new();
        while body.len() < ARCHIVE_BYTES
            && let Some(chunk) = resp.chunk().await.map_err(|e| describe(&e))?
        {
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    })?;
    Ok(onto(target, text.lines().map(str::to_string)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str) -> Vec<String> {
        onto("https://h.test:8443/app/TALLY", read_list(text)).urls
    }

    #[test]
    fn text_lists() {
        let text = "# notes\nhttp://h.test:80/a/b?x=1#y\n/c d\nplain/page\nhttps://www.h.test/a/b\nhttps://other.test/z\nmailto:x@h.test\nhttps://h.test/\n";
        assert_eq!(list(text), ["https://h.test:8443/a/b", "https://h.test:8443/c%20d", "https://h.test:8443/plain/page"]);
        assert_eq!(onto("https://h.test/TALLY", read_list(text)).elsewhere, 1);
    }

    #[test]
    fn recordings_and_api_descriptions() {
        let har = r#"{"log":{"version":"1.2","entries":[{"request":{"method":"GET","url":"https://h.test/api/me"}},{"request":{"method":"GET","url":"https://cdn.test/x.js"}}]}}"#;
        assert_eq!(list(har), ["https://h.test:8443/api/me"]);
        let api = r#"{"openapi":"3.0.0","servers":[{"url":"/v1"}],"paths":{"/items/{id}":{"get":{},"delete":{}},"/purge":{"post":{}}}}"#;
        assert_eq!(list(api), ["https://h.test:8443/v1/items/1"]);
    }

    #[test]
    fn only_public_names_are_sent_to_the_archive() {
        for h in ["localhost", "10.0.0.1", "[::1]", "wiki.corp", "app.internal", "h.test", "intranet"] {
            assert!(!is_public_name(h), "{h}");
        }
        assert!(is_public_name("www.example.com"));
        let e = archive("http://127.0.0.1:1/TALLY", ARCHIVE, &Options::default()).unwrap_err();
        assert!(e.contains("was not sent"), "{e}");
    }

    #[test]
    fn hidden_names_are_private_in_every_spelling() {
        assert!(!is_public_name("wiki.corp."));
        assert!(!is_public_name("localhost."));
        assert!(is_public_name("www.example.com."));
        // nothing leaves this machine even when it fails: the proxy is not there
        let opts = Options { proxy: Some("http://127.0.0.1:1".into()), ..Options::default() };
        for server in ["https://web.archive.org/", "https://WEB.archive.org", "http://web.archive.org"] {
            let e = archive("http://wiki.corp/TALLY", server, &opts).unwrap_err();
            assert!(e.contains("was not sent"), "{server}: {e}");
        }
    }

    #[test]
    fn a_utf_16_list_of_urls() {
        let bytes: Vec<u8> = "\u{feff}https://h.test/a\r\n/b\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(list(&crate::wordlist::decode(&bytes)), ["https://h.test:8443/a", "https://h.test:8443/b"]);
    }

    #[test]
    fn long_and_many_endpoints_of_an_api_description() {
        let long = format!("/v1/{}/end", "segment/".repeat(20).trim_end_matches('/'));
        let api = format!(r#"{{"openapi":"3.0.0","paths":{{"{long}":{{"get":{{}}}}}}}}"#);
        assert_eq!(list(&api), [format!("https://h.test:8443{long}")]);
        let paths: Vec<String> = (0..700).map(|i| format!(r#""/p{i}":{{"get":{{}}}}"#)).collect();
        assert_eq!(list(&format!(r#"{{"openapi":"3.0.0","paths":{{{}}}}}"#, paths.join(","))).len(), 700);
    }
}
