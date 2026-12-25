//! What a scan is asked to do, and what it says about every word.

use crate::cause::{self, Cause, Causes};
use crate::cluster::Clusters;
use crate::cookies::Jar;
use crate::fingerprint::Fingerprint;
use crate::insight::Facts;
use crate::request::Request;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::{Duration, Instant};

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
pub struct LiveHit(pub(super) Arc<dyn Fn(&WordResult) + Send + Sync>);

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
    /// As the page sent it.
    pub title: Option<String>,
    /// The title without what changes from one request to the next (the word, numbers,
    /// ids): for comparing.
    pub title_pattern: Option<String>,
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
    NotFound {
        cluster: usize,
    },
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
    pub(super) fn of(fp: &Fingerprint) -> Evidence {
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
    pub(super) fingerprint: Option<Fingerprint>,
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

/// True for outcomes that deserve another try. That includes a hit with a check missing: the
/// random word it is compared with may have got no answer in a bad moment of the site.
pub(super) fn needs_retry(o: &Outcome) -> bool {
    matches!(o, Outcome::Unanswered(_) | Outcome::Unstable) || matches!(o, Outcome::Found(h) if !h.confirmed)
}

/// A hit that passed every check.
pub(super) fn is_settled_hit(o: &Outcome) -> bool {
    matches!(o, Outcome::Found(h) if h.confirmed)
}

/// How final an answer is: a later try replaces an earlier one only if it ranks higher.
pub(super) fn rank(o: &Outcome) -> u8 {
    match o {
        Outcome::NotTried => 0,
        Outcome::Unanswered(_) => 1,
        Outcome::Unstable => 2,
        Outcome::Found(h) if !h.confirmed => 3,
        Outcome::Found(_) | Outcome::NotFound { .. } => 4,
    }
}

/// A bare result for tests of code that only looks at the request.
#[doc(hidden)]
pub fn test_result(request: Request) -> WordResult {
    WordResult { index: 0, words: vec![], request, outcome: Outcome::NotTried, retried: false, withdrawn: None, fingerprint: None }
}
