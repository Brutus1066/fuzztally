//! Sending one request and reading what comes back: the HTTP client, cookies, refusals and
//! challenge pages.

use super::gate::Gate;
use super::{Engine, Options};
use crate::cause;
use crate::challenge;
use crate::fingerprint::Response;
use crate::insight::Meta;
use crate::request::Request;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

pub(crate) fn describe(e: &reqwest::Error) -> String {
    let what = if e.is_timeout() {
        cause::TIMED_OUT
    } else if e.is_connect() {
        cause::COULD_NOT_CONNECT
    } else if e.is_body() || e.is_decode() {
        cause::CUT_OFF
    } else if e.is_builder() {
        "bad request"
    } else {
        cause::CONNECTION_FAILED
    };
    let mut detail = String::new();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        detail = s.to_string();
        src = s.source();
    }
    if detail.is_empty() { what.to_string() } else { format!("{what}: {detail}") }
}

pub(super) const CHALLENGE_ADVICE: &str =
    "fuzztally does not get past challenges. Ask the site's owner to allow this scan, or lower --rate, then finish it with --resume.";

/// How long the site asked to wait: `Retry-After` in seconds or as a date, or else
/// `RateLimit-Reset`, where a large number would be a clock time.
fn asked_wait(retry_after: Option<&str>, reset: Option<&str>, now: SystemTime) -> Option<Duration> {
    let seconds = |v: &str| v.trim().parse::<u64>().ok();
    let after = retry_after.and_then(|v| {
        let until = || httpdate::parse_http_date(v.trim()).ok().map(|at| at.duration_since(now).unwrap_or_default());
        seconds(v).map(Duration::from_secs).or_else(until)
    });
    after.or_else(|| reset.and_then(seconds).filter(|s| *s <= 3600).map(Duration::from_secs))
}

/// The request with the cookie header the jar worked out in place of its own.
fn with_cookie(req: &Request, cookie: Option<&str>) -> Request {
    let mut r = req.clone();
    if let Some(c) = cookie {
        r.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
        r.headers.push(("Cookie".into(), c.to_string()));
    }
    r
}

/// A reply's body: still to be read from the network, or already read.
enum Body {
    Net(reqwest::Response),
    Done(Vec<u8>),
}

/// Cookies are kept per host and port.
fn host_key(u: &reqwest::Url) -> String {
    format!("{}:{}", u.host_str().unwrap_or(""), u.port_or_known_default().unwrap_or(0))
}

impl Engine {
    /// Waits in short steps, so that a stopped scan does not sit out a long pause.
    async fn pause_until(&self, at: Instant) -> Result<(), String> {
        while let Some(left) = at.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            if self.stopped() {
                return Err(format!("{} this request was not sent", cause::STOPPED));
            }
            tokio::time::sleep(left.min(Duration::from_millis(200))).await;
        }
        Ok(())
    }

    /// One request. 429 and 503 count as "no usable answer" and slow the scan down.
    pub(super) async fn fetch(&self, req: &Request) -> Result<Response, String> {
        let method =
            reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|_| format!("'{}' is not a valid HTTP method", req.method))?;
        let mut b = self.client.request(method, &req.url);
        // With --keep-cookies the Cookie header is the request's own cookies plus
        // whatever this host has set since.
        let cookie = self.opts.jar.as_ref().and_then(|jar| {
            let host = host_key(&reqwest::Url::parse(&req.url).ok()?);
            let own = req.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("cookie")).map(|(_, v)| v.as_str());
            jar.header(&host, own)
        });
        for (k, v) in &req.headers {
            if cookie.is_some() && k.eq_ignore_ascii_case("cookie") {
                continue;
            }
            b = b.header(k, v);
        }
        let cookie_header = cookie.clone();
        if let Some(c) = cookie {
            b = b.header("Cookie", c);
        }
        if let Some(body) = &req.body {
            b = b.body(body.clone());
        }
        if let Some((lo, hi)) = self.opts.delay {
            let span = hi.saturating_sub(lo).as_millis() as u64;
            self.pause_until(Instant::now() + lo + Duration::from_millis(fastrand::u64(0..=span))).await?;
        }
        self.pause_until(self.gate.slot()).await?;
        self.requests.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = &self.opts.progress {
            p.requests.fetch_add(1, Ordering::Relaxed);
        }
        let result = if self.opts.raw_path && crate::rawsend::needs_raw(&req.url) {
            self.receive_raw(&with_cookie(req, cookie_header.as_deref())).await
        } else {
            self.receive(b).await
        };
        if let Err(e) = &result {
            *self.last_error.lock().unwrap() = Some(e.clone());
        }
        result
    }

    async fn receive(&self, b: reqwest::RequestBuilder) -> Result<Response, String> {
        let sent = Instant::now();
        let (b, asked) = match b.build_split() {
            (client, Ok(req)) => {
                let url = req.url().clone();
                (client.execute(req), url)
            }
            (_, Err(e)) => return Err(describe(&e)),
        };
        let resp = b.await.map_err(|e| describe(&e))?;
        let status = resp.status().as_u16();
        // With --follow-redirects the reply is the page the redirects ended on; where that
        // is stands in the redirect field, so it is shown and compared like a Location.
        let landed = (resp.url() != &asked).then(|| resp.url().to_string());
        let host = host_key(resp.url());
        let headers: Vec<(String, String)> =
            resp.headers().iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
        self.conclude(asked.as_str(), sent, status, headers, landed, host, Body::Net(resp)).await
    }

    /// A request whose path must reach the server as written (see `rawsend`).
    async fn receive_raw(&self, req: &Request) -> Result<Response, String> {
        let sent = Instant::now();
        let target = crate::rawsend::split(&req.url)?;
        // the same key host_key() makes, so cookies are shared with the normal client
        let host = format!("{}:{}", target.authority_host(), target.port);
        let reply = crate::rawsend::send(
            req,
            &target,
            self.opts.insecure,
            self.opts.timeout,
            self.opts.max_body,
            concat!("fuzztally/", env!("CARGO_PKG_VERSION")),
        )
        .await?;
        let headers = reply.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
        self.conclude(&req.url, sent, reply.status, headers, None, host, Body::Done(reply.body)).await
    }

    /// What is done with every reply, however it arrived: its facts, cookies, Cloudflare
    /// challenges, refusals, and the body.
    #[allow(clippy::too_many_arguments)] // the parts of a reply, from two kinds of sender
    async fn conclude(
        &self,
        url: &str,
        sent: Instant,
        status: u16,
        headers: Vec<(String, String)>,
        landed: Option<String>,
        host: String,
        mut resp: Body,
    ) -> Result<Response, String> {
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
        let content_type = header("content-type").unwrap_or_default();
        let location = landed.or_else(|| header("location"));
        let server = header("server");
        let set_cookies: Vec<&str> =
            headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.as_str()).collect();
        let meta = Meta {
            server: server.clone(),
            powered_by: header("x-powered-by"),
            generator: header("x-generator"),
            www_authenticate: header("www-authenticate"),
            allow: header("allow"),
            cookies: set_cookies.iter().filter_map(|v| v.split_once('=').map(|(n, _)| n.trim().to_string())).collect(),
            all: headers.clone(),
        };
        let mitigated = header("cf-mitigated");
        if let Some(jar) = &self.opts.jar {
            jar.store(&host, set_cookies.clone());
        }
        // A reply from Cloudflare's protection layer is read first: if it is a challenge
        // or block page it is not an answer from the site, whatever its status.
        let mut early = None;
        if mitigated.is_some() || (challenge::from_cloudflare(server.as_deref()) && matches!(status, 403 | 503)) {
            let bytes = self.unpacked(self.read_any(&mut resp).await?, header("content-encoding").as_deref())?;
            let text = String::from_utf8_lossy(&bytes);
            if let Some(kind) = challenge::detect(status, server.as_deref(), mitigated.as_deref(), &text) {
                return Err(self.challenged(kind, status));
            }
            early = Some(bytes);
        }
        if status == 429 || status == 503 {
            self.refusals.fetch_add(1, Ordering::Relaxed);
            let wait = asked_wait(header("retry-after").as_deref(), header("ratelimit-reset").as_deref(), SystemTime::now());
            let streak = self.gate.refused(wait);
            if streak >= self.opts.max_refused {
                self.halt(format!("the site refused {streak} requests in a row (HTTP {status}); stopped so as not to push it"));
            }
            return Err(format!("{} {status}", cause::REFUSED));
        }
        let body = match early {
            Some(b) => b,
            None => self.unpacked(self.read_any(&mut resp).await?, header("content-encoding").as_deref())?,
        };
        self.gate.ok();
        self.challenge_streak.store(0, Ordering::Relaxed);
        let leftover = if status == 200 { crate::leftover::read(url, &body) } else { None };
        if leftover.is_some() && body.len() >= self.opts.max_body {
            self.warn(format!("{url} is larger than {} MB; only the names in the part that was read are known", self.opts.max_body >> 20));
        }
        Ok(Response {
            status,
            content_type,
            location,
            raw_len: body.len(),
            leftover,
            body: String::from_utf8_lossy(&body).into_owned(),
            elapsed_ms: sent.elapsed().as_millis() as u64,
            meta,
        })
    }

    async fn read_any(&self, body: &mut Body) -> Result<Vec<u8>, String> {
        match body {
            Body::Net(r) => self.read_body(r).await,
            Body::Done(b) => Ok(std::mem::take(b)),
        }
    }

    /// The body as text, where the site sent it compressed. It is not asked to, but some do
    /// (or `-H "Accept-Encoding: gzip"` asked), and compressed bytes cannot be compared.
    fn unpacked(&self, body: Vec<u8>, encoding: Option<&str>) -> Result<Vec<u8>, String> {
        use std::io::Read;
        let mut out = Vec::new();
        let limit = self.opts.max_body as u64;
        let done = match encoding.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
            None | Some("" | "identity") => return Ok(body),
            _ if body.is_empty() => return Ok(body),
            Some("gzip" | "x-gzip") => flate2::read::MultiGzDecoder::new(&body[..]).take(limit).read_to_end(&mut out),
            Some("deflate") => flate2::read::ZlibDecoder::new(&body[..]).take(limit).read_to_end(&mut out),
            Some(other) => return Err(format!("the reply is compressed with '{other}', which cannot be read")),
        };
        match done {
            Ok(_) => Ok(out),
            // cut at the size limit: what was read is enough to compare
            Err(_) if body.len() as u64 >= limit && !out.is_empty() => Ok(out),
            Err(e) => Err(format!("the compressed reply cannot be read: {e}")),
        }
    }

    /// The body, up to the size limit.
    async fn read_body(&self, resp: &mut reqwest::Response) -> Result<Vec<u8>, String> {
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| describe(&e))? {
            let room = self.opts.max_body - body.len();
            body.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if body.len() >= self.opts.max_body {
                break;
            }
        }
        Ok(body)
    }

    /// A Cloudflare challenge or block page came back. It is counted, never taken as an
    /// answer, and it slows the scan down like a refusal does; a run of them stops it.
    /// Returns the reason for the word that got it.
    fn challenged(&self, kind: challenge::Kind, status: u16) -> String {
        self.challenged.fetch_add(1, Ordering::Relaxed);
        let streak = self.challenge_streak.fetch_add(1, Ordering::Relaxed) + 1;
        self.gate.refused(None);
        let what = format!("{} (HTTP {status})", kind.describe());
        self.warn(format!("the site answered with {what}; words that get one have no answer. {CHALLENGE_ADVICE}"));
        if streak >= self.opts.max_challenged {
            self.halt(format!("{streak} requests in a row came back as {what}. {CHALLENGE_ADVICE}"));
        }
        format!("{} {what}", cause::CHALLENGED)
    }

    /// For probes and confirmations: the same request tried again with a short backoff.
    pub(super) async fn fetch_retry(&self, req: &Request) -> Result<Response, String> {
        let mut last = String::new();
        for k in 0..=self.opts.retries {
            if k > 0 {
                tokio::time::sleep(Duration::from_millis(100 << (k - 1).min(4))).await;
            }
            match self.fetch(req).await {
                Ok(r) => return Ok(r),
                Err(e) => last = e,
            }
            if self.stopped() {
                break;
            }
        }
        Err(last)
    }
}

/// Answers every name under one domain with the given addresses, so the name goes into the
/// Host header and the TLS server name while the connection goes to one server. Other
/// names are refused: nothing else is ever contacted.
struct Pinned(crate::prepare::Connect);

impl reqwest::dns::Resolve for Pinned {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let name = name.as_str().to_ascii_lowercase();
        let ours = name.strip_suffix(self.0.domain.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
        // port 0: the client uses the URL's port
        let addresses: Vec<std::net::SocketAddr> = self.0.addresses.iter().map(|a| std::net::SocketAddr::new(a.ip(), 0)).collect();
        Box::pin(async move {
            if !ours {
                return Err(format!("'{name}' is outside the --vhost domain").into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The HTTP client every request goes through: no redirects followed, the timeout and
/// certificate choice from `opts`, and `proxy` if one is given. With no proxy, none is
/// used, not even one set in the environment, so the scan goes where the URL says.
pub fn build_client(opts: &Options, proxy: Option<&str>) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .redirect(if opts.follow_redirects { reqwest::redirect::Policy::limited(10) } else { reqwest::redirect::Policy::none() })
        .timeout(opts.timeout)
        .user_agent(concat!("fuzztally/", env!("CARGO_PKG_VERSION")))
        .danger_accept_invalid_certs(opts.insecure)
        .no_proxy();
    if let Some(c) = &opts.connect_to {
        b = b.dns_resolver(Arc::new(Pinned(c.clone())));
    }
    if let Some(p) = proxy {
        let ok_scheme = ["http://", "https://", "socks5://", "socks5h://"].iter().any(|s| p.starts_with(s));
        if !ok_scheme {
            return Err(format!("proxy '{p}' must start with http://, https://, socks5:// or socks5h://"));
        }
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| format!("proxy '{p}': {}", describe(&e)))?);
    }
    b.build().map_err(|e| describe(&e))
}

/// Sends each request once through `proxy` (the replay proxy), so a tool such as Burp
/// gets only the hits. Returns the failures as (url, reason).
pub async fn replay(requests: &[Request], opts: &Options, proxy: &str) -> Result<Vec<(String, String)>, String> {
    let client = build_client(opts, Some(proxy))?;
    let mut failed = Vec::new();
    // --rate covers the replay too
    let gate = Gate::new(opts.rate);
    for req in requests {
        // A path that needs the raw sender cannot go through the client without changing.
        if opts.raw_path && crate::rawsend::needs_raw(&req.url) {
            failed.push((req.url.clone(), "sent as written, which a replay proxy cannot do".into()));
            continue;
        }
        gate.wait().await;
        let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
            Ok(m) => m,
            Err(_) => {
                failed.push((req.url.clone(), format!("'{}' is not a valid HTTP method", req.method)));
                continue;
            }
        };
        let mut b = client.request(method, &req.url);
        for (k, v) in &req.headers {
            b = b.header(k, v);
        }
        if let Some(body) = &req.body {
            b = b.body(body.clone());
        }
        match b.send().await {
            Ok(mut resp) => while let Ok(Some(_)) = resp.chunk().await {},
            Err(e) => failed.push((req.url.clone(), describe(&e))),
        }
    }
    Ok(failed)
}

pub fn replay_blocking(requests: &[Request], opts: &Options, proxy: &str) -> Result<Vec<(String, String)>, String> {
    runtime()?.block_on(replay(requests, opts, proxy))
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_a_site_asks_for() {
        let now = httpdate::parse_http_date("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
        let wait = |after, reset| asked_wait(after, reset, now).map(|d| d.as_secs());
        assert_eq!(wait(Some("120"), None), Some(120));
        assert_eq!(wait(Some(" 7200 "), Some("1")), Some(7200), "a long wait is not read as none");
        assert_eq!(wait(Some("Wed, 21 Oct 2026 07:28:45 GMT"), None), Some(45));
        assert_eq!(wait(Some("Wed, 21 Oct 2026 07:00:00 GMT"), None), Some(0), "already over");
        assert_eq!(wait(None, Some("3")), Some(3));
        assert_eq!(wait(None, Some("1792567680")), None, "a clock time");
        assert_eq!(wait(Some("soon"), Some("3")), Some(3));
        assert_eq!(wait(None, None), None);
    }

    #[test]
    fn challenge_advice_never_helps_past_the_challenge() {
        let advice = CHALLENGE_ADVICE.to_lowercase();
        for word in ["cookie", "clearance", "user-agent", "browser", "address", "proxy"] {
            assert!(!advice.contains(word), "{word}");
        }
        assert!(advice.contains("owner") && advice.contains("--rate"));
    }
}
