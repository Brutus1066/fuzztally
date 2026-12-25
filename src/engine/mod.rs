//! The scan engine. It learns what "not found" looks like, sends every word, and gives
//! every word an outcome: nothing is dropped.
//!
//! - Calibration: random probes for each word shape, learned before the scan starts.
//! - Matching: a word is "not found" only if its whole fingerprint matches a cluster.
//! - Confirmation: a hit is asked for again, next to a random word of the same shape in the
//!   same folder (`api/users` next to `api/x7k2...`), because parts of a site can say "not
//!   found" in their own way.
//! - Batches and drift: after each batch a random probe must still match a trusted
//!   cluster. If not, the target changed (a block or rate-limit page): wait until it is
//!   back, then do the batch again. Clusters learned during a batch are checked once more
//!   and retired if random words no longer produce them, so a passing block page never
//!   hides a real hit. If the scan stops before that check, the words such a cluster
//!   explained are left unfinished.
//! - Retries: words without a usable answer are tried again at the end, with backoff.
//! - Politeness: 429 and 503 slow everything down and honour Retry-After; if the site
//!   keeps refusing, the scan stops and says so.

mod fetch;
mod gate;
mod probe;
mod prober;
mod types;

pub use fetch::{build_client, replay, replay_blocking};
pub(crate) use fetch::{describe, runtime};
pub use prober::Prober;
#[doc(hidden)]
pub use types::test_result;
pub use types::{DriftEvents, Evidence, Hit, LiveHit, Options, Outcome, Progress, Report, Tally, Withdrawal, WordResult};

use crate::cause;
use crate::cluster::{Cluster, Clusters};
use crate::fingerprint::{Fingerprint, Response, distance, title_of};
use crate::insight;
use crate::prepare::Plan;
use crate::request::Request;
use fetch::CHALLENGE_ADVICE;
use futures_util::{StreamExt, stream};
use gate::Gate;
use probe::{ShapeKey, front, is_number, only_the_word_differs, random_number, random_word, refs, strip_list, with_words, word_shape};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use types::{is_settled_hit, needs_retry, rank};

/// Lists with at most this many words (extensions, methods) keep their real word in
/// calibration probes; longer lists are replaced by random words too.
const SMALL_LIST: usize = 16;
/// Calibration probe lengths, so length-dependent not-found pages are learned.
const PROBE_LENGTHS: [usize; 3] = [8, 14, 24];
/// A hit asked for twice must answer this close both times, or it is unstable.
const STABLE_DISTANCE: u32 = 12;
/// How many times a batch is done again because the target changed under it.
const BATCH_ATTEMPTS: u32 = 3;
/// When this many word shapes in a row get no answer at all, the target is taken as down.
const SILENT_SHAPES: usize = 3;

struct Engine {
    plan: Plan,
    client: reqwest::Client,
    opts: Options,
    /// The marker that gets random words in probes: the first one used in the URL.
    probe_marker: usize,
    clusters: Mutex<Clusters>,
    /// Which word shape and length produced each cluster, to check it again later.
    cluster_shapes: Mutex<HashMap<usize, (ShapeKey, usize)>>,
    /// Shapes whose random words got an answer. Only those can show that the target changed.
    answered_shapes: Mutex<Vec<ShapeKey>>,
    requests: AtomicU64,
    warnings: Mutex<Vec<String>>,
    gate: Gate,
    stop: AtomicBool,
    stop_reason: Mutex<Option<String>>,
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
    fn new(plan: Plan, opts: Options) -> Result<Engine, String> {
        Ok(Engine {
            client: build_client(&opts, opts.proxy.as_deref())?,
            probe_marker: plan.specs.iter().position(|s| plan.template.url.contains(&s.name)).unwrap_or(0),
            gate: Gate::new(opts.rate),
            plan,
            opts,
            clusters: Mutex::default(),
            cluster_shapes: Mutex::default(),
            answered_shapes: Mutex::default(),
            requests: AtomicU64::new(0),
            warnings: Mutex::default(),
            stop: AtomicBool::new(false),
            stop_reason: Mutex::default(),
            calibration_answers: AtomicU64::new(0),
            last_error: Mutex::default(),
            retrying: AtomicBool::new(false),
            challenged: AtomicU64::new(0),
            challenge_streak: AtomicU32::new(0),
            refusals: AtomicU64::new(0),
            drift_events: Mutex::default(),
        })
    }

    /// Stops the engine on Ctrl-C.
    fn stop_on_ctrl_c(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let e = self.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                e.halt("stopped with Ctrl-C".into());
            }
        })
    }

    /// Stops the engine when the time limit is reached.
    fn stop_at_deadline(self: &Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        let at = self.opts.deadline?;
        let e = self.clone();
        Some(tokio::spawn(async move {
            tokio::time::sleep_until(at.into()).await;
            e.halt("the time limit (--max-time) was reached".into());
        }))
    }

    fn words_of(&self, idx: &[usize]) -> Vec<String> {
        self.plan.lists.iter().zip(idx).map(|(l, &i)| l.words[i].clone()).collect()
    }

    fn build(&self, words: &[String]) -> Request {
        let a: Vec<(&str, &str)> = self.plan.specs.iter().zip(words).map(|(s, w)| (s.name.as_str(), w.as_str())).collect();
        self.plan.template.build(&a)
    }

    fn shape_key(&self, idx: &[usize]) -> ShapeKey {
        let word = &self.plan.lists[self.probe_marker].words[idx[self.probe_marker]];
        let (ext, slash, _) = word_shape(word);
        let number = is_number(&word[front(word).len()..]);
        let fixed = idx
            .iter()
            .enumerate()
            .map(|(i, &w)| (i != self.probe_marker && self.plan.lists[i].words.len() <= SMALL_LIST).then_some(w))
            .collect();
        ShapeKey { front: String::new(), ext, slash, number, fixed }
    }

    fn probe_words(&self, key: &ShapeKey, len: usize) -> Vec<String> {
        (0..self.plan.specs.len())
            .map(|i| {
                // a site that decodes the word must get one it can decode
                let encs = self.plan.encoders.get(i).map_or(&[][..], Vec::as_slice);
                if i == self.probe_marker && !encs.is_empty() {
                    crate::encode::apply_all(encs, &random_word(key.ext.as_deref(), key.slash, len))
                } else if i == self.probe_marker {
                    let make = if key.number { random_number } else { random_word };
                    format!("{}{}", key.front, make(key.ext.as_deref(), key.slash, len))
                } else if let Some(w) = key.fixed[i] {
                    self.plan.lists[i].words[w].clone()
                } else {
                    let numbers = self.plan.lists[i].words.iter().all(|w| is_number(w));
                    let make = if numbers { random_number } else { random_word };
                    crate::encode::apply_all(encs, &make(None, false, 10))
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

    /// What calibration learns is trusted. What a confirmation learns is not, until random
    /// words still produce it at the end of the batch.
    fn learn(&self, fp: &Fingerprint, source: &'static str, trusted: bool, key: &ShapeKey, len: usize) {
        let (id, new) = self.clusters.lock().unwrap().learn(fp, source, trusted);
        if new {
            self.cluster_shapes.lock().unwrap().insert(id, (key.clone(), len));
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

    /// A site that sends every address on to the same path elsewhere says nothing about
    /// which of them exist: found and not found look alike.
    fn note_moved(&self, url: &str, r: &Response) {
        let Some(to) = r.location.as_deref().filter(|_| (300..400).contains(&r.status)) else { return };
        let Ok(from) = reqwest::Url::parse(url) else { return };
        let Ok(to) = from.join(to) else { return };
        if from.path().trim_end_matches('/') != to.path().trim_end_matches('/') || self.plan.connect.is_some() {
            return;
        }
        let (a, b) = (from.origin().ascii_serialization(), to.origin().ascii_serialization());
        if a != b {
            self.warn(format!(
                "{a} sends addresses that do not exist on to {b}, as it would those that do, so they cannot be told apart; scan {b} instead"
            ));
        } else if from.path() != to.path() {
            self.warn("the site adds or removes a / at the end of an address with a redirect, also when it does not exist, so pages that got one cannot be told from pages that are missing; scan again with --follow-redirects".into());
        }
    }

    /// Learns what "not found" looks like for each word shape, several shapes at a time. The
    /// replies are taken in the order of `keys`, so every run numbers the kinds alike.
    async fn calibrate(&self, keys: &[ShapeKey]) {
        let mut replies = stream::iter(keys).map(|key| self.calibration_replies(key)).buffered(self.opts.concurrency.max(1));
        for (n, key) in keys.iter().enumerate() {
            let answers = replies.next().await.unwrap_or_default();
            if !answers.is_empty() {
                self.answered_shapes.lock().unwrap().push(key.clone());
            }
            for (fp, len) in answers.iter().zip(PROBE_LENGTHS) {
                self.learn(fp, "calibration", true, key, len);
            }
            if n + 1 >= SILENT_SHAPES && self.calibration_answers.load(Ordering::Relaxed) == 0 {
                return;
            }
        }
    }

    async fn calibration_replies(&self, key: &ShapeKey) -> Vec<Fingerprint> {
        let mut out = Vec::new();
        for len in PROBE_LENGTHS {
            let words = self.probe_words(key, len);
            let req = self.build(&words);
            // no point in more probes for this shape if one got nothing back
            let Ok(r) = self.fetch_retry(&req).await else { break };
            self.calibration_answers.fetch_add(1, Ordering::Relaxed);
            self.note_marker_in_body(&r.body);
            self.note_moved(&req.url, &r);
            out.push(Fingerprint::of(&r, &refs(&strip_list(&req, &words))));
        }
        out
    }

    /// The shape to watch a batch with: that of its first word, or, if the site never answers
    /// random words like it, one that it does answer.
    fn watch_shape(&self, batch: &[usize]) -> ShapeKey {
        let first = self.shape_key(&self.plan.combos.get(batch[0]));
        let answered = self.answered_shapes.lock().unwrap();
        if answered.contains(&first) { first } else { answered.first().cloned().unwrap_or(first) }
    }

    /// A random word of this shape still lands on a trusted not-found page.
    async fn probe_trusted(&self, key: &ShapeKey) -> bool {
        let words = self.probe_words(key, 12);
        let req = self.build(&words);
        match self.fetch_retry(&req).await {
            Ok(r) => {
                let fp = Fingerprint::of(&r, &refs(&strip_list(&req, &words)));
                let mut c = self.clusters.lock().unwrap();
                let known = c.find_trusted(&fp);
                if let Some(id) = known {
                    // a small change in it (a banner, say) shows that the page varies
                    c.list[id].absorb(&fp);
                }
                known.is_some()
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
        let new: Vec<(usize, (ShapeKey, usize))> = {
            let shapes = self.cluster_shapes.lock().unwrap();
            let c = self.clusters.lock().unwrap();
            c.list[first_new.min(c.list.len())..]
                .iter()
                .filter(|cl| cl.active)
                .filter_map(|cl| shapes.get(&cl.id).map(|k| (cl.id, k.clone())))
                .collect()
        };
        let mut retired = Vec::new();
        for (id, (key, len)) in new {
            let mut seen = false;
            for _ in 0..2 {
                // as long as the word that found it: a site can refuse long names in its own way
                let words = self.probe_words(&key, len);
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

    /// The clusters among `ids` that random words of their shape no longer bring back. A site
    /// can show several not-found pages in turn, so many random words have to miss it.
    async fn gone(&self, ids: &std::collections::BTreeSet<usize>, tries: usize) -> Vec<usize> {
        let mut gone = Vec::new();
        for &id in ids {
            let Some((key, len)) = self.cluster_shapes.lock().unwrap().get(&id).cloned() else { continue };
            let mut other_answers = 0;
            for _ in 0..tries {
                if self.stopped() {
                    break;
                }
                let words = self.probe_words(&key, len);
                let req = self.build(&words);
                let Ok(r) = self.fetch_retry(&req).await else { continue };
                let fp = Fingerprint::of(&r, &refs(&strip_list(&req, &words)));
                if self.clusters.lock().unwrap().list[id].matches(&fp) {
                    other_answers = 0;
                    break;
                }
                other_answers += 1;
            }
            if other_answers * 2 >= tries {
                gone.push(id);
            }
        }
        // a form that a varying page took once proves nothing by not coming back
        let c = self.clusters.lock().unwrap();
        let shown: Vec<&Cluster> = c.list.iter().filter(|c| c.active && !gone.contains(&c.id)).collect();
        gone.iter().copied().filter(|&id| !shown.iter().any(|s| c.list[id].is_variant_of(s))).collect()
    }

    /// The pages learned before this batch must still be what a random word gets. If one is
    /// gone, either it or the page shown in its place was a passing block page, and the two
    /// cannot be told apart by looking. So wait: if the old page comes back, the other one was
    /// passing; if it does not, the old one was. Pages that passed are retired, and their ids
    /// returned. `None` if the scan was stopped before this was settled.
    async fn verify_old_clusters(&self, results: &[WordResult], first_new: usize) -> Option<Vec<usize>> {
        const TRIES: usize = 20;
        let used: HashSet<usize> =
            results.iter().filter_map(|r| if let Outcome::NotFound { cluster } = r.outcome { Some(cluster) } else { None }).collect();
        let watched = |all: bool| {
            let c = self.clusters.lock().unwrap();
            let wanted = |c: &&Cluster| c.active && (all || c.id < first_new) && (used.contains(&c.id) || c.source == "calibration");
            c.list.iter().filter(wanted).map(|c| c.id).collect::<std::collections::BTreeSet<usize>>()
        };
        let mut gone = self.gone(&watched(false), TRIES).await;
        if gone.is_empty() {
            return Some(gone);
        }
        let missing = gone.iter().copied().collect();
        let deadline = Instant::now() + self.opts.recovery_wait;
        let mut pause = Duration::from_millis(250);
        let mut back = false;
        while !back && Instant::now() < deadline && !self.stopped() {
            tokio::time::sleep(pause).await;
            back = self.gone(&missing, 1).await.len() < missing.len();
            pause = (pause * 2).min(Duration::from_secs(2));
        }
        if self.stopped() {
            return None;
        }
        if back {
            gone = self.gone(&watched(true), TRIES).await;
        }
        if !gone.is_empty() {
            self.warn(if back {
                "another page took the place of the not-found page for a while (a block page?); the words that met it were asked again".into()
            } else {
                "a not-found page seen at the start is gone, and another one is shown now. If the first was a block page that has ended, all is well; if the second is a block page (see --explain), real pages are missing, so scan again later or slower".into()
            });
            let mut c = self.clusters.lock().unwrap();
            for &id in &gone {
                c.list[id].active = false;
            }
        }
        Some(gone)
    }

    /// For a batch cut short, which gets no last checks. Words explained only by a page
    /// learned during the batch may be behind a passing block page: they are not finished.
    /// The same goes for a hit that was never checked at all. Other hits stay, but not as
    /// confirmed.
    fn unsettle(&self, results: &mut [WordResult]) {
        let clusters = self.clusters.lock().unwrap();
        for r in results {
            match &mut r.outcome {
                Outcome::NotFound { cluster } if !clusters.list[*cluster].trusted => {
                    r.outcome = Outcome::Unanswered(cause::UNCHECKED.into());
                }
                Outcome::Found(hit) if !hit.confirmed => r.outcome = Outcome::Unanswered(cause::UNCHECKED.into()),
                Outcome::Found(hit) => hit.confirmed = false,
                _ => {}
            }
        }
    }

    /// Takes a batch that will be done again out of the status line's counts.
    fn uncount(&self, results: &[WordResult]) {
        if let Some(p) = &self.opts.progress
            && !self.retrying.load(Ordering::Relaxed)
        {
            let errors = results.iter().filter(|r| matches!(r.outcome, Outcome::Unanswered(_))).count();
            p.job_done.fetch_sub(results.len(), Ordering::Relaxed);
            p.errors.fetch_sub(errors, Ordering::Relaxed);
        }
    }

    fn find(&self, fp: &Fingerprint) -> Option<usize> {
        self.clusters.lock().unwrap().find(fp)
    }

    /// Like `find`, for a reply that is a not-found page beyond doubt.
    fn explain(&self, fp: &Fingerprint) -> Option<usize> {
        self.clusters.lock().unwrap().explain(fp)
    }

    /// Asks once more for every hit of a finished batch, next to another random word: on a
    /// site whose not-found page varies, the first one may have drawn an unlikely form of it.
    /// A hit stays only if the new reply is the same page; if it is a known not-found page the word is not found; if
    /// it differs, the word becomes unstable and is retried later. If the request
    /// itself fails, the hit stays but is marked as not fully confirmed.
    async fn reverify_hits(&self, results: &mut [WordResult]) {
        let jobs: Vec<(usize, usize, Request, Vec<String>)> = results
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r.outcome, Outcome::Found(_)) && r.fingerprint.is_some())
            .map(|(i, r)| (i, r.index, r.request.clone(), r.words.clone()))
            .collect();
        // the later reply, and the not-found page it turned out to be next to the random word
        type Later = Option<(Fingerprint, Option<usize>)>;
        let checks: Vec<(usize, Later)> = stream::iter(jobs)
            .map(|(i, index, req, words)| async move {
                let (_, _, probe) = self.probe_like(&self.plan.combos.get(index), &words);
                let probe_request = self.build(&probe);
                let (later, random) = tokio::join!(self.fetch_retry(&req), self.fetch_retry(&probe_request));
                let later = later.ok().map(|later| {
                    let fp = Fingerprint::of(&later, &refs(&strip_list(&req, &words)));
                    let shown = random.ok().and_then(|r| self.shown_by_random(&later, &words, &r, &probe));
                    (fp, shown)
                });
                (i, later)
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
                Some((fp, shown)) => {
                    let withdrawn = |reason| Some(Withdrawal { reason, first: Evidence::of(&first), later: Some(Evidence::of(&fp)) });
                    if let Some(cluster) = self.explain(&fp).or(shown) {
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

    /// The word may also be ordinary text of the not-found page ("no page called X on this
    /// site" for the word `site`), so that it was cut out in more places than usual. So the
    /// reply `r` to the random word `probe` is read as if `words` had been sent. Returns the
    /// not-found page if `first` is the same as that.
    fn shown_by_random(&self, first: &Response, words: &[String], r: &Response, probe: &[String]) -> Option<usize> {
        let strip = strip_list(&self.build(words), words);
        let probe_strip = strip_list(&self.build(probe), probe);
        let fp = Fingerprint::of(first, &refs(&strip));
        let cluster = self.find(&Fingerprint::of(r, &refs(&probe_strip)))?;
        let known = self.clusters.lock().unwrap().list[cluster].clone();
        let shown = with_words(r, probe, words);
        let mut as_shown = Cluster::new(cluster, &Fingerprint::of(&shown, &refs(&strip)), "confirmation", false);
        as_shown.vary_like(&known);
        if !as_shown.matches_within(&fp, known.is_fixed()) {
            return None;
        }
        // nearly the same is not enough where the not-found page is always the same text,
        // unless all that differs is the word, shown in some other way
        let settled = !known.is_close_call(&fp)
            || !as_shown.is_close_call(&fp)
            || only_the_word_differs(
                &Fingerprint::text(first, &refs(&strip)),
                &Fingerprint::text(&shown, &refs(&strip)),
                words.iter().chain(probe),
            );
        settled.then_some(cluster)
    }

    /// Random words of the shape of `words`, in the same place.
    fn probe_like(&self, idx: &[usize], words: &[String]) -> (ShapeKey, usize, Vec<String>) {
        let word = &words[self.probe_marker];
        let front = front(word);
        let (_, _, base_len) = word_shape(&word[front.len()..]);
        let key = ShapeKey { front: front.to_string(), ..self.shape_key(idx) };
        let len = base_len.max(10);
        let probe = self.probe_words(&key, len);
        (key, len, probe)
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
        let first = match self.fetch(&request).await {
            Ok(r) => r,
            Err(e) => return done(Outcome::Unanswered(e), None),
        };
        let fp = Fingerprint::of(&first, &refs(&strip));
        if let Some(cluster) = self.explain(&fp) {
            return done(Outcome::NotFound { cluster }, Some(fp));
        }

        // Looks like a hit. Ask again, and ask for a random word of the same shape in the same
        // place: if the random word looks the same, it is a not-found page we had not learned
        // yet.
        let (key, probe_len, probe) = self.probe_like(&idx, &words);
        let probe_request = self.build(&probe);
        let probe_strip = strip_list(&probe_request, &probe);
        let (again, random) = tokio::join!(self.fetch_retry(&request), self.fetch_retry(&probe_request));
        if let Ok(r) = &random {
            let pfp = Fingerprint::of(r, &refs(&probe_strip));
            if self.explain(&pfp).is_none() {
                self.learn(&pfp, "confirmation", false, &key, probe_len);
            }
        }
        if let Some(cluster) = self.explain(&fp) {
            return done(Outcome::NotFound { cluster }, Some(fp));
        }
        if let Ok(r) = &random
            && let Some(cluster) = self.shown_by_random(&first, &words, r, &probe)
        {
            return done(Outcome::NotFound { cluster }, Some(fp));
        }

        let mut facts = insight::read(&request.url, first.status, &first.content_type, &first.meta, &first.body);
        if let Some(l) = &first.leftover {
            facts.tags.push(l.kind.tag());
            facts.tags.sort_unstable();
            facts.tags.dedup();
            facts.leftover = l.urls(&request.url);
        }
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
            title: title_of(&first.body),
            title_pattern: fp.title.clone(),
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
                if fp2.status != fp.status || distance(fp.simhash, fp2.simhash) > STABLE_DISTANCE || self.explain(&fp2).is_some() {
                    done(Outcome::Unstable, Some(fp.clone()))
                } else {
                    // without the random word's answer, half of the proof is missing
                    done(Outcome::Found(hit(random.is_ok())), Some(fp.clone()))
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
        0 => engine.opts.concurrency.saturating_mul(50).max(1000),
        n => n,
    };
    let mut out: Vec<WordResult> = Vec::with_capacity(indices.len());
    for batch in indices.chunks(size) {
        if engine.stopped() {
            out.extend(batch.iter().map(|&n| engine.result(n, Outcome::NotTried)));
            continue;
        }
        let key = engine.watch_shape(batch);
        let mut attempt = 0;
        loop {
            let first_new = engine.clusters.lock().unwrap().list.len();
            let (challenged_before, refused_before) = (engine.challenged.load(Ordering::Relaxed), engine.refusals.load(Ordering::Relaxed));
            let mut results = run_words(engine, batch).await?;
            if engine.stopped() {
                engine.unsettle(&mut results);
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
            let mut retired = engine.verify_new_clusters(first_new).await;
            let Some(passed) = engine.verify_old_clusters(&results, first_new).await else {
                out.extend(batch.iter().map(|&n| engine.result(n, Outcome::Unanswered(cause::UNCHECKED.into()))));
                break;
            };
            // earlier batches may have words that only this page explained: they are asked again
            for r in &mut out {
                if matches!(r.outcome, Outcome::NotFound { cluster } if passed.contains(&cluster)) {
                    r.outcome = Outcome::Unanswered(cause::CHANGED.into());
                }
            }
            retired.extend(passed);
            if !drifted && retired.is_empty() {
                // Two requests that both landed inside a block window agree with each
                // other, so every hit is asked once more now that the target looks normal.
                engine.reverify_hits(&mut results).await;
                if let Some(p) = &engine.opts.progress {
                    let hits = results.iter().filter(|r| is_settled_hit(&r.outcome)).count();
                    p.hits.fetch_add(hits, Ordering::Relaxed);
                }
                if let Some(LiveHit(announce)) = &engine.opts.on_hit {
                    for r in results.iter().filter(|r| is_settled_hit(&r.outcome)) {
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
            engine.uncount(&results);
        }
    }
    Ok(out)
}

/// Scans `indices` (all words when `None`).
pub async fn scan(plan: Plan, opts: Options, indices: Option<Vec<usize>>) -> Result<Report, String> {
    let indices: Vec<usize> = indices.unwrap_or_else(|| (0..plan.total).collect());
    let engine = Arc::new(Engine::new(plan, opts)?);
    if let Some(p) = &engine.opts.progress {
        p.job_words.store(indices.len(), Ordering::Relaxed);
        p.job_done.store(0, Ordering::Relaxed);
    }
    let deadline = engine.stop_at_deadline();

    let ctrl_c = engine.stop_on_ctrl_c();

    // Learn every word shape before the scan, so those clusters are trusted.
    let mut keys: Vec<ShapeKey> = Vec::new();
    let mut seen = HashSet::new();
    for &n in &indices {
        let k = engine.shape_key(&engine.plan.combos.get(n));
        if seen.insert(k.clone()) {
            keys.push(k);
        }
    }
    engine.calibrate(&keys).await;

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
    // Final pass: clusters learned late, and checked, may explain hits recorded early.
    let clusters = engine.clusters.lock().unwrap().clone();
    for r in &mut results {
        if let (Outcome::Found(_), Some(fp)) = (&r.outcome, &r.fingerprint)
            && let Some(cluster) = clusters.explain_trusted(fp)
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

pub fn scan_blocking(plan: Plan, opts: Options, indices: Option<Vec<usize>>) -> Result<Report, String> {
    runtime()?.block_on(scan(plan, opts, indices))
}
