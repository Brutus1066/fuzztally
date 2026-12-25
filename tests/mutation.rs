//! Every parser of data that a site, or a file from somewhere, can make up is given real
//! files that were cut, changed and spliced. The changes come from a fixed seed, so a
//! failure comes back. No input may cause a panic or take long, and nothing read from one
//! may lead off the site, or put a line of its own into a request.
use fuzztally::{cookies::Jar, encode, filter, harvest, insight, leftover, rawsend, request, sources, wordlist};
use std::time::{Duration, Instant};

const HOST: &str = "site.test";
const PAGE: &str = "http://site.test:8080/a/page";

fn on_site(url: &str) {
    let u = reqwest::Url::parse(url).unwrap_or_else(|e| panic!("{url:?}: {e}"));
    assert_eq!((u.host_str(), u.port()), (Some(HOST), Some(8080)), "{url:?}");
}

fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    let file = |f: &str| std::fs::read(format!("tests/fixtures/{f}")).unwrap();
    let text = |s: &str| s.as_bytes().to_vec();
    vec![
        ("/.DS_Store", file("ds_store")),
        ("/.git/index", file("git_index_v2")),
        ("/.git/index", file("git_index_v3")),
        ("/.git/index", file("git_index_v4")),
        ("/.git/index", file("git_index_sha256")),
        ("/.git/index", file("git_index_sha256_v4")),
        ("/.svn/wc.db", file("wc.db")),
        ("/.svn/wc.db", file("wc_overflow.db")),
        ("/.svn/entries", text("10\n\ndir\n77\nhttp://svn.test/repo\n\x0c\nconfig.php\nfile\n\n\x0c\nold_admin\ndir\n\x0c\n")),
        (
            "/.svn/entries",
            text("<?xml version=\"1.0\"?><wc-entries xmlns=\"svn:\"><entry name=\"a&amp;b.asp\" kind=\"file\"/></wc-entries>"),
        ),
        ("/CVS/Entries", text("/index.asp/1.4/Tue Mar  4 10:11:12 2003//\nD/admin////\nD\n")),
        ("/.gitignore", text("\u{feff}# keys\n/config/local.php\nbackup/\n*.log\n!keep\n")),
        (
            "/page",
            text(
                "<a href=\"//site.test:8080/b\">x</a><form action='../c?x=1&amp;y=2'><img src=d.png><script>f(\"/api/v1/\u{fc}\", 'http://site.test:8080/z')</script>",
            ),
        ),
        ("/robots.txt", text("User-agent: *\nDisallow: /admin/ # x\nAllow: /*.cgi$\nSitemap: http://site.test:8080/s.xml\n")),
        (
            "/sitemap.xml",
            text("<urlset><url><loc><![CDATA[http://site.test:8080/a?x=1]]></loc></url><url><loc> /b&amp;c </loc></url></urlset>"),
        ),
        (
            "/openapi.json",
            text(
                r#"{"openapi":"3.0.0","servers":[{"url":"https://x.test/v1"}],"paths":{"/items/{id}":{"get":{"parameters":[{"name":"q"}]},"delete":{}}}}"#,
            ),
        ),
        (
            "/openapi.yaml",
            text(
                "swagger: '2.0'\nbasePath: /v2\npaths:\n  /a/{b}:\n    get:\n      parameters:\n        - name: q\n          in: query\n    post: {}\n",
            ),
        ),
        ("/app.js.map", text(r#"{"version":3,"sources":["a.js"],"sourcesContent":["fetch('/api/x')"],"mappings":"AAAA"}"#)),
        ("/list.har", text(r#"{"log":{"entries":[{"request":{"method":"GET","url":"http://site.test:8080/api/me"}}]}}"#)),
        ("/list.txt", text("http://site.test/a/b?x=1#y\n/c d\nplain/page\nhttps://user:pw@www.site.test/a\\b\nmailto:x@h.test\n//x\n")),
        (
            "/request",
            text(
                "POST /api/login?x=TALLY HTTP/1.1\r\nHost: site.test:8080\r\nContent-Length: 27\r\nCookie: s=1; flag\r\n\r\n{\"user\":\"TALLY\"}",
            ),
        ),
        ("/filter", text(r#"(status = 200-299 or not size >= 10) and title !~ "(?i)a\"b" and header.server ~ 'nginx' or word = x"#)),
        ("/url", text("http://site.test:8080/a/../%2e%2e/b?c=d#e\\f")),
        ("/cookie", text("sid=one; Path=/; Max-Age=0; HttpOnly")),
    ]
}

/// Bytes that mean something to one of the parsers.
const PIECES: &[&[u8]] = &[
    b"\0",
    b"\0\0\0\0",
    b"\xff\xff\xff\xff",
    b"\x7f\xff\xff\xff",
    b"\0\0\0\x01",
    b"\x80",
    b"\xff\xfe",
    b"\xfe\xff",
    b"\xef\xbb\xbf",
    b"\r\n",
    b"\n\n",
    b"\\",
    b"/",
    b"//",
    b"/../",
    b"..",
    b"@",
    b":",
    b"://",
    b"?",
    b"#",
    b"%",
    b"%2e",
    b"%0d%0a",
    b"\t",
    b" ",
    b"\"",
    b"'",
    b"<",
    b">",
    b"&amp;",
    b"[",
    b"]",
    b"{",
    b"}",
    b"- ",
    b"? ",
    b"&a ",
    b"*a",
    b"(",
    b")",
    b"not ",
    b"DSDB",
    b"blob",
    b"DIRC",
    b"evil.test",
    b"http://",
    b"<loc>",
    b"]]>",
    "\u{fc}".as_bytes(),
    "\u{1f600}".as_bytes(),
    "\u{212a}".as_bytes(),
    "\u{2026}".as_bytes(),
];

fn change(r: &mut fastrand::Rng, seeds: &[(&str, Vec<u8>)], b: &mut Vec<u8>) {
    let at = r.usize(..=b.len());
    match r.u8(..10) {
        0 => b.truncate(at),
        1 | 2 if at < b.len() => b[at] = r.u8(..),
        3 if at < b.len() => b[at] ^= 1 << r.u8(..8),
        // the start of a binary file is where its numbers are
        4 if b.len() > 128 => b[r.usize(..128)] = r.u8(..),
        5 | 6 => {
            let piece = PIECES[r.usize(..PIECES.len())];
            if r.bool() || at + piece.len() > b.len() {
                b.splice(at..at, piece.iter().copied());
            } else {
                b[at..at + piece.len()].copy_from_slice(piece);
            }
        }
        7 => {
            let end = r.usize(at..=b.len()).min(at + 200);
            let part = b[at..end].repeat(r.usize(1..4));
            b.splice(at..at, part);
        }
        8 => {
            let end = r.usize(at..=b.len()).min(at + 40);
            b.drain(at..end);
        }
        _ => {
            let other = &seeds[r.usize(..seeds.len())].1;
            let from = r.usize(..=other.len());
            let part = other[from..r.usize(from..=other.len()).min(from + 100)].to_vec();
            b.splice(at..at, part);
        }
    }
}

fn parse_all(path: &str, b: &[u8]) {
    let url = format!("http://site.test:8080{path}");
    if let Some(l) = leftover::read(&url, b) {
        assert!(l.names.len() <= leftover::MAX_NAMES);
        l.urls(&url).iter().for_each(|u| on_site(u));
    }
    let text = wordlist::decode(b);
    let words = wordlist::parse(&text, true, false).words;
    assert!(words.iter().all(|w| !w.is_empty() && !w.contains('\n')));

    let mut links = harvest::html_links(&text);
    let (paths, maps) = harvest::robots(&text);
    links.extend(paths.into_iter().chain(maps).chain(harvest::sitemap_locs(&text)).chain(words.iter().take(20).cloned()));
    for l in &links {
        if let Some(u) = harvest::resolve(PAGE, l) {
            on_site(&u);
            harvest::path_words(&u);
        }
    }
    for kind in ["text/html", "text/xml", "application/json"] {
        insight::read(&url, 200, kind, &Default::default(), &text).links.iter().for_each(|u| on_site(u));
    }
    sources::onto(PAGE, sources::read_list(&text)).urls.iter().for_each(|u| on_site(u));

    if let Ok((t, _)) = request::parse_raw(&text, "http") {
        send(&t.build(&[("TALLY", "a\r\nX: y")]));
    }
    for w in words.iter().take(5) {
        send(&request::Request { method: "GET".into(), url: format!("http://site.test:8080/{w}"), headers: vec![], body: None });
        for e in ["urlencode", "doubleurlencode", "base64", "base64url", "hex", "lower", "upper"] {
            encode::Encoder::parse(e).unwrap().apply(w);
        }
    }
    if let Ok(e) = filter::parse(text.trim()) {
        let headers = [("server".to_string(), "nginx".to_string())];
        let body = &text;
        let v = filter::View {
            status: 200,
            size: 1,
            words: 1,
            lines: 1,
            time_ms: 1,
            content_type: "",
            title: "",
            redirect: "",
            body,
            word: "x",
            headers: &headers,
        };
        assert_ne!(e.eval(&v), filter::Expr::Not(Box::new(e.clone())).eval(&v));
    }
    let jar = Jar::new();
    jar.store("h", text.lines());
    if let Some(c) = jar.header("h", Some(&text)) {
        assert!(!c.is_empty());
    }
}

/// The raw sender may refuse a request, but it never writes a line nobody asked for.
fn send(r: &request::Request) {
    rawsend::needs_raw(&r.url);
    let Ok(t) = rawsend::split(&r.url) else { return };
    let Ok(bytes) = rawsend::encode_request(r, &t, "ua") else { return };
    let head = bytes.windows(4).position(|w| w == b"\r\n\r\n").expect("the head ends");
    let head = std::str::from_utf8(&bytes[..head]).unwrap();
    let ours = head.split("\r\n").count();
    assert!(!head.replace("\r\n", "").contains(['\r', '\n']), "{head:?}");
    // the request line, and at most six headers of the sender's own
    assert!(ours <= 1 + r.headers.len() + 7, "{head:?}");
    assert_eq!(head.lines().next().unwrap().split(' ').count(), 3, "{head:?}");
}

#[test]
fn changed_files_do_no_harm() {
    let seeds = seeds();
    let rounds: u64 = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(60);
    for (path, b) in &seeds {
        parse_all(path, b);
    }
    for round in 0..rounds {
        for (i, (path, seed)) in seeds.iter().enumerate() {
            let mut r = fastrand::Rng::with_seed(round * 1000 + i as u64);
            let mut b = seed.clone();
            for _ in 0..r.usize(1..8) {
                change(&mut r, &seeds, &mut b);
            }
            let started = Instant::now();
            let done = std::panic::catch_unwind(|| parse_all(path, &b));
            let took = started.elapsed();
            assert!(done.is_ok(), "round {round}, {path}: {:?}", String::from_utf8_lossy(&b[..b.len().min(2000)]));
            assert!(took < Duration::from_secs(3), "round {round}, {path}: {took:?}");
        }
    }
}
