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
];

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
}

impl Default for Config {
    fn default() -> Config {
        Config { flaky_drops: 2, limit_after: 20, limit_for: 15, block_after: u64::MAX, block_for: 0 }
    }
}

struct State {
    cfg: Config,
    flaky_seen: Mutex<HashMap<String, u32>>,
    limit_count: AtomicU64,
    block_count: AtomicU64,
    total: AtomicU64,
    stop: AtomicBool,
}

pub struct Server {
    pub addr: SocketAddr,
    state: Arc<State>,
}

impl Server {
    pub fn start(cfg: Config) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(State {
            cfg,
            flaky_seen: Mutex::new(HashMap::new()),
            limit_count: AtomicU64::new(0),
            block_count: AtomicU64::new(0),
            total: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let st = state.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                if st.stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = conn {
                    let st = st.clone();
                    thread::spawn(move || handle(stream, &st));
                }
            }
        });
        Server { addr, state }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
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
    body: String,
}

fn reply(status: u16, content_type: &'static str, body: String) -> Reply {
    Reply { status, content_type, extra: vec![], body }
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

fn handle(mut stream: TcpStream, st: &State) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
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
    let head = String::from_utf8_lossy(&buf);
    let target = head.lines().next().unwrap_or("").split(' ').nth(1).unwrap_or("/").to_string();
    let path = target.split('?').next().unwrap_or("/").to_string();

    // The benchmark harness asks how many requests the tool under test sent. This
    // question is not counted itself.
    if path == "/__stats" {
        let body = st.total.load(Ordering::SeqCst).to_string();
        let out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(out.as_bytes());
        return;
    }
    st.total.fetch_add(1, Ordering::SeqCst);

    let Some(r) = route(&path, st) else {
        // dropped connection: close without a reply (a reset on most systems)
        return;
    };
    let mut out = format!(
        "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        r.status,
        r.content_type,
        r.body.len()
    );
    for (k, v) in &r.extra {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(&r.body);
    let _ = stream.write_all(out.as_bytes());
}

/// `None` means: drop the connection.
fn route(path: &str, st: &State) -> Option<Reply> {
    if path == "/" {
        return Some(reply(200, "text/html", "<title>home</title>\n".into()));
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
    let mut s = TcpStream::connect(addr).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no reply")?;
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("bad status line")?;
    Ok(Got { status, headers: head.to_string(), body: body.to_string() })
}
