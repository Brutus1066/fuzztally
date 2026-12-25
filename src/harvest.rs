//! Words found on the target itself, for `--target-words`: every part of every same-site
//! path named in robots.txt, in the sitemaps, and in the links of the page being scanned.
//!
//! The words are collected once, before the scan, and added to the end of the wordlist,
//! so they are scanned and accounted for like every other word. A resume file keeps them,
//! so a resumed scan uses the same words even if the site has changed.

use crate::engine::{Options, build_client, describe, runtime};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Where words came from, and how many new ones each source gave.
#[derive(Debug, Default)]
pub struct Harvest {
    pub words: Vec<String>,
    /// (source, new words) for each source that answered.
    pub sources: Vec<(String, usize)>,
    /// (source, reason) for each source that gave nothing to read.
    pub skipped: Vec<(String, String)>,
    /// Requests sent, redirects included.
    pub requests: u64,
}

/// At most this many sitemaps are read, the default one included.
const MAX_SITEMAPS: usize = 5;
/// At most this many are asked for, those that are not there included.
const MAX_SITEMAP_TRIES: usize = 10;
/// Same-site redirects followed when reading a source.
const MAX_REDIRECTS: usize = 3;
const MAX_WORD: usize = 100;

static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(?:href|src|action)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>"']+))"#).unwrap());
static LOC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<loc>\s*(?:<!\[CDATA\[\s*)?(.*?)\s*(?:\]\]>\s*)?</loc>").unwrap());

/// Link targets in HTML: the values of href, src and action attributes.
pub fn html_links(body: &str) -> Vec<String> {
    ATTR.captures_iter(body).filter_map(|c| c.get(1).or(c.get(2)).or(c.get(3))).map(|m| m.as_str().replace("&amp;", "&")).collect()
}

/// robots.txt: the paths of Allow and Disallow lines, and the Sitemap URLs.
pub fn robots(body: &str) -> (Vec<String>, Vec<String>) {
    let mut paths = Vec::new();
    let mut sitemaps = Vec::new();
    for line in body.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "allow" | "disallow" => paths.push(value.to_string()),
            "sitemap" => sitemaps.push(value.to_string()),
            _ => {}
        }
    }
    (paths, sitemaps)
}

/// The `<loc>` URLs of a sitemap (or sitemap index).
pub fn sitemap_locs(body: &str) -> Vec<String> {
    LOC.captures_iter(body).map(|c| c[1].replace("&amp;", "&")).collect()
}

/// `https://host:port` of a URL, with the scheme and host in lower case.
fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some(format!("{}://{}", scheme.to_ascii_lowercase(), rest[..end].to_ascii_lowercase()))
}

/// An origin without a port that its scheme means anyway: `https://h:443` is `https://h`.
fn plain_origin(origin: &str) -> &str {
    let port = if origin.starts_with("https:") { ":443" } else { ":80" };
    origin.strip_suffix(port).unwrap_or(origin)
}

/// Removes `.` and `..` parts of a path that starts with `/`.
fn clean_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let mut out = format!("/{}", parts.join("/"));
    if trailing && out != "/" {
        out.push('/');
    }
    out
}

/// The absolute URL a link on `page` points to, without query or fragment, if it is on
/// the same site. Links to other sites, and `mailto:`, `javascript:` and the like, give
/// `None`.
pub fn resolve(page: &str, link: &str) -> Option<String> {
    let link = link.trim();
    let link = link.split(['#', '?']).next().unwrap_or("");
    if link.is_empty() {
        return None;
    }
    let base = origin(page)?;
    let scheme = &base[..base.find("://")?];
    let absolute = if link.starts_with("//") {
        format!("{scheme}:{link}")
    } else if link.contains("://") {
        link.to_string()
    } else if link.contains(':') && !link.starts_with('/') && link.find(':') < link.find('/').or(Some(usize::MAX)) {
        // mailto:, javascript:, data:, tel: ...
        return None;
    } else if link.starts_with('/') {
        format!("{base}{link}")
    } else {
        let page_path = page.split(['?', '#']).next().unwrap_or("");
        let page_path = &page_path[base.len().min(page_path.len())..];
        let dir = match page_path.rfind('/') {
            Some(i) => &page_path[..=i],
            None => "/",
        };
        format!("{base}{dir}{link}")
    };
    let site = origin(&absolute)?;
    if plain_origin(&site) != plain_origin(&base) {
        return None;
    }
    let path = &absolute[site.len()..];
    Some(format!("{base}{}", clean_path(if path.is_empty() { "/" } else { path })))
}

/// The usable words in a path: each part between slashes. Robots wildcards (`*`) make a
/// part unusable; a trailing `$` (end-of-path in robots.txt) is dropped.
pub fn path_words(path: &str) -> Vec<String> {
    path.split('/')
        .map(|p| p.strip_suffix('$').unwrap_or(p))
        .filter(|p| {
            !p.is_empty()
                && *p != "."
                && *p != ".."
                && p.len() <= MAX_WORD
                && !p.contains('*')
                && !p.chars().any(|c| c.is_whitespace() || c.is_control())
        })
        .map(str::to_string)
        .collect()
}

/// Adds the words of each same-site URL to `out`, skipping `known` words. Returns how
/// many were new.
fn add_from(urls: &[String], page: &str, known: &mut HashSet<String>, out: &mut Vec<String>) -> usize {
    let before = out.len();
    for u in urls {
        let Some(abs) = resolve(page, u) else { continue };
        let path = &abs[origin(&abs).map_or(0, |o| o.len())..];
        for w in path_words(path) {
            if known.insert(w.clone()) {
                out.push(w);
            }
        }
    }
    out.len() - before
}

struct Fetched {
    url: String,
    body: String,
}

/// GET with the user's headers, following same-site redirects. Only a 200 is read.
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    max_body: usize,
    sent: &mut u64,
) -> Result<Fetched, String> {
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        *sent += 1;
        let mut b = client.get(&url);
        for (k, v) in headers {
            b = b.header(k, v);
        }
        let mut resp = b.send().await.map_err(|e| describe(&e))?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            let loc = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("");
            url = resolve(&url, loc).ok_or_else(|| format!("HTTP {status} to another site"))?;
            continue;
        }
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| describe(&e))? {
            body.extend_from_slice(&chunk[..chunk.len().min(max_body - body.len())]);
            if body.len() >= max_body {
                break;
            }
        }
        return Ok(Fetched { url, body: String::from_utf8_lossy(&body).into_owned() });
    }
    Err("too many redirects".into())
}

/// One place that names paths: what it is, the URL its links are relative to, and them.
struct Source {
    name: String,
    base: String,
    links: Vec<String>,
}

struct Sources {
    list: Vec<Source>,
    skipped: Vec<(String, String)>,
    requests: u64,
}

/// Reads the page at `page_url`, robots.txt and the sitemaps of its site. With `deep`,
/// the page's scripts and strings are read for paths too, not only its links.
async fn read_sources(page_url: &str, headers: &[(String, String)], opts: &Options, deep: bool) -> Result<Sources, String> {
    let client = build_client(opts, opts.proxy.as_deref())?;
    let base = origin(page_url).ok_or_else(|| format!("'{page_url}' is not a URL"))?;
    let mut out = Sources { list: vec![], skipped: vec![], requests: 0 };

    match fetch(&client, page_url, headers, opts.max_body, &mut out.requests).await {
        Ok(f) => {
            let links =
                if deep { crate::insight::read(&f.url, 200, "text/html", &Default::default(), &f.body).links } else { html_links(&f.body) };
            out.list.push(Source { name: format!("links on {page_url}"), base: f.url, links });
        }
        Err(e) => out.skipped.push((page_url.to_string(), e)),
    }

    let robots_url = format!("{base}/robots.txt");
    let mut sitemaps = vec![format!("{base}/sitemap.xml")];
    match fetch(&client, &robots_url, headers, opts.max_body, &mut out.requests).await {
        Ok(f) => {
            let (mut links, named) = robots(&f.body);
            // the sitemap file names are words too, and the sitemaps are read below
            links.extend(named.iter().cloned());
            for s in named {
                if let Some(abs) = resolve(&f.url, &s)
                    && !sitemaps.contains(&abs)
                {
                    sitemaps.push(abs);
                }
            }
            out.list.push(Source { name: "robots.txt".into(), base: f.url, links });
        }
        Err(e) => out.skipped.push(("robots.txt".into(), e)),
    }

    let mut read = 0;
    let mut i = 0;
    while i < sitemaps.len() && read < MAX_SITEMAPS && i < MAX_SITEMAP_TRIES {
        let url = sitemaps[i].clone();
        i += 1;
        let name = url[base.len()..].to_string();
        match fetch(&client, &url, headers, opts.max_body, &mut out.requests).await {
            Ok(f) => {
                read += 1;
                let links = sitemap_locs(&f.body);
                // a sitemap index lists more sitemaps
                for l in &links {
                    if l.to_ascii_lowercase().ends_with(".xml")
                        && let Some(abs) = resolve(&f.url, l)
                        && !sitemaps.contains(&abs)
                    {
                        sitemaps.push(abs);
                    }
                }
                out.list.push(Source { name, base: f.url, links });
            }
            Err(e) => out.skipped.push((name, e)),
        }
    }
    if i < sitemaps.len() {
        out.skipped.push((format!("{} more sitemaps", sitemaps.len() - i), format!("only {MAX_SITEMAPS} are read")));
    }
    Ok(out)
}

/// Reads the page at `page_url`, robots.txt and the sitemaps of its site, and returns
/// the words they name that are not in `known` yet.
pub async fn collect(page_url: &str, headers: &[(String, String)], opts: &Options, known: &[String]) -> Result<Harvest, String> {
    let s = read_sources(page_url, headers, opts, false).await?;
    let mut known: HashSet<String> = known.iter().cloned().collect();
    let mut h = Harvest { skipped: s.skipped, requests: s.requests, ..Harvest::default() };
    for src in s.list {
        let n = add_from(&src.links, &src.base, &mut known, &mut h.words);
        h.sources.push((src.name, n));
    }
    Ok(h)
}

/// The same-site URLs the start page, robots.txt and the sitemaps name, for `--crawl`,
/// and how many requests reading them took.
pub async fn seeds(page_url: &str, headers: &[(String, String)], opts: &Options) -> Result<(Vec<String>, u64), String> {
    let s = read_sources(page_url, headers, opts, true).await?;
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for src in &s.list {
        for link in &src.links {
            // robots.txt wildcards are not paths
            let link = link.strip_suffix('$').unwrap_or(link);
            if link.contains('*') {
                continue;
            }
            if let Some(abs) = resolve(&src.base, link)
                && seen.insert(abs.clone())
            {
                urls.push(abs);
            }
        }
    }
    Ok((urls, s.requests))
}

/// (what gives it away, extensions): what runs a site, by a cookie or header it sends.
const SIGNS: &[(&str, &[&str])] = &[
    ("php", &["php"]),
    ("asp.net", &["aspx", "asmx", "ashx"]),
    ("aspsessionid", &["asp"]),
    ("jsessionid", &["jsp", "do", "action"]),
    ("servlet", &["jsp", "do", "action"]),
    ("cfid", &["cfm"]),
    ("coldfusion", &["cfm"]),
    ("mod_perl", &["pl", "cgi"]),
];

/// Extensions that say how a page is made. Seen in a link, each speaks for itself.
const PAGE_EXT: &[&str] = &[
    "php", "php3", "php4", "php5", "phtml", "asp", "aspx", "asmx", "ashx", "jsp", "jspx", "jsf", "do", "action", "cfm", "cgi", "pl", "py",
    "nsf", "dll", "html", "htm", "shtml",
];

/// The extensions a reply gives away, by its headers and by the links on the page.
fn extensions_of(headers: &[(String, String)], links: &[String]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    let mut add = |e: &'static str| {
        if !out.contains(&e) {
            out.push(e);
        }
    };
    for (k, v) in headers {
        let said = match k.as_str() {
            // the names of cookies, not their values
            "set-cookie" => v.split('=').next().unwrap_or("").to_ascii_lowercase(),
            "server" | "x-powered-by" | "x-generator" => v.to_ascii_lowercase(),
            "x-aspnet-version" => "asp.net".into(),
            _ => continue,
        };
        for (_, exts) in SIGNS.iter().filter(|(sign, _)| said.contains(sign)) {
            exts.iter().for_each(|e| add(e));
        }
    }
    for l in links {
        let last = l.split(['?', '#', ';']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
        if let Some((_, ext)) = last.rsplit_once('.')
            && let Some(e) = PAGE_EXT.iter().find(|e| ext.eq_ignore_ascii_case(e))
        {
            add(e);
        }
    }
    out
}

/// For `-e auto`: the extensions that the page at `page_url` gives away, and the requests
/// that took. Redirects on the site are followed, and speak too.
pub fn extensions_blocking(page_url: &str, headers: &[(String, String)], opts: &Options) -> Result<(Vec<&'static str>, u64), String> {
    let client = build_client(opts, opts.proxy.as_deref())?;
    runtime()?.block_on(async {
        let mut url = page_url.to_string();
        let mut out: Vec<&'static str> = Vec::new();
        for sent in 1..=MAX_REDIRECTS as u64 + 1 {
            let mut b = client.get(&url);
            for (k, v) in headers {
                b = b.header(k, v);
            }
            let mut resp = b.send().await.map_err(|e| describe(&e))?;
            let said: Vec<(String, String)> =
                resp.headers().iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
            let to = said.iter().find(|(k, _)| k == "location").and_then(|(_, v)| resolve(&url, v));
            let mut body = Vec::new();
            while body.len() < opts.max_body
                && let Some(chunk) = resp.chunk().await.map_err(|e| describe(&e))?
            {
                body.extend_from_slice(&chunk);
            }
            let mut links: Vec<String> = html_links(&String::from_utf8_lossy(&body)).iter().filter_map(|l| resolve(&url, l)).collect();
            links.extend(to.clone());
            for e in extensions_of(&said, &links) {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
            match to {
                Some(next) if resp.status().is_redirection() => url = next,
                _ => return Ok((out, sent)),
            }
        }
        Ok((out, MAX_REDIRECTS as u64 + 1))
    })
}

pub fn collect_blocking(page_url: &str, headers: &[(String, String)], opts: &Options, known: &[String]) -> Result<Harvest, String> {
    runtime()?.block_on(collect(page_url, headers, opts, known))
}

pub fn seeds_blocking(page_url: &str, headers: &[(String, String)], opts: &Options) -> Result<(Vec<String>, u64), String> {
    runtime()?.block_on(seeds(page_url, headers, opts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_a_site_gives_away() {
        let h = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        assert_eq!(extensions_of(&h("x-powered-by", "PHP/7.4"), &[]), ["php"]);
        assert_eq!(extensions_of(&h("set-cookie", "ASPSESSIONIDQQ=abc; path=/"), &[]), ["asp"]);
        assert_eq!(extensions_of(&h("set-cookie", "theme=php"), &[]), Vec::<&str>::new(), "a value is no sign");
        let links = ["/a/Index.CFM?x=1.php", "/logo.png", "/view.jsp;jsessionid=1", "/v1.2/about"].map(String::from);
        assert_eq!(extensions_of(&[], &links), ["cfm", "jsp"]);
    }

    #[test]
    fn links_from_html() {
        let html = r#"<a href="/a">x</a> <img src='b.png'> <form action=/c?x=1> <A HREF="d&amp;e">
            <link rel=stylesheet href=s.css>"#;
        assert_eq!(html_links(html), vec!["/a", "b.png", "/c?x=1", "d&e", "s.css"]);
    }

    #[test]
    fn robots_lines() {
        let txt = "User-agent: *\nDisallow: /admin/ # private\nAllow: /pub\nDisallow:\nSITEMAP: https://h/s.xml\nCrawl-delay: 5\n";
        let (paths, maps) = robots(txt);
        assert_eq!(paths, vec!["/admin/", "/pub"]);
        assert_eq!(maps, vec!["https://h/s.xml"]);
    }

    #[test]
    fn sitemap_entries() {
        let xml = "<urlset><url><loc> https://h/a?x=1&amp;y=2 </loc></url><url><LOC>https://h/b</LOC></url></urlset>";
        assert_eq!(sitemap_locs(xml), vec!["https://h/a?x=1&y=2", "https://h/b"]);
    }

    #[test]
    fn resolving_links() {
        let page = "https://h.test/shop/list?p=2";
        assert_eq!(resolve(page, "/a/b").as_deref(), Some("https://h.test/a/b"));
        assert_eq!(resolve(page, "item?id=1#top").as_deref(), Some("https://h.test/shop/item"));
        assert_eq!(resolve(page, "../img/x.png").as_deref(), Some("https://h.test/img/x.png"));
        assert_eq!(resolve(page, "./sub/").as_deref(), Some("https://h.test/shop/sub/"));
        assert_eq!(resolve(page, "//h.test/c").as_deref(), Some("https://h.test/c"));
        assert_eq!(resolve(page, "HTTPS://H.TEST/d").as_deref(), Some("https://h.test/d"));
        // other sites and non-web links give nothing
        assert_eq!(resolve(page, "https://other.test/a"), None);
        assert_eq!(resolve(page, "//other.test/a"), None);
        assert_eq!(resolve(page, "mailto:a@h.test"), None);
        assert_eq!(resolve(page, "javascript:void(0)"), None);
        assert_eq!(resolve(page, "#top"), None);
        // a colon later in a relative path is fine
        assert_eq!(resolve(page, "a/b:c").as_deref(), Some("https://h.test/shop/a/b:c"));
        // the port is part of the site
        assert_eq!(resolve("http://h:81/", "http://h:82/x"), None);
    }

    #[test]
    fn words_of_a_path() {
        assert_eq!(path_words("/a/b.php/"), vec!["a", "b.php"]);
        assert_eq!(path_words("/*.cgi$"), Vec::<String>::new());
        assert_eq!(path_words("/old$"), vec!["old"]);
        assert_eq!(path_words("/x/./../y"), vec!["x", "y"]);
        assert_eq!(path_words(&format!("/{}", "a".repeat(101))), Vec::<String>::new());
    }

    #[test]
    fn clean_paths() {
        assert_eq!(clean_path("/a/./b/../c"), "/a/c");
        assert_eq!(clean_path("/../../x"), "/x");
        assert_eq!(clean_path("/a/b/"), "/a/b/");
        assert_eq!(clean_path("/a/.."), "/");
    }

    #[test]
    fn a_sitemap_with_cdata() {
        assert_eq!(sitemap_locs("<url><loc><![CDATA[https://h/a?x=1&y=2]]></loc></url>"), ["https://h/a?x=1&y=2"]);
    }

    #[test]
    fn the_default_port_is_the_same_site() {
        assert_eq!(resolve("https://h.test/a/b", "https://h.test:443/c").as_deref(), Some("https://h.test/c"));
        assert_eq!(resolve("http://h.test:80/a/b", "http://h.test/c").as_deref(), Some("http://h.test:80/c"));
        assert_eq!(resolve("http://h.test/", "http://h.test:443/c"), None);
        assert_eq!(resolve("http://h.test:80/a/b", "c").as_deref(), Some("http://h.test:80/a/c"));
    }

    /// Only the sitemaps that could be read were counted, so an index full of dead links
    /// was asked for to the end.
    #[test]
    fn sitemaps_that_are_not_there_count_too() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let index: String = (0..300).map(|i| format!("<sitemap><loc>{base}/s{i}.xml</loc></sitemap>")).collect();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut b = [0; 4096];
                let n = c.read(&mut b).unwrap_or(0);
                let (status, body) =
                    if b[..n].starts_with(b"GET /sitemap.xml ") { ("200 OK", index.as_str()) } else { ("404 Not Found", "") };
                let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let h = collect_blocking(&format!("{base}/"), &[], &Options::default(), &[]).unwrap();
        assert!(h.requests < 30, "{} requests", h.requests);
    }
}
