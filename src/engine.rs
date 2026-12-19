//! The scan engine. It learns what "not found" looks like, sends every word, and gives
//! every word an outcome: nothing is dropped.
//!
//! - Calibration: random probes for each word shape, learned before the scan starts.
//! - Matching: a word is "not found" only if its whole fingerprint matches a cluster.
//! - Confirmation: a hit is asked for again, next to a random word of the same shape.
//! - Batches and drift: after each batch a random probe must still match a trusted
//!   cluster. If not, the target changed (a block or rate-limit page): wait until it is
//!   back, then do the batch again. Clusters learned during a batch are checked once more
//!   and retired if random words no longer produce them, so a passing block page never
//!   hides a real hit.
//! - Retries: words without a usable answer are tried again at the end, with backoff.
//! - Politeness: 429 and 503 slow everything down and honour Retry-After; if the site
//!   keeps refusing, the scan stops and says so.

use crate::cause::{self, Cause, Causes};
use crate::challenge;
use crate::cluster::{Cluster, Clusters};
use crate::cookies::Jar;
use crate::fingerprint::{Fingerprint, Response, distance};
use crate::insight::{self, Facts, Meta};
use crate::prepare::Plan;
use crate::request::Request;
use futures_util::StreamExt;
use futures_util::stream;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

/// Lists with at most this many words (extensions, methods) keep their real word in
/// calibration probes; longer lists are replaced by random words too.
const SMALL_LIST: usize = 16;
/// Calibration probe lengths, so length-dependent not-found pages are learned.
const PROBE_LENGTHS: [usize; 3] = [8, 14, 24];
/// A hit asked for twice must answer this close both times, or it is unstable.
const STABLE_DISTANCE: u32 = 12;
/// How many times a batch is done again because the target changed under it.
const BATCH_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone)]
pub struct Options {
    /// `--vhost`: connect every name under a domain to fixed addresses.
    pub connect_to: Option<crate::prepare::Connect>,
    pub concurrency: usize,
    pub timeout: Duration,
    /// Bodies are read up to this many bytes.
    pub max_body: usize,
    /// Rounds of retries for unanswered words, and extra tries for probes.
    pub retries: u32,
    /// Words per batch between drift checks. 0 picks max(1000, 50 x concurrency).
    pub batch: usize,
    /// Stop after this many refusals (429/503) in a row.
    pub max_refused: u32,
    /// How long to wait for a changed target to come back before stopping.
    pub recovery_wait: Duration,
    /// Send every request through this proxy (http://, https://, socks5:// or socks5h://).
    pub proxy: Option<String>,
    /// Accept any TLS certificate, as an intercepting proxy needs.
    pub insecure: bool,
    /// At most this many requests per second, over every request of the scan (probes and
    /// re-checks included). Backing off after 429/503 still slows down further.
    pub rate: Option<f64>,
    /// Each request waits a random time in this range before it is sent.
    pub delay: Option<(Duration, Duration)>,
    /// Stop the scan at this moment; what is left goes to the resume file.
    pub deadline: Option<Instant>,
    /// Follow redirects (up to 10) and report the page they end on.
    pub follow_redirects: bool,
    /// Stop after this many Cloudflare challenge or block pages in a row.
    pub max_challenged: u32,
    /// Keep the cookies a site sets and send them back to it (`--keep-cookies`). Shared
    /// by every job of a run, so a cookie from one folder reaches the next.
    pub jar: Option<Arc<Jar>>,
    /// Ask each hit which methods it allows, with an OPTIONS request.
    pub ask_options: bool,
    /// Send words the URL parser would change (`../x`, `%2e%2e/x`, `a#b`, `a\b`) as written,
    /// through the small sender in `rawsend`.
    pub raw_path: bool,
    /// Counters for a status line. Shared by every job of a run.
    pub progress: Option<Arc<Progress>>,
    /// Called for each hit as soon as its batch has been asked again, while the scan is
    /// still running. The final report is what counts: a page learned later can still
    /// explain a hit that was announced.
    pub on_hit: Option<LiveHit>,
}

/// A function that is told about hits as they pass their batch's re-check.
#[derive(Clone)]
pub struct LiveHit(Arc<dyn Fn(&WordResult) + Send + Sync>);

impl LiveHit {
    pub fn new(f: impl Fn(&WordResult) + Send + Sync + 'static) -> LiveHit {
        LiveHit(Arc::new(f))
    }
}

impl std::fmt::Debug for LiveHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveHit")
    }
}

/// Live counters, read by the status line while a scan runs.
#[derive(Debug, Default)]
pub struct Progress {
    /// Words in the job running now, and how many of them have a first answer.
    pub job_words: AtomicUsize,
    pub job_done: AtomicUsize,
    /// Jobs finished, and jobs known so far (recursion adds more as it goes).
    pub jobs_done: AtomicUsize,
    pub jobs_known: AtomicUsize,
    /// Every request sent, over all jobs.
    pub requests: AtomicU64,
    /// Hits that passed their batch's re-check, over all jobs (the final count can be
    /// lower: a page learned later can still explain one).
    pub hits: AtomicUsize,
    /// First tries that got no usable answer (they are retried later).
    pub errors: AtomicUsize,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            connect_to: None,
            concurrency: 20,
            timeout: Duration::from_secs(10),
            max_body: 1 << 20,
            retries: 3,
            batch: 0,
            max_refused: 50,
            recovery_wait: Duration::from_secs(60),
            proxy: None,
            insecure: false,
            rate: None,
            delay: None,
            deadline: None,
            follow_redirects: false,
            max_challenged: 8,
            jar: None,
            ask_options: false,
            raw_path: false,
            progress: None,
            on_hit: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub status: u16,
    pub raw_len: usize,
    pub content_type: String,
    pub title: Option<String>,
    pub redirect: Option<String>,
    /// Words and lines of the raw body, for filters and output.
    pub words: usize,
    pub lines: usize,
    /// The first 64 KB of the body, for `body ~ "..."` filters.
    pub body: String,
    /// False when the second request for this word failed, so it was seen only once.
    pub confirmed: bool,
    /// Milliseconds the first reply took, from sending to the end of the body.
    pub time_ms: u64,
    /// Reply headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// What the page says about itself.
    pub facts: Box<Facts>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Found(Hit),
    /// Matched a learned kind of not-found page (cluster id).
    NotFound { cluster: usize },
    /// Asked twice, answered differently: never reported as found.
    Unstable,
    /// No usable answer. The reason is kept.
    Unanswered(String),
    /// The scan stopped before this word was sent.
    NotTried,
}

/// What one reply looked like, kept as evidence. The hash is the SimHash of the reply
/// with the word cut out, so two replies with the same hash are the same page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub status: u16,
    pub size: usize,
    pub words: usize,
    pub lines: usize,
    pub hash: u64,
}

impl Evidence {
    fn of(fp: &Fingerprint) -> Evidence {
        Evidence { status: fp.status, size: fp.len, words: fp.words, lines: fp.lines, hash: fp.simhash }
    }
}

/// Why a hit was taken back, with what the first reply and the later one looked like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withdrawal {
    /// `recheck_is_not_found`, `recheck_mismatch` or `later_learned_as_not_found`.
    pub reason: &'static str,
    pub first: Evidence,
    /// The second look, when there was one (a not-found page learned later has none).
    pub later: Option<Evidence>,
}

#[derive(Debug, Clone)]
pub struct WordResult {
    pub index: usize,
    pub words: Vec<String>,
    pub request: Request,
    pub outcome: Outcome,
    /// Answered only after an end-of-scan retry round.
    pub retried: bool,
    /// Set when this word was a hit once and was taken back.
    pub withdrawn: Option<Withdrawal>,
    fingerprint: Option<Fingerprint>,
}

/// Times the not-found page changed in the middle of the scan, by what was going on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DriftEvents {
    /// Challenge or block pages were coming back.
    pub block_page: usize,
    /// The site was refusing with 429 or 503.
    pub rate_limit: usize,
    /// The page changed and nothing above explains it.
    pub page_changed: usize,
}

impl DriftEvents {
    pub fn total(&self) -> usize {
        self.block_page + self.rate_limit + self.page_changed
    }
}

pub struct Report {
    pub results: Vec<WordResult>,
    pub clusters: Clusters,
    pub requests: u64,
    pub warnings: Vec<String>,
    /// Replies that were Cloudflare challenge or block pages, not answers from the site.
    pub challenged: u64,
    /// Set when the scan stopped early, with the reason.
    pub stopped: Option<String>,
    /// Changes of the not-found page seen between batches.
    pub drift: DriftEvents,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub words: usize,
    pub found: usize,
    pub not_found: usize,
    pub kinds: usize,
    pub unstable: usize,
    pub unanswered: usize,
    pub not_tried: usize,
    /// Answered after a retry (counted in found or not found too).
    pub retried: usize,
}

impl Report {
    pub fn tally(&self) -> Tally {
        let mut t = Tally { words: self.results.len(), ..Tally::default() };
        let mut kinds = HashSet::new();
        for r in &self.results {
            match &r.outcome {
                Outcome::Found(_) => t.found += 1,
                Outcome::NotFound { cluster } => {
                    t.not_found += 1;
                    kinds.insert(*cluster);
                }
                Outcome::Unstable => t.unstable += 1,
                Outcome::Unanswered(_) => t.unanswered += 1,
                Outcome::NotTried => t.not_tried += 1,
            }
            if r.retried {
                t.retried += 1;
            }
        }
        t.kinds = kinds.len();
        t
    }

    /// Why the words that are not settled are not: one cause for each.
    pub fn causes(&self) -> Causes {
        let mut c = Causes::default();
        for r in &self.results {
            match &r.outcome {
                Outcome::Unanswered(why) => c.add(cause::classify(why)),
                Outcome::Unstable => c.add(Cause::Unstable),
                Outcome::NotTried => c.add(Cause::NotTried),
                Outcome::Found(_) | Outcome::NotFound { .. } => {}
            }
        }
        c
    }

    /// Hits that were taken back, with the evidence.
    pub fn withdrawn(&self) -> impl Iterator<Item = (&WordResult, &Withdrawal)> {
        self.results.iter().filter_map(|r| r.withdrawn.as_ref().map(|w| (r, w)))
    }

    pub fn found(&self) -> impl Iterator<Item = (&WordResult, &Hit)> {
        self.results.iter().filter_map(|r| match &r.outcome {
            Outcome::Found(h) => Some((r, h)),
            _ => None,
        })
    }

    /// Word indexes still to do: unanswered, unstable or not tried. This is what a resume
    /// file holds.
    pub fn pending(&self) -> Vec<usize> {
        self.results
            .iter()
            .filter(|r| matches!(r.outcome, Outcome::Unanswered(_) | Outcome::Unstable | Outcome::NotTried))
            .map(|r| r.index)
            .collect()
    }
}

/// True for outcomes that deserve another try.
fn needs_retry(o: &Outcome) -> bool {
    matches!(o, Outcome::Unanswered(_) | Outcome::Unstable)
}

/// How final an answer is: a later try replaces an earlier one only if it ranks higher.
fn rank(o: &Outcome) -> u8 {
    match o {
        Outcome::NotTried => 0,
        Outcome::Unanswered(_) => 1,
        Outcome::Unstable => 2,
        Outcome::Found(h) if !h.confirmed => 3,
        Outcome::Found(_) | Outcome::NotFound { .. } => 4,
    }
}

/// Calibration is learned per shape of the word that goes into the probe marker.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ShapeKey {
    ext: Option<String>,
    slash: bool,
    /// For the other markers: the real word index when its list is small, else random.
    fixed: Vec<Option<usize>>,
}

/// (extension, trailing slash, length of the base word)
fn word_shape(w: &str) -> (Option<String>, bool, usize) {
    let slash = w.ends_with('/');
    let core = w.trim_end_matches('/');
    let ext = core.rsplit_once('.').and_then(|(base, e)| {
        (!base.is_empty() && (1..=5).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| e.to_ascii_lowercase())
    });
    let base_len = match &ext {
        Some(e) => core.len() - e.len() - 1,
        None => core.len(),
    };
    (ext, slash, base_len)
}

fn random_word(ext: Option<&str>, slash: bool, len: usize) -> String {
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
fn strip_list(req: &Request, words: &[String]) -> Vec<String> {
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
    v.extend(words.iter().cloned());
    v
}

/// The reply to random `probe` words as it would read for `words`: each random word that
/// the reply shows is replaced by the word in the same place, also where the page shows it
/// in capitals or with a capital first letter. Random words are lower-case letters and
/// digits (with the word's extension or slash), so no other text of the reply can change.
fn with_words(r: &Response, probe: &[String], words: &[String]) -> Response {
    fn capital(s: &str) -> String {
        let mut c = s.chars();
        c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
    }
    let mut out = r.clone();
    for (p, w) in probe.iter().zip(words) {
        if p == w {
            continue;
        }
        for (from, to) in [(p.clone(), w.clone()), (p.to_uppercase(), w.to_uppercase()), (capital(p), capital(w))] {
            out.body = out.body.replace(&from, &to);
            out.location = out.location.map(|l| l.replace(&from, &to));
        }
    }
    out
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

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

const CHALLENGE_ADVICE: &str = "fuzztally does not solve challenges. If you are allowed to test this site: open it in a browser, then pass that browser's cf_clearance cookie and its User-Agent with --cookie 'cf_clearance=...' -A '...' (the clearance only works with the same User-Agent and IP address), or ask the site's owner to allow this client, or lower --rate.";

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

/// Spaces requests out. Refusals double the gap and pause for Retry-After; every good
/// answer halves the gap again.
struct Gate {
    state: Mutex<GateState>,
}

struct GateState {
    /// Never closer than this: 1 / --rate.
    min_gap: Duration,
    gap: Duration,
    next: Instant,
    pause_until: Instant,
    refused_streak: u32,
}

impl Gate {
    fn new(rate: Option<f64>) -> Gate {
        let now = Instant::now();
        let min_gap = rate.filter(|r| *r > 0.0).map_or(Duration::ZERO, |r| Duration::from_secs_f64(1.0 / r));
        Gate { state: Mutex::new(GateState { min_gap, gap: Duration::ZERO, next: now, pause_until: now, refused_streak: 0 }) }
    }

    /// The moment this request may go. Slots are handed out one by one, each at least the
    /// gap after the one before, so the cap holds however many requests are in flight.
    async fn wait(&self) {
        let slot = {
            let mut s = self.state.lock().unwrap();
            let start = Instant::now().max(s.next).max(s.pause_until);
            s.next = start + s.gap.max(s.min_gap);
            start
        };
        // a slot that is already due is not waited for: even a zero wait goes through the
        // timer, which on some systems (Windows) wakes up only at its next tick
        if slot > Instant::now() {
            tokio::time::sleep_until(slot.into()).await;
        }
    }

    fn ok(&self) {
        let mut s = self.state.lock().unwrap();
        s.gap /= 2;
        if s.gap < Duration::from_millis(1) {
            s.gap = Duration::ZERO;
        }
        s.refused_streak = 0;
    }

    /// Returns how many refusals came in a row.
    fn refused(&self, retry_after: Option<Duration>) -> u32 {
        let mut s = self.state.lock().unwrap();
        s.gap = (s.gap * 2).max(Duration::from_millis(20)).min(Duration::from_secs(1));
        let pause = retry_after.unwrap_or(Duration::from_secs(1)).min(Duration::from_secs(60));
        s.pause_until = s.pause_until.max(Instant::now() + pause);
        s.refused_streak += 1;
        s.refused_streak
    }

    fn slow_down(&self) {
        let mut s = self.state.lock().unwrap();
        s.gap = (s.gap * 2).max(Duration::from_millis(100)).min(Duration::from_secs(1));
    }
}

struct Engine {
    plan: Plan,
    client: reqwest::Client,
    opts: Options,
    /// The marker that gets random words in probes: the first one used in the URL.
    probe_marker: usize,
    clusters: Mutex<Clusters>,
    /// Which word shape produced each cluster, to check it again later.
    cluster_shapes: Mutex<HashMap<usize, ShapeKey>>,
    calibrated: Mutex<HashMap<ShapeKey, Arc<OnceCell<()>>>>,
    requests: AtomicU64,
    warnings: Mutex<Vec<String>>,
    gate: Gate,
    stop: AtomicBool,
    stop_reason: Mutex<Option<String>>,
    /// True while learning before the scan: those clusters are trusted.
    learning_trusted: AtomicBool,
    /// Calibration probes that got an answer, and the last failure reason.
    calibration_answers: AtomicU64,
    last_error: Mutex<Option<String>>,
    /// True during the end-of-scan retry rounds, which the status line does not count
    /// as new words.
    retrying: AtomicBool,
    /// Cloudflare challenge or block pages seen, and how many in a row right now.
    challenged: AtomicU64,
    challenge_streak: AtomicU32,
    /// Requests refused with 429 or 503, in all.
    refusals: AtomicU64,
    /// Changes of the not-found page seen between batches (block page, rate limit, other).
    drift_events: Mutex<DriftEvents>,
}

impl Engine {
    fn words_of(&self, idx: &[usize]) -> Vec<String> {
        self.plan.lists.iter().zip(idx).map(|(l, &i)| l.words[i].clone()).collect()
    }

    fn build(&self, words: &[String]) -> Request {
        let a: Vec<(&str, &str)> =
            self.plan.specs.iter().zip(words).map(|(s, w)| (s.name.as_str(), w.as_str())).collect();
        self.plan.template.build(&a)
    }

    fn shape_key(&self, idx: &[usize]) -> ShapeKey {
        let word = &self.plan.lists[self.probe_marker].words[idx[self.probe_marker]];
        let (ext, slash, _) = word_shape(word);
        let fixed = idx
            .iter()
            .enumerate()
            .map(|(i, &w)| (i != self.probe_marker && self.plan.lists[i].words.len() <= SMALL_LIST).then_some(w))
            .collect();
        ShapeKey { ext, slash, fixed }
    }

    fn probe_words(&self, key: &ShapeKey, len: usize) -> Vec<String> {
        (0..self.plan.specs.len())
            .map(|i| {
                if i == self.probe_marker {
                    random_word(key.ext.as_deref(), key.slash, len)
                } else if let Some(w) = key.fixed[i] {
                    self.plan.lists[i].words[w].clone()
                } else {
                    random_word(None, false, 10)
                }
            })
            .collect()
    }

    fn halt(&self, reason: String) {
        let mut r = self.stop_reason.lock().unwrap();
        if r.is_none() {
            *r = Some(reason);
        }
        self.stop.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn warn(&self, msg: String) {
        let mut w = self.warnings.lock().unwrap();
        if !w.contains(&msg) {
            w.push(msg);
        }
    }

    /// One request. 429 and 503 count as "no usable answer" and slow the scan down.
    async fn fetch(&self, req: &Request) -> Result<Response, String> {
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|_| format!("'{}' is not a valid HTTP method", req.method))?;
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
            tokio::time::sleep(lo + Duration::from_millis(fastrand::u64(0..=span))).await;
        }
        self.gate.wait().await;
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
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        self.conclude(sent, status, headers, landed, host, Body::Net(resp)).await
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
        self.conclude(sent, reply.status, headers, None, host, Body::Done(reply.body)).await
    }

    /// What is done with every reply, however it arrived: its facts, cookies, Cloudflare
    /// challenges, refusals, and the body.
    async fn conclude(
        &self,
        sent: Instant,
        status: u16,
        headers: Vec<(String, String)>,
        landed: Option<String>,
        host: String,
        mut resp: Body,
    ) -> Result<Response, String> {
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
        let retry_after = header("retry-after")
            // the IETF draft header, also in seconds; large numbers would be a clock time
            .or_else(|| header("ratelimit-reset"))
            .and_then(|v| v.trim().parse::<u64>().ok().filter(|s| *s <= 3600))
            .map(Duration::from_secs);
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
            let bytes = self.read_any(&mut resp).await?;
            let text = String::from_utf8_lossy(&bytes);
            if let Some(kind) = challenge::detect(status, server.as_deref(), mitigated.as_deref(), &text) {
                return Err(self.challenged(kind, status));
            }
            early = Some(bytes);
        }
        if status == 429 || status == 503 {
            self.refusals.fetch_add(1, Ordering::Relaxed);
            let streak = self.gate.refused(retry_after);
            if streak >= self.opts.max_refused {
                self.halt(format!(
                    "the site refused {streak} requests in a row (HTTP {status}); stopped so as not to push it"
                ));
            }
            return Err(format!("{} {status}", cause::REFUSED));
        }
        let body = match early {
            Some(b) => b,
            None => self.read_any(&mut resp).await?,
        };
        self.gate.ok();
        self.challenge_streak.store(0, Ordering::Relaxed);
        Ok(Response {
            status,
            content_type,
            location,
            raw_len: body.len(),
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
    async fn fetch_retry(&self, req: &Request) -> Result<Response, String> {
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

    fn learn(&self, fp: &Fingerprint, source: &'static str, key: &ShapeKey) {
        let trusted = self.learning_trusted.load(Ordering::SeqCst);
        let (id, new) = self.clusters.lock().unwrap().learn(fp, source, trusted);
        if new {
            self.cluster_shapes.lock().unwrap().insert(id, key.clone());
        }
    }

    fn note_marker_in_body(&self, body: &str) {
        for s in &self.plan.specs {
            if body.contains(&s.name) {
                self.warn(format!(
                    "the target's own not-found page contains the text '{}'; if that is in the URL on purpose, pick another marker with --marker",
                    s.name
                ));
            }
        }
    }

    async fn calibrate(&self, key: &ShapeKey) {
        let cell = self.calibrated.lock().unwrap().entry(key.clone()).or_default().clone();
        cell.get_or_init(|| async {
            for len in PROBE_LENGTHS {
                let words = self.probe_words(key, len);
                let req = self.build(&words);
                match self.fetch_retry(&req).await {
                    Ok(r) => {
                        self.calibration_answers.fetch_add(1, Ordering::Relaxed);
                        self.note_marker_in_body(&r.body);
                        let fp = Fingerprint::of(&r, &refs(&strip_list(&req, &words)));
                        self.learn(&fp, "calibration", key);
                    }
                    // no point in more probes for this shape if one got nothing back
                    Err(_) => break,
                }
            }
        })
        .await;
    }

    /// A random word of this shape still lands on a trusted not-found page.
    async fn probe_trusted(&self, key: &ShapeKey) -> bool {
        let words = self.probe_words(key, 12);
        let req = self.build(&words);
        match self.fetch_retry(&req).await {
            Ok(r) => {
                let fp = Fingerprint::of(&r, &refs(&strip_list(&req, &words)));
                self.clusters.lock().unwrap().find_trusted(&fp).is_some()
            }
            Err(_) => false,
        }
    }

    /// After a change was seen: probe with growing pauses until the target is back.
    async fn wait_for_recovery(&self, key: &ShapeKey) -> bool {
        let deadline = Instant::now() + self.opts.recovery_wait;
        let mut pause = Duration::from_millis(250);
        while Instant::now() < deadline && !self.stopped() {
            tokio::time::sleep(pause).await;
            if self.probe_trusted(key).await {
                return true;
            }
            pause = (pause * 2).min(Duration::from_secs(2));
        }
        false
    }

    /// Clusters learned since `first_new`: kept (and trusted) only if random words still
    /// produce them now. Returns the ids retired.
    async fn verify_new_clusters(&self, first_new: usize) -> Vec<usize> {
        let new: Vec<(usize, ShapeKey)> = {
            let shapes = self.cluster_shapes.lock().unwrap();
            let c = self.clusters.lock().unwrap();
            c.list[first_new.min(c.list.len())..]
                .iter()
                .filter(|cl| cl.active)
                .filter_map(|cl| shapes.get(&cl.id).map(|k| (cl.id, k.clone())))
                .collect()
        };
        let mut retired = Vec::new();
        for (id, key) in new {
            let mut seen = false;
            for _ in 0..2 {
                let words = self.probe_words(&key, 12);
                let req = self.build(&words);
                if let Ok(r) = self.fetch_retry(&req).await {
                    let fp = Fingerprint::of(&r, &refs(&strip_list(&req, &words)));
                    if self.clusters.lock().unwrap().list[id].matches(&fp) {
                        seen = true;
                        break;
                    }
                }
            }
            let mut c = self.clusters.lock().unwrap();
            if seen {
                c.list[id].trusted = true;
            } else {
                c.list[id].active = false;
                retired.push(id);
            }
        }
        retired
    }

    fn find(&self, fp: &Fingerprint) -> Option<usize> {
        self.clusters.lock().unwrap().find(fp)
    }

    /// Asks once more for every hit of a finished batch. A hit stays only if the new
    /// reply is the same page; if it is a known not-found page the word is not found; if
    /// it differs, the word becomes unstable and is retried later. If the request
    /// itself fails, the hit stays but is marked as not fully confirmed.
    async fn reverify_hits(&self, results: &mut [WordResult]) {
        let jobs: Vec<(usize, Request, Vec<String>)> = results
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r.outcome, Outcome::Found(_)) && r.fingerprint.is_some())
            .map(|(i, r)| (i, r.request.clone(), r.words.clone()))
            .collect();
        let checks: Vec<(usize, Option<Fingerprint>)> = stream::iter(jobs)
            .map(|(i, req, words)| async move {
                let strip = strip_list(&req, &words);
                let fp = self.fetch_retry(&req).await.ok().map(|r| Fingerprint::of(&r, &refs(&strip)));
                (i, fp)
            })
            .buffer_unordered(self.opts.concurrency.max(1))
            .collect()
            .await;
        for (i, later) in checks {
            let Some(first) = results[i].fingerprint.clone() else { continue };
            match later {
                None => {
                    if let Outcome::Found(h) = &mut results[i].outcome {
                        h.confirmed = false;
                    }
                }
                Some(fp) => {
                    let withdrawn = |reason| Some(Withdrawal { reason, first: Evidence::of(&first), later: Some(Evidence::of(&fp)) });
                    if let Some(cluster) = self.find(&fp) {
                        results[i].outcome = Outcome::NotFound { cluster };
                        results[i].withdrawn = withdrawn("recheck_is_not_found");
                    } else if fp.status != first.status || distance(first.simhash, fp.simhash) > STABLE_DISTANCE {
                        results[i].outcome = Outcome::Unstable;
                        results[i].withdrawn = withdrawn("recheck_mismatch");
                    }
                }
            }
        }
    }

    fn result(&self, index: usize, outcome: Outcome) -> WordResult {
        let words = self.words_of(&self.plan.combos.get(index));
        WordResult { index, request: self.build(&words), words, outcome, retried: false, withdrawn: None, fingerprint: None }
    }

    async fn scan_one(&self, index: usize) -> WordResult {
        let idx = self.plan.combos.get(index);
        let words = self.words_of(&idx);
        let request = self.build(&words);
        let done = |outcome, fingerprint| WordResult {
            index,
            words: words.clone(),
            request: request.clone(),
            outcome,
            retried: false,
            withdrawn: None,
            fingerprint,
        };
        if self.stopped() {
            return done(Outcome::NotTried, None);
        }
        let strip = strip_list(&request, &words);
        let key = self.shape_key(&idx);
        self.calibrate(&key).await;

        let first = match self.fetch(&request).await {
            Ok(r) => r,
            Err(e) => return done(Outcome::Unanswered(e), None),
        };
        let fp = Fingerprint::of(&first, &refs(&strip));
        if let Some(cluster) = self.find(&fp) {
            return done(Outcome::NotFound { cluster }, Some(fp));
        }

        // Looks like a hit. Ask again, and ask for a random word of the same shape: if the
        // random word looks the same, it is a not-found page we had not learned yet.
        let (_, _, base_len) = word_shape(&words[self.probe_marker]);
        let probe = self.probe_words(&key, base_len.max(10));
        let probe_request = self.build(&probe);
        let probe_strip = strip_list(&probe_request, &probe);
        let (again, random) = tokio::join!(self.fetch_retry(&request), self.fetch_retry(&probe_request));
        if let Ok(r) = &random {
            let pfp = Fingerprint::of(r, &refs(&probe_strip));
            if self.find(&pfp).is_none() {
                self.learn(&pfp, "confirmation", &key);
            }
        }
        if let Some(cluster) = self.find(&fp) {
            return done(Outcome::NotFound { cluster }, Some(fp));
        }
        // The word may also be ordinary text of the not-found page ("no page called X on
        // this server", for the word `server`). Cutting the word out then cuts that text
        // too, and the reply stops looking like the random word's. So the random word's
        // reply is also compared with the word put where the random word was: if they
        // match, this reply is the not-found page showing the word.
        if let Ok(r) = &random
            && let Some(cluster) = self.find(&Fingerprint::of(r, &refs(&probe_strip)))
        {
            let shown = Fingerprint::of(&with_words(r, &probe, &words), &refs(&strip));
            if Cluster::new(cluster, &shown, "confirmation", false).matches(&fp) {
                return done(Outcome::NotFound { cluster }, Some(fp));
            }
        }

        let mut facts = insight::read(&request.url, first.status, &first.content_type, &first.meta, &first.body);
        if self.opts.ask_options && !self.stopped() {
            let ask = Request { method: "OPTIONS".into(), body: None, ..request.clone() };
            if let Ok(r) = self.fetch_retry(&ask).await {
                facts.allow = r.meta.allow.as_deref().map(insight::allow_list).unwrap_or_default();
            }
        }
        let hit = |confirmed| Hit {
            status: first.status,
            raw_len: first.raw_len,
            content_type: fp.content_type.clone(),
            title: fp.title.clone(),
            redirect: first.location.clone(),
            words: first.body.split_whitespace().count(),
            lines: first.body.lines().count(),
            body: first.body.chars().take(64 * 1024).collect(),
            confirmed,
            time_ms: first.elapsed_ms,
            facts: Box::new(facts.clone()),
            headers: first.meta.all.clone(),
        };
        match again {
            Err(_) => done(Outcome::Found(hit(false)), Some(fp.clone())),
            Ok(r2) => {
                let fp2 = Fingerprint::of(&r2, &refs(&strip));
                if fp2.status != fp.status
                    || distance(fp.simhash, fp2.simhash) > STABLE_DISTANCE
                    || self.find(&fp2).is_some()
                {
                    done(Outcome::Unstable, Some(fp.clone()))
                } else {
                    done(Outcome::Found(hit(true)), Some(fp.clone()))
                }
            }
        }
    }
}

async fn run_words(engine: &Arc<Engine>, indices: &[usize]) -> Result<Vec<WordResult>, String> {
    let mut out = Vec::with_capacity(indices.len());
    let mut jobs = stream::iter(indices.to_vec())
        .map(|n| {
            let e = engine.clone();
            tokio::spawn(async move { e.scan_one(n).await })
        })
        .buffer_unordered(engine.opts.concurrency.max(1));
    while let Some(joined) = jobs.next().await {
        let r = joined.map_err(|e| format!("internal error: {e}"))?;
        if let Some(p) = &engine.opts.progress
            && !engine.retrying.load(Ordering::Relaxed)
        {
            p.job_done.fetch_add(1, Ordering::Relaxed);
            if matches!(r.outcome, Outcome::Unanswered(_)) {
                p.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        out.push(r);
    }
    Ok(out)
}

/// Runs words in batches, checking after each batch that the target has not changed.
async fn run_batches(engine: &Arc<Engine>, indices: &[usize]) -> Result<Vec<WordResult>, String> {
    let size = match engine.opts.batch {
        0 => (engine.opts.concurrency * 50).max(1000),
        n => n,
    };
    let mut out: Vec<WordResult> = Vec::with_capacity(indices.len());
    for batch in indices.chunks(size) {
        if engine.stopped() {
            out.extend(batch.iter().map(|&n| engine.result(n, Outcome::NotTried)));
            continue;
        }
        let key = engine.shape_key(&engine.plan.combos.get(batch[0]));
        let mut attempt = 0;
        loop {
            let first_new = engine.clusters.lock().unwrap().list.len();
            let (challenged_before, refused_before) =
                (engine.challenged.load(Ordering::Relaxed), engine.refusals.load(Ordering::Relaxed));
            let mut results = run_words(engine, batch).await?;
            if engine.stopped() {
                out.extend(results);
                break;
            }
            let drifted = !engine.probe_trusted(&key).await;
            if drifted {
                {
                    let mut d = engine.drift_events.lock().unwrap();
                    if engine.challenged.load(Ordering::Relaxed) > challenged_before {
                        d.block_page += 1;
                    } else if engine.refusals.load(Ordering::Relaxed) > refused_before {
                        d.rate_limit += 1;
                    } else {
                        d.page_changed += 1;
                    }
                }
                engine.gate.slow_down();
                engine.warn("the target's not-found page changed during the scan (a block or rate-limit page?); slowed down and checked the affected words again".into());
                if !engine.wait_for_recovery(&key).await {
                    engine.halt(format!(
                        "the target's not-found page changed and did not change back within {} s",
                        engine.opts.recovery_wait.as_secs()
                    ));
                    let why = cause::CHANGED;
                    out.extend(batch.iter().map(|&n| engine.result(n, Outcome::Unanswered(why.into()))));
                    break;
                }
            }
            let retired = engine.verify_new_clusters(first_new).await;
            if !drifted && retired.is_empty() {
                // Two requests that both landed inside a block window agree with each
                // other, so every hit is asked once more now that the target looks normal.
                engine.reverify_hits(&mut results).await;
                if let Some(p) = &engine.opts.progress {
                    let hits = results.iter().filter(|r| matches!(r.outcome, Outcome::Found(_))).count();
                    p.hits.fetch_add(hits, Ordering::Relaxed);
                }
                if let Some(LiveHit(announce)) = &engine.opts.on_hit {
                    for r in results.iter().filter(|r| matches!(r.outcome, Outcome::Found(_))) {
                        announce(r);
                    }
                }
                out.extend(results);
                break;
            }
            attempt += 1;
            if attempt >= BATCH_ATTEMPTS {
                let why = cause::KEPT_CHANGING;
                out.extend(batch.iter().map(|&n| engine.result(n, Outcome::Unanswered(why.into()))));
                break;
            }
        }
    }
    Ok(out)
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
        let addresses: Vec<std::net::SocketAddr> =
            self.0.addresses.iter().map(|a| std::net::SocketAddr::new(a.ip(), 0)).collect();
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

/// Sends single requests with everything a scan has: the rate limit, delays, cookies,
/// retries with backoff, refusal handling and Cloudflare recognition. Used by the steps
/// that are not a wordlist scan (parameter discovery).
pub struct Prober {
    engine: Arc<Engine>,
}

impl Prober {
    /// Must be called inside the async runtime: Ctrl-C stops the sending, as in a scan.
    pub async fn new(opts: Options) -> Result<Prober, String> {
        let client = build_client(&opts, opts.proxy.as_deref())?;
        let spec = crate::marker::WordlistSpec { path: String::new(), name: "TALLY".into() };
        let plan = Plan {
            template: crate::request::Template { method: "GET".into(), url: "http://localhost/".into(), headers: vec![], body: None },
            specs: vec![spec],
            lists: vec![crate::wordlist::Wordlist { words: vec![], duplicates_removed: 0 }],
            combos: crate::wordlist::Combos::new(vec![0], crate::wordlist::Mode::Clusterbomb),
            total: 0,
            warnings: vec![],
            targets: vec![],
            connect: None,
        };
        let rate = opts.rate;
        let prober = Prober {
            engine: Arc::new(Engine {
                plan,
                client,
                opts,
                probe_marker: 0,
                clusters: Mutex::new(Clusters::default()),
                cluster_shapes: Mutex::new(HashMap::new()),
                calibrated: Mutex::new(HashMap::new()),
                requests: AtomicU64::new(0),
                warnings: Mutex::new(Vec::new()),
                gate: Gate::new(rate),
                stop: AtomicBool::new(false),
                stop_reason: Mutex::new(None),
                learning_trusted: AtomicBool::new(false),
                calibration_answers: AtomicU64::new(0),
                last_error: Mutex::new(None),
                retrying: AtomicBool::new(false),
                challenged: AtomicU64::new(0),
                challenge_streak: AtomicU32::new(0),
                refusals: AtomicU64::new(0),
                drift_events: Mutex::new(DriftEvents::default()),
            }),
        };
        let e = prober.engine.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                e.halt("stopped with Ctrl-C".into());
            }
        });
        Ok(prober)
    }

    /// One request, tried again with a short backoff if it gets no usable answer.
    pub async fn send(&self, req: &Request) -> Result<Response, String> {
        if let Some(why) = self.stopped() {
            return Err(format!("{} {why}", cause::STOPPED));
        }
        self.engine.fetch_retry(req).await
    }

    /// Why sending stopped (too many refusals, a time limit, Ctrl-C), if it did.
    pub fn stopped(&self) -> Option<String> {
        self.engine.stopped().then(|| self.engine.stop_reason.lock().unwrap().clone().unwrap_or_else(|| "stopped".into()))
    }

    /// Requests sent so far, retries included.
    pub fn requests(&self) -> u64 {
        self.engine.requests.load(Ordering::Relaxed)
    }

    /// Notes the engine collected (challenge pages and the like).
    pub fn warnings(&self) -> Vec<String> {
        self.engine.warnings.lock().unwrap().clone()
    }
}

/// Scans `indices` (all words when `None`).
pub async fn scan(plan: Plan, opts: Options, indices: Option<Vec<usize>>) -> Result<Report, String> {
    let client = build_client(&opts, opts.proxy.as_deref())?;
    let opts_rate = opts.rate;
    let probe_marker = plan.specs.iter().position(|s| plan.template.url.contains(&s.name)).unwrap_or(0);
    let indices: Vec<usize> = indices.unwrap_or_else(|| (0..plan.total).collect());
    let engine = Arc::new(Engine {
        plan,
        client,
        opts,
        probe_marker,
        clusters: Mutex::new(Clusters::default()),
        cluster_shapes: Mutex::new(HashMap::new()),
        calibrated: Mutex::new(HashMap::new()),
        requests: AtomicU64::new(0),
        warnings: Mutex::new(Vec::new()),
        gate: Gate::new(opts_rate),
        stop: AtomicBool::new(false),
        stop_reason: Mutex::new(None),
        learning_trusted: AtomicBool::new(true),
        calibration_answers: AtomicU64::new(0),
        last_error: Mutex::new(None),
        retrying: AtomicBool::new(false),
        challenged: AtomicU64::new(0),
        challenge_streak: AtomicU32::new(0),
        refusals: AtomicU64::new(0),
        drift_events: Mutex::new(DriftEvents::default()),
    });
    if let Some(p) = &engine.opts.progress {
        p.job_words.store(indices.len(), Ordering::Relaxed);
        p.job_done.store(0, Ordering::Relaxed);
    }
    let deadline = engine.opts.deadline.map(|at| {
        let e = engine.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(at.into()).await;
            e.halt("the time limit (--max-time) was reached".into());
        })
    });

    let ctrl_c = {
        let e = engine.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                e.halt("stopped with Ctrl-C".into());
            }
        })
    };

    // Learn every word shape before the scan, so those clusters are trusted.
    let mut keys: Vec<ShapeKey> = Vec::new();
    let mut seen = HashSet::new();
    for &n in &indices {
        let k = engine.shape_key(&engine.plan.combos.get(n));
        if seen.insert(k.clone()) {
            keys.push(k);
        }
    }
    for k in &keys {
        engine.calibrate(k).await;
    }
    engine.learning_trusted.store(false, Ordering::SeqCst);

    let mut results = if engine.calibration_answers.load(Ordering::Relaxed) == 0 && !indices.is_empty() {
        let why = engine.last_error.lock().unwrap().clone().unwrap_or_else(|| "no reply".into());
        let advice = if engine.challenged.load(Ordering::Relaxed) > 0 { format!(". {CHALLENGE_ADVICE}") } else { String::new() };
        engine.halt(format!("the target did not answer any calibration request ({why}){advice}"));
        indices.iter().map(|&n| engine.result(n, Outcome::Unanswered(why.clone()))).collect()
    } else {
        run_batches(&engine, &indices).await?
    };

    engine.retrying.store(true, Ordering::Relaxed);
    // Retry rounds for words that are not settled: no usable answer, or asked twice and
    // answered differently (a block page or a changing target in between).
    for round in 0..engine.opts.retries {
        if engine.stopped() {
            break;
        }
        let pending: Vec<usize> = results.iter().filter(|r| needs_retry(&r.outcome)).map(|r| r.index).collect();
        if pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250 << round.min(4))).await;
        let again = run_batches(&engine, &pending).await?;
        let mut by_index: HashMap<usize, WordResult> = again.into_iter().map(|r| (r.index, r)).collect();
        for r in &mut results {
            if let Some(mut new) = by_index.remove(&r.index) {
                // keep the older answer unless the new one is better
                if rank(&new.outcome) <= rank(&r.outcome) {
                    continue;
                }
                new.retried = true;
                *r = new;
            }
        }
    }
    ctrl_c.abort();
    if let Some(d) = deadline {
        d.abort();
    }

    results.sort_by_key(|r| r.index);
    // Final pass: clusters learned late may explain hits recorded early.
    let clusters = engine.clusters.lock().unwrap().clone();
    for r in &mut results {
        if let (Outcome::Found(_), Some(fp)) = (&r.outcome, &r.fingerprint)
            && let Some(cluster) = clusters.find(fp)
        {
            r.withdrawn = Some(Withdrawal { reason: "later_learned_as_not_found", first: Evidence::of(fp), later: None });
            r.outcome = Outcome::NotFound { cluster };
        }
    }
    let warnings = engine.warnings.lock().unwrap().clone();
    let stopped = engine.stop_reason.lock().unwrap().clone();
    Ok(Report {
        results,
        clusters,
        requests: engine.requests.load(Ordering::Relaxed),
        warnings,
        challenged: engine.challenged.load(Ordering::Relaxed),
        stopped,
        drift: *engine.drift_events.lock().unwrap(),
    })
}

/// A bare result for tests of code that only looks at the request.
#[doc(hidden)]
pub fn test_result(request: Request) -> WordResult {
    WordResult {
        index: 0,
        words: vec![],
        request,
        outcome: Outcome::NotTried,
        retried: false,
        withdrawn: None,
        fingerprint: None,
    }
}

pub fn scan_blocking(plan: Plan, opts: Options, indices: Option<Vec<usize>>) -> Result<Report, String> {
    runtime()?.block_on(scan(plan, opts, indices))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_gate_with_no_rate_never_waits_on_a_timer() {
        // On Windows even a sleep that is already due waits for the next timer tick, about
        // 15 ms, for every request. A runtime without timers fails the moment anything
        // sleeps, so a due slot must not.
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            let gate = Gate::new(None);
            for _ in 0..100 {
                gate.wait().await;
            }
        });
    }

    #[test]
    fn a_gate_with_a_rate_still_spaces_requests() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let took = rt.block_on(async {
            let gate = Gate::new(Some(100.0));
            let start = Instant::now();
            for _ in 0..11 {
                gate.wait().await;
            }
            start.elapsed()
        });
        // 11 requests at 100 a second: the last one goes 100 ms after the first
        assert!(took >= Duration::from_millis(95), "{took:?}");
    }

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
        };
        let out = with_words(&r, &["q7x2k9a1b0".into(), "same".into()], &["server".into(), "same".into()]);
        assert_eq!(out.body, "server, Server, SERVER, serverserver and page");
        assert_eq!(out.location.as_deref(), Some("/login?next=/server"));
    }

    #[test]
    fn strip_list_has_url_path_and_words() {
        let r = Request { method: "GET".into(), url: "https://h.test/api/js?x=1".into(), headers: vec![], body: None };
        assert_eq!(
            strip_list(&r, &["js".into()]),
            vec!["https://h.test/api/js?x=1", "/api/js?x=1", "/api/js", "h.test", "js"]
        );
    }

    #[test]
    fn shapes() {
        assert_eq!(word_shape("admin"), (None, false, 5));
        assert_eq!(word_shape("config.php"), (Some("php".into()), false, 6));
        assert_eq!(word_shape("backup/"), (None, true, 6));
        assert_eq!(word_shape(".htaccess"), (None, false, 9));
        assert_eq!(word_shape("a.verylongext"), (None, false, 13));
        assert_eq!(word_shape("Old.PHP"), (Some("php".into()), false, 3));
    }

    #[test]
    fn random_word_shape() {
        let w = random_word(Some("bak"), true, 8);
        assert_eq!(w.len(), 8 + 4 + 1);
        assert!(w.ends_with(".bak/"));
        assert_eq!(word_shape(&w), (Some("bak".into()), true, 8));
    }

    #[tokio::test]
    async fn gate_backs_off_and_recovers() {
        let g = Gate::new(None);
        assert_eq!(g.refused(Some(Duration::ZERO)), 1);
        assert_eq!(g.refused(Some(Duration::ZERO)), 2);
        assert!(g.state.lock().unwrap().gap >= Duration::from_millis(40));
        for _ in 0..12 {
            g.ok();
        }
        let s = g.state.lock().unwrap();
        assert_eq!(s.gap, Duration::ZERO);
        assert_eq!(s.refused_streak, 0);
    }
}
