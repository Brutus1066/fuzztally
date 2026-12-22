//! Ground-truth test server. It hosts each tricky behaviour under its own folder, so one
//! server serves every scenario and the right answers are known in advance (`TRUTH`).
//! Plain std, HTTP/1.1 with `Connection: close`, one thread per connection.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Paths that really exist, and nothing else. Engine tests compare results against this.
pub const TRUTH: &[&str] = &[
    "/a387/panel",
    "/soft/admin",
    "/api/users",
    "/flaky/found",
    "/limit/hit",
    "/ci/admin",
    "/block/hit",
    "/rec/docs/guide",
    "/rec/docs/deeper/secret",
    "/plain/known1",
    "/plain/known2",
    "/robots.txt",
    "/sitemap.xml",
    "/tw/team",
    "/tw/login-portal",
    "/tw/hidden-admin",
    "/tw/quarterly-report",
    "/tw/press",
    "/sitemap-news.xml",
    "/tw/assets/app.js",
    "/bk/config.php",
    "/bk/config.php.bak",
    "/bk/index.html",
    "/bk/.index.html.swp",
    "/bk/notes.txt",
    "/m/thing",
    "/q/search",
    "/outage/docs/guide",
    "/outage/docs/deeper/secret",
    "/outage/files/report",
];

/// Pages under /tw/ that no wordlist has: only robots.txt, the sitemap and the links on
/// /tw/ name them.
pub const TARGET_ONLY: &[&str] = &["/tw/team", "/tw/login-portal", "/tw/hidden-admin", "/tw/quarterly-report", "/tw/press"];

/// Folders under /rec/ that answer with a redirect to their slash form.
pub const REC_FOLDERS: &[&str] = &["/rec/docs", "/rec/docs/deeper"];

/// Folders where every word looks found but none is: a wildcard folder.
pub const WILDCARD_FOLDERS: &[&str] = &["/wild/"];

#[derive(Clone, Copy)]
pub struct Config {
    /// In /flaky/, how many first requests per path are dropped.
    pub flaky_drops: u32,
    /// In /limit/, the 429 page starts after this many requests...
    pub limit_after: u64,
    /// ...and lasts for this many requests.
    pub limit_for: u64,
    /// In /block/, a 200 "Access denied" page replaces every answer after this many
    /// requests...
    pub block_after: u64,
    /// ...for this many requests.
    pub block_for: u64,
    /// In /block/, after this many block pages the server refuses with 429 instead.
    pub refuse_after_blocks: u64,
}

impl Default for Config {
    fn default() -> Config {
        Config { flaky_drops: 2, limit_after: 20, limit_for: 15, block_after: u64::MAX, block_for: 0, refuse_after_blocks: u64::MAX }
    }
}

struct State {
    cfg: Config,
    flaky_seen: Mutex<HashMap<String, u32>>,
    limit_count: AtomicU64,
    block_count: AtomicU64,
    total: AtomicU64,
    stop: AtomicBool,
    /// Requests for /cr/logout, and requests under /cr/ with a method that changes things.
    logouts: AtomicU64,
    unsafe_methods: AtomicU64,
    /// While set, every request under /outage/docs/ is dropped.
    outage: AtomicBool,
}

pub struct Server {
    pub addr: SocketAddr,
    state: Arc<State>,
    tls: bool,
}

impl Server {
    pub fn start(cfg: Config) -> Server {
        Server::serve(cfg, None)
    }

    /// The same server over HTTPS, with a fresh self-signed certificate no client trusts.
    pub fn start_tls(cfg: Config) -> Server {
        let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()]).unwrap();
        let cert = ck.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        Server::serve(cfg, Some(Arc::new(tls)))
    }

    fn serve(cfg: Config, tls: Option<Arc<rustls::ServerConfig>>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(State {
            cfg,
            flaky_seen: Mutex::new(HashMap::new()),
            limit_count: AtomicU64::new(0),
            block_count: AtomicU64::new(0),
            total: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            outage: AtomicBool::new(false),
            logouts: AtomicU64::new(0),
            unsafe_methods: AtomicU64::new(0),
        });
        let st = state.clone();
        let is_tls = tls.is_some();
        thread::spawn(move || {
            for conn in listener.incoming() {
                if st.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = conn {
                    let st = st.clone();
                    let tls = tls.clone();
                    thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        match tls {
                            None => handle(stream, &st),
                            Some(cfg) => {
                                let Ok(conn) = rustls::ServerConnection::new(cfg) else { return };
                                handle(rustls::StreamOwned::new(conn, stream), &st)
                            }
                        }
                    });
                }
            }
        });
        Server { addr, state, tls: is_tls }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}://{}{}", if self.tls { "https" } else { "http" }, self.addr, path)
    }

    /// Drops every request under /outage/docs/ while `on` is true.
    pub fn set_outage(&self, on: bool) {
        self.state.outage.store(on, Ordering::SeqCst);
    }

    /// Times /cr/logout was asked for.
    pub fn logouts(&self) -> u64 {
        self.state.logouts.load(Ordering::SeqCst)
    }

    /// Requests under /cr/ that were not GET, HEAD or OPTIONS.
    pub fn unsafe_methods(&self) -> u64 {
        self.state.unsafe_methods.load(Ordering::SeqCst)
    }

    /// A function that reports `requests_seen`, for code that outlives a borrow.
    pub fn counter(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let state = self.state.clone();
        move || state.total.load(Ordering::SeqCst)
    }

    /// Requests that reached the server, dropped ones included.
    pub fn requests_seen(&self) -> u64 {
        self.state.total.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr); // wake the accept loop
    }
}

struct Reply {
    status: u16,
    content_type: &'static str,
    extra: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn reply(status: u16, content_type: &'static str, body: String) -> Reply {
    Reply { status, content_type, extra: vec![], body: body.into_bytes() }
}

fn cf_challenge(marked: bool) -> Reply {
    let mut r = reply(
        403,
        "text/html",
        "<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>\
         <script src=\"/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page/v1\"></script></body></html>\n"
            .into(),
    );
    r.extra.push(("Server", "cloudflare".into()));
    if marked {
        r.extra.push(("cf-mitigated", "challenge".into()));
    }
    r
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
}

/// A page of `lines` lines. Same line count, different words and size per `flavour`.
fn lined_page(flavour: &str, lines: usize) -> String {
    (0..lines).map(|i| format!("{flavour} line {i}\n")).collect()
}

fn handle<S: Read + Write>(mut stream: S, st: &State) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if buf.len() > 64 * 1024 {
            return;
        }
    }
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").map_or(buf.len(), |i| i + 4);
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let header = |name: &str| {
        head.lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
            .unwrap_or_default()
    };
    // the body, when there is one
    let want: usize = header("content-length").parse().unwrap_or(0).min(1 << 20);
    let mut body = buf[end..].to_vec();
    while body.len() < want {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    let body = String::from_utf8_lossy(&body).into_owned();
    let (cookie, agent) = (header("cookie"), header("user-agent"));
    let mut first = head.lines().next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("GET").to_string();
    let target = first.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.clone(), String::new()),
    };
    let host = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.trim().to_string()))
        .unwrap_or_default();

    // The benchmark harness asks how many requests the tool under test sent. This
    // question is not counted itself.
    if path == "/__stats" {
        let body = st.total.load(Ordering::SeqCst).to_string();
        let out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(out.as_bytes());
        return;
    }
    st.total.fetch_add(1, Ordering::SeqCst);

    let req = Req { method: &method, path: &path, query: &query, host: &host, cookie: &cookie, agent: &agent, body: &body };
    let Some(r) = route(&req, st) else {
        // dropped connection: close without a reply (a reset on most systems)
        return;
    };
    let mut out =
        format!("HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n", r.status, r.content_type, r.body.len());
    for (k, v) in &r.extra {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&r.body);
    let _ = stream.flush();
}

struct Req<'a> {
    method: &'a str,
    path: &'a str,
    query: &'a str,
    host: &'a str,
    cookie: &'a str,
    agent: &'a str,
    body: &'a str,
}

fn has_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| v.to_string())
    })
}

fn redirect(to: &str) -> Reply {
    let mut r = reply(301, "text/html", String::new());
    r.extra.push(("Location", to.to_string()));
    r
}

fn cr_page(rest: &str, st: &State) -> Reply {
    let html = |body: &str| reply(200, "text/html", body.to_string());
    let json = |body: &str| reply(200, "application/json", body.to_string());
    let js = |body: &str| reply(200, "application/javascript", body.to_string());
    match rest {
        "" => html(concat!(
            "<title>Portal</title>\n<a href=\"/cr/account?tab=1\">Account</a>\n<a href=\"/cr/logout\">Sign out</a>\n",
            "<a href=\"/cr/gone-page\">Old</a>\n<a href=\"openapi.json\">API</a>\n<script src=\"static/app.js\"></script>\n",
            "<a href=\"/cr/evil\">x</a>\n<img src=\"/cr/logo.png\">\n",
        )),
        "account" => {
            let mut r = html(concat!(
                "<title>Sign in</title>\n<form action=\"/cr/session\" method=\"post\">\n",
                "<input name=\"email\"><input type=\"password\" name=\"password\"></form>\n",
            ));
            r.extra.push(("Set-Cookie", "PHPSESSID=abc123; path=/".into()));
            r.extra.push(("X-Powered-By", "PHP/8.3".into()));
            r
        }
        "logout" => {
            st.logouts.fetch_add(1, Ordering::SeqCst);
            html("<title>Bye</title>\n")
        }
        // a title with a terminal escape code in it
        "evil" => html("<title>Hi \u{1b}[31mred</title>\n<p>evil page</p>\n"),
        "static/app.js" => js("fetch(\"/cr/internal/users\")\n//# sourceMappingURL=app.js.map\n"),
        "static/app.js.map" => {
            json(r#"{"version":3,"sources":["a.ts"],"mappings":"","sourcesContent":["const u = '/cr/internal/debug'"]}"#)
        }
        "internal/users" => json(r#"{"users":["a","b","c"],"next":null}"#),
        "internal/debug" => html("<title>Error</title>\n<pre>Traceback (most recent call last):\n  boom</pre>\n"),
        "openapi.json" => json(
            r#"{"openapi":"3.0.0","servers":[{"url":"/cr/v2"}],"paths":{"/status":{"get":{}},"/orders/{id}":{"get":{"parameters":[{"name":"id","in":"path"}]},"delete":{}},"/purge":{"post":{}}}}"#,
        ),
        "v2/status" => json(r#"{"status":"up","version":2}"#),
        "v2/orders/1" => json(r#"{"order":1,"total":"9.99","lines":[1,2,3]}"#),
        ".env" => reply(200, "text/plain", "APP_ENV=prod\nDB_PASSWORD=s3cretvalue\n".into()),
        _ => html(&format!("<title>Oops</title>\n<p>No page called {rest} here.</p>\n")),
    }
}

fn file(bytes: &[u8]) -> Reply {
    Reply { status: 200, content_type: "application/octet-stream", extra: vec![], body: bytes.to_vec() }
}

/// 1.0: a site with leftover files. Its `.DS_Store` names two folders; one of them holds a
/// Git index, the other a CVS list. Unknown names answer 200, also those the files name but
/// that are gone. `/left/plain/` has none and says 404.
fn left_page(rest: &str) -> Reply {
    let page = |t: &str| reply(200, "text/html", format!("<title>{t}</title>\nreal page {t}\n"));
    match rest {
        "" => page("Welcome"),
        ".DS_Store" => file(include_bytes!("../fixtures/ds_store")),
        "backup-2019" => redirect("/left/backup-2019/"),
        "backup-2019/" => page("Backup"),
        "backup-2019/.git/index" => file(include_bytes!("../fixtures/git_index_v4")),
        "backup-2019/app/config/secret-keys.php" => page("Keys"),
        "backup-2019/public/old/report%201.txt" => page("Report"),
        "Old%20Site" => redirect("/left/Old%20Site/"),
        "Old%20Site/" => page("Old"),
        "Old%20Site/CVS/Entries" => reply(200, "text/plain", "/legacy.asp/1.1/Tue Mar  4 10:11:12 2003//\nD\n".into()),
        "Old%20Site/legacy.asp" => page("Legacy"),
        r => reply(200, "text/html", format!("<title>Oops</title>\n<p>No page called {r} here.</p>\n")),
    }
}

/// `None` means: drop the connection.
fn route(req: &Req, st: &State) -> Option<Reply> {
    let path = req.path;
    if path == "/" {
        return Some(reply(200, "text/html", "<title>home</title>\n".into()));
    }

    // What --target-words reads: robots.txt and a sitemap at the root, and the links on
    // /tw/. They name pages under /tw/ that no wordlist has, one path that is gone, a
    // wildcard rule, and pages on another site, which must be left alone.
    if path == "/robots.txt" {
        let host = req.host;
        return Some(reply(
            200,
            "text/plain",
            format!(
                "User-agent: *\nDisallow: /tw/hidden-admin\nDisallow: /tw/gone # removed last year\nDisallow: /*.cgi$\nSitemap: http://{host}/sitemap.xml\n"
            ),
        ));
    }
    if path == "/sitemap.xml" {
        let host = req.host;
        return Some(reply(
            200,
            "application/xml",
            format!(
                "<?xml version=\"1.0\"?>\n<urlset><url><loc>http://{host}/tw/quarterly-report</loc></url><url><loc>http://{host}/tw/team</loc></url><url><loc>http://elsewhere.test/tw/not-ours</loc></url><url><loc>http://{host}/sitemap-news.xml</loc></url></urlset>\n"
            ),
        ));
    }
    if path == "/sitemap-news.xml" {
        let host = req.host;
        return Some(reply(200, "application/xml", format!("<urlset><url><loc>http://{host}/tw/press</loc></url></urlset>\n")));
    }
    if let Some(rest) = path.strip_prefix("/tw/") {
        return Some(match rest {
            "" => reply(
                200,
                "text/html",
                concat!(
                    "<title>Welcome</title>\n<a href=\"/tw/team\">Team</a>\n<script src=\"assets/app.js\"></script>\n",
                    "<form action=\"/tw/login-portal\" method=\"post\"></form>\n<a href=\"https://elsewhere.test/x\">x</a>\n",
                    "<a href=\"mailto:a@b.test\">mail</a>\n"
                )
                .into(),
            ),
            "team" => reply(200, "text/html", "<title>Team</title>\nwho we are\n".into()),
            "login-portal" => reply(200, "text/html", "<title>Sign in</title>\n<form></form>\n".into()),
            "hidden-admin" => reply(200, "text/html", "<title>Admin</title>\nkeep out\n".into()),
            "quarterly-report" => reply(200, "text/html", "<title>Report</title>\nnumbers\n".into()),
            "press" => reply(200, "text/html", "<title>Press</title>\nnews\n".into()),
            "assets/app.js" => reply(200, "application/javascript", "console.log(1)\n".into()),
            _ => reply(200, "text/html", format!("<title>Oops</title>\n<p>No page called {rest} here.</p>\n")),
        });
    }

    // 0.6: the first request for /rl/slow is refused, naming the wait only in the
    // RateLimit-Reset header.
    if let Some(rest) = path.strip_prefix("/rl/") {
        if rest != "slow" {
            return Some(reply(404, "text/plain", "not found\n".into()));
        }
        let first = st.flaky_seen.lock().unwrap().insert(path.to_string(), 1).is_none();
        return Some(if first {
            let mut r = reply(429, "text/plain", "wait\n".into());
            r.extra.push(("RateLimit-Reset", "3".into()));
            r
        } else {
            reply(200, "text/plain", "there now\n".into())
        });
    }

    if let Some(rest) = path.strip_prefix("/left/") {
        return Some(left_page(rest));
    }

    // 1.0: not-found pages that cut long words short, with dots and without.
    for (folder, most, dots) in [("/cut/", 12, "..."), ("/cuthard/", 20, "")] {
        if let Some(rest) = path.strip_prefix(folder) {
            if rest == "performance-dashboard" {
                return Some(reply(200, "text/html", "<title>Performance</title>\ngraphs of the week\n".into()));
            }
            let shown = if rest.len() > most { format!("{}{dots}", &rest[..most]) } else { rest.to_string() };
            return Some(reply(200, "text/html", format!("<title>{shown}</title>\n<p>We have no page {shown} on this site.</p>\n")));
        }
    }

    // 1.0: a PHP site that says so only in a header.
    if let Some(rest) = path.strip_prefix("/auto/") {
        let mut r = match rest {
            "" => reply(200, "text/html", "<title>Shop</title>\n".into()),
            "login.php" => reply(200, "text/html", "<title>Sign in</title>\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        };
        r.extra.push(("X-Powered-By", "PHP/7.4".into()));
        return Some(r);
    }

    // 1.0: a web archive's index, and what is left of the pages it knows.
    if path == "/cdx/search/cdx" {
        // offline at first, as the real one often is
        if st.flaky_seen.lock().unwrap().insert(path.to_string(), 1).is_none() {
            return Some(reply(503, "text/html", "<title>Temporarily Offline</title>\n".into()));
        }
        return Some(if has_param(req.query, "url").as_deref() == Some("127.0.0.1") && req.cookie.is_empty() {
            reply(
                200,
                "text/plain",
                "http://127.0.0.1:80/arch/2009/promo.asp?id=7\nhttps://127.0.0.1/arch/gone\nhttp://other.test/arch/x\n".into(),
            )
        } else {
            reply(400, "text/plain", "bad question\n".into())
        });
    }
    if let Some(rest) = path.strip_prefix("/arch/") {
        return Some(match rest {
            "2009/promo.asp" => reply(200, "text/html", "<title>Promo</title>\nstill here\n".into()),
            r => reply(200, "text/html", format!("<title>Oops</title>\n<p>No page called {r} here.</p>\n")),
        });
    }

    // 1.0: old copies of what only a link names, and of a folder.
    if let Some(rest) = path.strip_prefix("/bc/") {
        return Some(match rest {
            "" => reply(200, "text/html", "<title>Start</title>\n<a href=\"/bc/app.php\">app</a>\n<a href=\"/bc/docs/\">docs</a>\n".into()),
            "index.html" => reply(200, "text/html", "<title>Index</title>\n".into()),
            "index.html.bak" => reply(200, "text/plain", "an old index\n".into()),
            "app.php" => reply(200, "text/html", "<title>App</title>\n".into()),
            "app_old.php" => reply(200, "text/html", "<title>App of last year</title>\n".into()),
            "docs/" => reply(200, "text/html", "<title>Docs</title>\n".into()),
            "docs.zip" => reply(200, "application/zip", "PK\u{3}\u{4} packed\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // 0.6: a site whose pages name each other, for --crawl. Unknown names answer 200.
    if let Some(rest) = path.strip_prefix("/cr/") {
        if !["GET", "HEAD", "OPTIONS"].contains(&req.method) {
            st.unsafe_methods.fetch_add(1, Ordering::SeqCst);
        }
        if req.method == "OPTIONS" {
            let mut r = reply(204, "text/plain", String::new());
            r.extra.push(("Allow", "GET, HEAD, OPTIONS".into()));
            return Some(r);
        }
        return Some(cr_page(rest, st));
    }

    // 0.4: /auth/panel exists only for a request with the right cookie and user agent;
    // without them everything under /auth/ is a 401 page.
    if let Some(rest) = path.strip_prefix("/auth/") {
        let allowed = req.cookie.split(';').any(|c| c.trim() == "session=good") && req.agent == "scanner-test";
        return Some(if allowed && rest == "panel" {
            reply(200, "text/html", "<title>Panel</title>\nsigned in\n".into())
        } else {
            reply(401, "text/plain", "sign in first\n".into())
        });
    }

    // 0.4: a JSON login that only knows the user "admin"; anything else is refused with
    // the name reflected back. Only POST is taken.
    // A form with two accounts that answer differently: the URL is the same for every word.
    if path == "/form" && req.method == "POST" {
        return Some(match req.body {
            "user=admin" => reply(200, "text/html", "<title>Panel</title><p>welcome, administrator of the whole site</p>\n".into()),
            "user=root" => redirect("/home"),
            _ => reply(401, "text/html", "<p>no such user</p>\n".into()),
        });
    }

    if path == "/rq/login" {
        if req.method != "POST" {
            return Some(reply(405, "text/plain", "post only\n".into()));
        }
        let user = req.body.split("\"user\":\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("");
        return Some(if user == "admin" {
            reply(200, "application/json", r#"{"ok":true,"welcome":"admin","role":"owner"}"#.into())
        } else {
            reply(401, "application/json", format!(r#"{{"ok":false,"error":"unknown user {user}"}}"#))
        });
    }

    // 0.4: names that only exist encoded: base64 of "admin", and "a b/c" percent-encoded.
    // The path is matched as it arrives, not decoded.
    if let Some(rest) = path.strip_prefix("/enc/") {
        return Some(match rest {
            "YWRtaW4=" => reply(200, "text/html", "<title>Encoded admin</title>\n".into()),
            "a%20b%2Fc" => reply(200, "text/html", "<title>Encoded path</title>\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // 0.4: two real pages, one of them slow.
    if let Some(rest) = path.strip_prefix("/slow/") {
        return Some(match rest {
            "sleepy" => {
                thread::sleep(Duration::from_millis(700));
                reply(200, "text/html", "<title>Sleepy</title>\ntook a while\n".into())
            }
            "quick" => reply(200, "text/html", "<title>Quick</title>\nright away\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // Old copies: real backup and swap files next to the files they copy. Unknown .php
    // names answer 200 through a front controller, as many PHP sites do.
    if let Some(rest) = path.strip_prefix("/bk/") {
        return Some(match rest {
            "config.php" => reply(200, "text/html", "<title>Settings</title>\n".into()),
            "config.php.bak" => reply(200, "text/plain", "<?php $db_password = 'hunter2';\n".into()),
            "index.html" => reply(200, "text/html", "<title>Shop</title>\nwelcome\n".into()),
            ".index.html.swp" => reply(200, "application/octet-stream", "b0VIM 9.0\n".into()),
            "notes.txt" => reply(200, "text/plain", "todo: remove the backups\n".into()),
            r if r.ends_with(".php") => reply(200, "text/html", "<title>Home</title>\nfront controller\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // Methods: /m/thing takes GET, HEAD, OPTIONS and PUT; anything else is 405.
    if path == "/m/thing" {
        return Some(match req.method {
            "GET" | "HEAD" => reply(200, "text/html", "<title>Thing</title>\nthe thing\n".into()),
            "OPTIONS" => {
                let mut r = reply(204, "text/plain", String::new());
                r.extra.push(("Allow", "GET, HEAD, OPTIONS, PUT".into()));
                r
            }
            "PUT" => reply(201, "text/plain", "created\n".into()),
            _ => {
                let mut r = reply(405, "text/plain", "method not allowed\n".into());
                r.extra.push(("Allow", "GET, HEAD, OPTIONS, PUT".into()));
                r
            }
        });
    }

    // Parameters: /q/search reacts to `q` and `debug`, and ignores every other one.
    if path == "/q/search" {
        let body = if has_param(req.query, "debug").is_some() {
            "<title>Search</title>\nresults: none\n<pre>debug: SELECT * FROM items</pre>\n".to_string()
        } else if let Some(q) = has_param(req.query, "q") {
            format!("<title>Search</title>\nresults for {q}: 3 items\n")
        } else {
            "<title>Search</title>\nresults: none\n".to_string()
        };
        return Some(reply(200, "text/html", body));
    }

    // Folders for resuming a recursive scan: /outage/docs/ can be switched off.
    if let Some(rest) = path.strip_prefix("/outage/") {
        if rest.starts_with("docs/") && st.outage.load(Ordering::SeqCst) {
            return None;
        }
        return Some(match rest {
            "docs" => redirect("/outage/docs/"),
            "files" => redirect("/outage/files/"),
            "docs/deeper" => redirect("/outage/docs/deeper/"),
            "docs/guide" => reply(200, "text/html", "<title>Guide</title>\n".into()),
            "docs/deeper/secret" => reply(200, "text/html", "<title>Secret</title>\n".into()),
            "files/report" => reply(200, "text/html", "<title>Report</title>\n".into()),
            _ => reply(404, "text/plain", "no such file\n".into()),
        });
    }

    // 403 everywhere, plus one real 200 page with the same number of lines (ffuf #387).
    if let Some(rest) = path.strip_prefix("/a387/") {
        return Some(if rest == "panel" {
            reply(200, "text/html", lined_page("the real control panel with more words", 20))
        } else {
            reply(403, "text/html", lined_page("forbidden", 20))
        });
    }

    // Soft 404: a 200 page with a timestamp and the word reflected back.
    if let Some(rest) = path.strip_prefix("/soft/") {
        return Some(if rest == "admin" {
            reply(200, "text/html", "<title>Admin login</title>\n<form>sign in</form>\n".into())
        } else {
            reply(
                200,
                "text/html",
                format!(
                    "<title>Not found</title>\n<p>Sorry, we could not find '{rest}'.</p>\n<p>Generated at {} (token {:x})</p>\n",
                    now_secs(),
                    nanos()
                ),
            )
        });
    }

    // JSON API whose error bodies change on every request.
    if let Some(rest) = path.strip_prefix("/api/") {
        return Some(if rest == "users" {
            reply(200, "application/json", r#"{"users":["a","b"]}"#.into())
        } else {
            reply(
                404,
                "application/json",
                format!(r#"{{"error":"not found","path":"/api/{rest}","request_id":"{:x}","ts":{}}}"#, nanos(), now_secs()),
            )
        });
    }

    // Flaky: the first requests for each path are dropped, then it answers properly.
    if let Some(rest) = path.strip_prefix("/flaky/") {
        let mut seen = st.flaky_seen.lock().unwrap();
        let n = seen.entry(path.to_string()).or_insert(0);
        *n += 1;
        if *n <= st.cfg.flaky_drops {
            return None;
        }
        return Some(if rest == "found" {
            reply(200, "text/plain", "found it\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        });
    }

    // Cloudflare in front of the site. /cf/ always answers with a challenge (marked with
    // Cloudflare's own header); /cfclear/ does so until the request carries cf_clearance=ok,
    // and its challenge is recognised from the page alone; /plain403/ is a Cloudflare 403
    // that is just the site saying no, which is an answer.
    if let Some(rest) = path.strip_prefix("/cf/") {
        let _ = rest;
        return Some(cf_challenge(true));
    }
    if let Some(rest) = path.strip_prefix("/cfclear/") {
        if !req.cookie.contains("cf_clearance=ok") {
            return Some(cf_challenge(false));
        }
        return Some(if rest == "hit" {
            reply(200, "text/plain", "real page\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        });
    }
    if let Some(rest) = path.strip_prefix("/plain403/") {
        let mut r = if rest == "hit" {
            reply(200, "text/plain", "real page\n".into())
        } else {
            reply(403, "text/html", "<h1>Forbidden</h1>\n".into())
        };
        r.extra.push(("Server", "cloudflare".into()));
        return Some(r);
    }

    // A session: the first reply to a visitor without the cookie sets it; only visitors
    // that send it back can see /sess/hit.
    if let Some(rest) = path.strip_prefix("/sess/") {
        let has = req.cookie.split(';').any(|c| c.trim() == "sid=abc");
        let mut r = if has && rest == "hit" {
            reply(200, "text/plain", "real page\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        };
        if !has {
            r.extra.push(("Set-Cookie", "sid=abc; Path=/; HttpOnly".into()));
        }
        return Some(r);
    }

    // Rate limit: after some requests, a 429 page appears for a while, then it recovers.
    if let Some(rest) = path.strip_prefix("/limit/") {
        let n = st.limit_count.fetch_add(1, Ordering::SeqCst);
        if n >= st.cfg.limit_after && n < st.cfg.limit_after + st.cfg.limit_for {
            let mut r = reply(429, "text/html", "<title>Slow down</title>\n".into());
            r.extra.push(("Retry-After", "0".into()));
            return Some(r);
        }
        return Some(if rest == "hit" {
            reply(200, "text/plain", "real page\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        });
    }

    // Block page: a 200 "Access denied" page for a while, as a firewall would send.
    if let Some(rest) = path.strip_prefix("/block/") {
        let n = st.block_count.fetch_add(1, Ordering::SeqCst);
        if n >= st.cfg.block_after && n - st.cfg.block_after < st.cfg.block_for {
            if n - st.cfg.block_after >= st.cfg.refuse_after_blocks {
                return Some(reply(429, "text/html", "<title>Slow down</title>\n".into()));
            }
            return Some(reply(200, "text/html", "<title>Access denied</title>\n<p>Please wait.</p>\n".into()));
        }
        return Some(if rest == "hit" {
            reply(200, "text/plain", "real page\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        });
    }

    // Folders: /rec/docs and /rec/docs/deeper redirect to their slash form, as many
    // servers do. Real pages sit inside them.
    if let Some(rest) = path.strip_prefix("/rec/") {
        let mut r = match rest {
            "docs" => {
                let mut r = reply(301, "text/html", String::new());
                r.extra.push(("Location", "/rec/docs/".into()));
                r
            }
            "docs/deeper" => {
                let mut r = reply(301, "text/html", String::new());
                r.extra.push(("Location", "/rec/docs/deeper/".into()));
                r
            }
            "docs/" => reply(200, "text/html", "<title>Docs</title>\n".into()),
            "docs/deeper/" => reply(200, "text/html", "<title>Deeper</title>\n".into()),
            "docs/guide" => reply(200, "text/html", "<title>Guide</title>\nhow to\n".into()),
            "docs/deeper/secret" => reply(200, "text/html", "<title>Secret</title>\nshh\n".into()),
            _ => reply(404, "text/plain", "no such file\n".into()),
        };
        r.extra.push(("X-Rec", "1".into()));
        return Some(r);
    }

    // Parts of one site that say "not found" in their own way: an API answers in JSON, and
    // everything under admin/ asks to sign in.
    if let Some(rest) = path.strip_prefix("/nest/") {
        return Some(match rest {
            "api/users" => reply(200, "application/json", "{\"users\":[1,2,3]}\n".into()),
            "admin/health" => reply(200, "text/plain", "all good\n".into()),
            r if r.starts_with("api/") => {
                let last = r.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                reply(404, "application/json", format!("{{\"error\":\"no route {last}\"}}\n"))
            }
            r if r.starts_with('.') => reply(403, "text/plain", "forbidden\n".into()),
            r if r.starts_with("admin/") => redirect("/signin"),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // One real page, and a short outage for everything else right after calibration.
    if let Some(rest) = path.strip_prefix("/hush/") {
        let n = st.block_count.fetch_add(1, Ordering::SeqCst);
        return match rest {
            "real" => Some(reply(200, "text/plain", "real page\n".into())),
            _ if !(3..=6).contains(&n) => Some(reply(404, "text/plain", "not found\n".into())),
            _ => None,
        };
    }

    // Answers ten requests, then asks for half a minute of quiet.
    if path.starts_with("/hold/") {
        if st.block_count.fetch_add(1, Ordering::SeqCst) < 10 {
            return Some(reply(404, "text/plain", "not found\n".into()));
        }
        let mut r = reply(429, "text/plain", "wait\n".into());
        r.extra.push(("Retry-After", "30".into()));
        return Some(r);
    }

    // Every answer takes a tenth of a second.
    if path.starts_with("/lag/") {
        std::thread::sleep(std::time::Duration::from_millis(100));
        return Some(reply(404, "text/plain", "not found\n".into()));
    }

    // A plain site: two real pages, everything else a plain 404. Used for speed runs.
    if let Some(rest) = path.strip_prefix("/plain/") {
        return Some(match rest {
            "known1" => reply(200, "text/html", "<title>One</title>\nfirst page\n".into()),
            "known2" => reply(200, "text/html", "<title>Two</title>\nsecond page, a little longer\n".into()),
            _ => reply(404, "text/plain", "not found\n".into()),
        });
    }

    // Case-insensitive folder (like IIS): /ci/Admin and /ci/admin are the same page.
    if let Some(rest) = path.strip_prefix("/ci/") {
        return Some(if rest.eq_ignore_ascii_case("admin") {
            reply(200, "text/plain", "admin area\n".into())
        } else {
            reply(404, "text/plain", "no such file\n".into())
        });
    }

    // Wildcard folder: everything below it answers 200 with the same page.
    if path.starts_with("/wild/") {
        return Some(reply(200, "text/html", "<title>catch-all</title>\n".into()));
    }

    Some(reply(404, "text/plain", "not found\n".into()))
}

pub struct Got {
    pub status: u16,
    pub headers: String,
    pub body: String,
}

/// A bare-bones client. `Err` means the connection was dropped or the reply was unreadable.
pub fn get(addr: SocketAddr, path: &str) -> Result<Got, String> {
    request(addr, "GET", path)
}

pub fn request(addr: SocketAddr, method: &str, path: &str) -> Result<Got, String> {
    let mut s = TcpStream::connect(addr).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no reply")?;
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or("bad status line")?;
    Ok(Got { status, headers: head.to_string(), body: body.to_string() })
}

/// Reads an HTTP request head, and its body if it has a Content-Length.
fn read_request(s: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).map(|(_, v)| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    let mut body = buf[end..].to_vec();
    while body.len() < len {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some((head, body))
}

/// A plain HTTP forward proxy, like the ones Burp and ZAP run. It records each request
/// as `METHOD absolute-url` and passes it on.
pub struct HttpProxy {
    pub addr: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
}

impl HttpProxy {
    pub fn start() -> HttpProxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let log = log.clone();
                thread::spawn(move || proxy_one(conn, &log));
            }
        });
        HttpProxy { addr, seen }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn proxy_one(mut client: TcpStream, log: &Mutex<Vec<String>>) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
    let Some((head, body)) = read_request(&mut client) else { return };
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (method, url) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    log.lock().unwrap().push(format!("{method} {url}"));
    let Some(rest) = url.strip_prefix("http://") else { return };
    let (hostport, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Ok(mut upstream) = TcpStream::connect(hostport) else { return };
    let path = if path.is_empty() { "/" } else { path };
    let mut out = format!("{method} {path} HTTP/1.1\r\n");
    for l in lines.filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("proxy-")) {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    let _ = upstream.write_all(out.as_bytes());
    let _ = upstream.write_all(&body);
    let mut reply = Vec::new();
    let _ = upstream.read_to_end(&mut reply);
    let _ = client.write_all(&reply);
}

/// A SOCKS5 proxy (no login). It counts the connections it opens for clients.
pub struct Socks5 {
    pub addr: SocketAddr,
    connections: Arc<AtomicU64>,
}

impl Socks5 {
    pub fn start() -> Socks5 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicU64::new(0));
        let count = connections.clone();
        thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let count = count.clone();
                thread::spawn(move || socks_one(conn, &count));
            }
        });
        Socks5 { addr, connections }
    }

    pub fn connections(&self) -> u64 {
        self.connections.load(Ordering::SeqCst)
    }
}

fn socks_one(mut c: TcpStream, count: &AtomicU64) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
    let mut b = [0u8; 2];
    if c.read_exact(&mut b).is_err() || b[0] != 5 {
        return;
    }
    let mut methods = vec![0u8; b[1] as usize];
    if c.read_exact(&mut methods).is_err() || c.write_all(&[5, 0]).is_err() {
        return;
    }
    let mut req = [0u8; 4];
    if c.read_exact(&mut req).is_err() || req[1] != 1 {
        return;
    }
    let host = match req[3] {
        1 => {
            let mut ip = [0u8; 4];
            if c.read_exact(&mut ip).is_err() {
                return;
            }
            std::net::Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let mut n = [0u8; 1];
            if c.read_exact(&mut n).is_err() {
                return;
            }
            let mut name = vec![0u8; n[0] as usize];
            if c.read_exact(&mut name).is_err() {
                return;
            }
            String::from_utf8_lossy(&name).into_owned()
        }
        _ => return,
    };
    let mut port = [0u8; 2];
    if c.read_exact(&mut port).is_err() {
        return;
    }
    let Ok(up) = TcpStream::connect((host.as_str(), u16::from_be_bytes(port))) else {
        let _ = c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
        return;
    };
    count.fetch_add(1, Ordering::SeqCst);
    if c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).is_err() {
        return;
    }
    let _ = c.set_read_timeout(None);
    let (mut c2, mut up2) = (c.try_clone().unwrap(), up.try_clone().unwrap());
    let mut up = up;
    let t = thread::spawn(move || {
        let _ = std::io::copy(&mut c2, &mut up2);
        let _ = up2.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut up, &mut c);
    let _ = c.shutdown(std::net::Shutdown::Both);
    let _ = t.join();
}
