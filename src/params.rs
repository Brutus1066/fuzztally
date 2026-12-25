//! Parameter discovery on found endpoints (`--params`).
//!
//! Asking for one name per request is slow: 500 names are 500 requests per page. Here many
//! names go in one request, each with its own marker value, and the reply is compared with
//! what the page looks like for names it does not know:
//!
//! 1. **Baseline.** The page is asked for with no extra names, with groups of random names
//!    and with single random names. What those replies look like is learned like the
//!    not-found pages of a scan. A page that echoes every name back is noticed, and then
//!    only changes of the page count.
//! 2. **Groups.** Each group of names is one request. A group is *different* if a marker
//!    value comes back in the reply (unless the page echoes everything), or if the reply
//!    does not look like the baseline.
//! 3. **Narrowing.** A different group is cut in half and each half is asked again, down to
//!    single names. If neither half differs on its own, every name of the group is asked
//!    alone.
//! 4. **Confirming.** A single name is asked once more with a new marker value, next to a
//!    random name as a control. It is reported only if it differs again and the control
//!    does not.
//!
//! Every name ends in exactly one place: found, not found, unstable (it differed once and
//! not when confirmed), unanswered (with the reason) or not tried (sending stopped first).
//! Requests that fail are retried by the sender, and a group that cannot be answered is cut
//! up rather than dropped, so a failure never hides a name.

use std::collections::BTreeSet;
use std::future::Future;

use futures_util::StreamExt;
use futures_util::stream;

use crate::cluster::Clusters;
use crate::fingerprint::{Fingerprint, Response};
use crate::request::Request;

/// Names tried when no wordlist is given.
pub const BUILT_IN: &str = include_str!("params.txt");

/// What discovery sends through. The real one is [`crate::engine::Prober`].
pub trait Sender: Sync {
    fn send(&self, req: &Request) -> impl Future<Output = Result<Response, String>> + Send;
    /// Why sending has stopped, if it has.
    fn stopped(&self) -> Option<String>;
}

impl Sender for crate::engine::Prober {
    fn send(&self, req: &Request) -> impl Future<Output = Result<Response, String>> + Send {
        crate::engine::Prober::send(self, req)
    }
    fn stopped(&self) -> Option<String> {
        crate::engine::Prober::stopped(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Where {
    /// In the query string.
    Get,
    /// In a form-encoded body.
    Post,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub place: Where,
    /// Names per request.
    pub chunk: usize,
    /// Groups asked at the same time.
    pub concurrency: usize,
    /// Headers sent with every request (cookies, authorisation).
    pub headers: Vec<(String, String)>,
    /// Ask a page where nothing was found again, with fewer names per request, in case it
    /// reads only the first few names of a request.
    pub thorough: bool,
}

/// Names per request of the second pass of `thorough`.
const THOROUGH_CHUNK: usize = 8;

/// A name the page reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// What gave it away: `reflected`, or what changed in the page.
    pub how: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discovery {
    pub url: String,
    pub found: Vec<Found>,
    pub not_found: usize,
    /// Differed once, not when confirmed: never reported as found.
    pub unstable: Vec<String>,
    pub unanswered: Vec<(String, String)>,
    pub not_tried: usize,
    pub tried: usize,
    /// Things worth saying about this page.
    pub notes: Vec<String>,
}

/// Names from a list: one per line, `#` lines and blanks skipped, repeats removed, and
/// anything already in `skip` left out.
pub fn names_from(text: &str, extra: &[String], skip: &BTreeSet<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    extra
        .iter()
        .map(String::as_str)
        .chain(text.lines())
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.starts_with('#') && !n.contains(['\r', '\n', '\t', ' ']))
        .filter(|n| !skip.contains(*n))
        .filter(|n| seen.insert(n.to_string()))
        .map(str::to_string)
        .collect()
}

/// The names a URL already carries in its query.
pub fn query_names(url: &str) -> BTreeSet<String> {
    let q = url.split('#').next().unwrap_or("").split_once('?').map_or("", |(_, q)| q);
    q.split('&').filter_map(|kv| kv.split('=').next()).filter(|n| !n.is_empty()).map(str::to_string).collect()
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A marker value that is unlikely to be on the page already.
fn marker() -> String {
    format!("fz{:06x}", fastrand::u32(0x100000..0xFFFFFF))
}

fn random_name() -> String {
    let len = fastrand::usize(6..=12);
    (0..len).map(|_| (b'a' + fastrand::u8(..26)) as char).collect()
}

/// The page, asked for with `pairs` added.
fn build(base: &str, cfg: &Config, pairs: &[(String, String)]) -> Request {
    let form = pairs.iter().map(|(n, v)| format!("{}={}", encode(n), encode(v))).collect::<Vec<_>>().join("&");
    let url = base.split('#').next().unwrap_or(base);
    let mut headers = cfg.headers.clone();
    match cfg.place {
        Where::Get => {
            let url = if form.is_empty() { url.to_string() } else { format!("{url}{}{form}", if url.contains('?') { '&' } else { '?' }) };
            Request { method: "GET".into(), url, headers, body: None }
        }
        Where::Post => {
            if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
            }
            Request { method: "POST".into(), url: url.to_string(), headers, body: Some(form) }
        }
    }
}

/// What to cut out of a reply before comparing it. The marker values are always cut: they
/// are made up and only ever come from us. The names are cut only on a page that shows
/// names back, because a name such as `body` or `title` is also ordinary page text.
fn strip_words(pairs: &[(String, String)], names_too: bool) -> Vec<&str> {
    pairs.iter().flat_map(|(n, v)| if names_too { vec![n.as_str(), v.as_str()] } else { vec![v.as_str()] }).collect()
}

/// What a group of names did to the page.
#[derive(Debug, Default, Clone)]
struct Verdict {
    /// Positions (in the group) whose marker value came back.
    reflected: Vec<usize>,
    /// How the page changed, if it did.
    changed: Option<String>,
}

impl Verdict {
    fn differs(&self) -> bool {
        !self.reflected.is_empty() || self.changed.is_some()
    }
}

/// What the page looks like for names it does not know.
struct Baseline {
    clusters: Clusters,
    /// Every baseline reply was identical, so any change at all counts.
    exact: Option<Fingerprint>,
    /// The page shows names or values it was given, whatever they are.
    echoes: bool,
    /// Replies to random names did not all look alike, so the shape of the page cannot be
    /// trusted: only a changed status, redirect or type, and names shown back, count.
    noisy: bool,
    refuses: Refuses,
    statuses: BTreeSet<u16>,
    types: BTreeSet<String>,
    redirects: BTreeSet<Option<String>>,
}

impl Baseline {
    /// How `fp` differs from the baseline, or `None` if it looks like it.
    fn change(&self, fp: &Fingerprint) -> Option<String> {
        let strong =
            !self.statuses.contains(&fp.status) || !self.types.contains(&fp.content_type) || !self.redirects.contains(&fp.redirect);
        let same = match &self.exact {
            Some(e) => e == fp,
            None => self.clusters.find(fp).is_some(),
        };
        if (same && !strong) || (self.noisy && !strong) {
            return None;
        }
        let base = self.clusters.list.first();
        Some(match base {
            Some(c) if !self.statuses.contains(&fp.status) => format!("status {} -> {}", c.status, fp.status),
            Some(_) if !self.redirects.contains(&fp.redirect) => {
                format!("redirect -> {}", fp.redirect.as_deref().unwrap_or("none"))
            }
            Some(c) if c.content_type != fp.content_type => format!("type {} -> {}", c.content_type, fp.content_type),
            Some(c) if fp.len < c.len.0 || fp.len > c.len.1 => format!("size {} -> {}", c.len.0, fp.len),
            _ => "page content changed".to_string(),
        })
    }
}

/// Requests used to learn the page: the plain page, groups and single random names make the
/// model; a second set of random names, kept apart, measures how much the page varies.
const MODEL_GROUPS: usize = 4;
const MODEL_SOLOS: usize = 4;
const HELD_GROUPS: usize = 2;
const HELD_SOLOS: usize = 4;

/// Learns the page with groups of up to `chunk` names; if the page will not answer those
/// (a request that is too long, say) it tries again with shorter ones.
/// Also returns how many names a request may have, where the page refuses more.
async fn learn<S: Sender>(s: &S, base: &str, cfg: &Config) -> Result<(Baseline, Option<usize>), String> {
    let mut limit = None;
    let mut size = cfg.chunk.min(30);
    loop {
        match learn_with(s, base, cfg, size).await {
            Ok(b) if b.refuses != Refuses::Nothing && size > 1 => {
                size = match (b.refuses, size) {
                    (Refuses::EveryName, _) => 1,
                    (_, 11..) => 10,
                    (_, 4..) => 3,
                    _ => 1,
                };
                limit = Some(size);
            }
            Err(_) if size > 1 && s.stopped().is_none() => {
                size = if size > 10 {
                    10
                } else if size > 3 {
                    3
                } else {
                    1
                };
            }
            other => return other.map(|b| (b, limit)),
        }
    }
}

/// What the page does with names it does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    Nothing,
    /// One name is fine, many in one request are answered differently: too many
    /// parameters, or too long an address.
    ManyNames,
    /// Every unknown name is an error, so a group always is, whatever is in it.
    EveryName,
}

async fn learn_with<S: Sender>(s: &S, base: &str, cfg: &Config, size: usize) -> Result<Baseline, String> {
    let random = |n: usize| -> Vec<(String, String)> { (0..n).map(|_| (random_name(), marker())).collect() };
    let mut model: Vec<Vec<(String, String)>> = vec![vec![]];
    model.extend((0..MODEL_GROUPS).map(|_| random(size)));
    model.extend((0..MODEL_SOLOS).map(|_| random(1)));
    let mut held: Vec<Vec<(String, String)>> = (0..HELD_GROUPS).map(|_| random(size)).collect();
    held.extend((0..HELD_SOLOS).map(|_| random(1)));
    let mut last = String::new();
    let mut ask = async |sets: &Vec<Vec<(String, String)>>| {
        let mut got = Vec::new();
        for pairs in sets {
            match s.send(&build(base, cfg, pairs)).await {
                Ok(r) => got.push((pairs.clone(), r)),
                Err(e) => last = e,
            }
        }
        got
    };
    let model_replies = ask(&model).await;
    let held_replies = ask(&held).await;
    if model_replies.len() < MODEL_GROUPS + MODEL_SOLOS - 2 {
        return Err(if last.is_empty() { "the page gave no usable answers".into() } else { last });
    }
    // a page that shows random names or values back shows everything
    let echoes = model_replies
        .iter()
        .chain(&held_replies)
        .any(|(pairs, r)| pairs.iter().any(|(n, v)| r.body.contains(v.as_str()) || r.body.contains(n.as_str())));
    let fingerprints = |replies: &[(Vec<(String, String)>, Response)]| -> Vec<Fingerprint> {
        replies.iter().map(|(pairs, r)| Fingerprint::of(r, &strip_words(pairs, echoes))).collect()
    };
    let (mut model_fps, held_fps) = (fingerprints(&model_replies), fingerprints(&held_replies));
    // the one kind of answer (status, redirect) that requests with this many names got
    let kind = |many: bool| {
        let mut all = model_replies.iter().zip(&model_fps).filter(|((p, _), _)| if many { p.len() > 1 } else { p.len() == 1 });
        let first = all.next().map(|(_, f)| (f.status, f.redirect.clone()))?;
        all.all(|(_, f)| (f.status, &f.redirect) == (first.0, &first.1)).then_some(first)
    };
    let plain = model_replies.iter().zip(&model_fps).find(|((p, _), _)| p.is_empty()).map(|(_, f)| f.status);
    let refuses = match (kind(false), kind(true), plain) {
        (Some((one, _)), _, Some(plain)) if one != plain && one >= 400 => Refuses::EveryName,
        (Some(one), Some(many), _) if one != many => Refuses::ManyNames,
        // near the limit, only the longer groups are refused
        (Some((one, _)), ..) if model_replies.iter().any(|(p, r)| p.len() > 1 && r.status >= 400 && r.status != one) => Refuses::ManyNames,
        _ => Refuses::Nothing,
    };
    if refuses == Refuses::EveryName {
        // the page without names is not what an unknown name gets: a name that brings it
        // back is one the page knows
        model_fps.retain(|f| Some(f.status) != plain);
    }
    let mut clusters = Clusters::default();
    for fp in &model_fps {
        clusters.learn(fp, "baseline", true);
    }
    // How many of the kept-apart replies the model does not recognise. Each one is an
    // answer that was a false alarm, so this is how often the page cries wolf.
    let exact = model_fps.first().filter(|f| model_fps.iter().all(|m| m == *f)).cloned();
    let unlike = held_fps
        .iter()
        .filter(|fp| match &exact {
            Some(e) => e != *fp,
            None => clusters.find(fp).is_none(),
        })
        .count();
    for fp in &held_fps {
        clusters.learn(fp, "baseline", true);
    }
    let all: Vec<&Fingerprint> = model_fps.iter().chain(&held_fps).collect();
    let exact = exact.filter(|e| unlike == 0 && all.iter().all(|f| *f == e));
    // Noisy: replies the model did not recognise, many kinds of reply, or sizes that differ
    // by more than a tenth between replies to names the page cannot know.
    let (lo, hi) = all.iter().fold((usize::MAX, 0), |(lo, hi), f| (lo.min(f.len), hi.max(f.len)));
    let wide = exact.is_none() && hi > 0 && (hi - lo) * 10 > hi;
    let noisy = unlike > 0 || (exact.is_none() && clusters.list.len() > 2) || wide;
    Ok(Baseline {
        statuses: all.iter().map(|f| f.status).collect(),
        types: all.iter().map(|f| f.content_type.clone()).collect(),
        redirects: all.iter().map(|f| f.redirect.clone()).collect(),
        clusters,
        exact,
        echoes,
        noisy,
        refuses,
    })
}

/// Asks with `names` (each with a fresh marker value) and says what happened.
async fn probe<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, names: &[&str]) -> Result<Verdict, String> {
    let pairs: Vec<(String, String)> = names.iter().map(|n| (n.to_string(), marker())).collect();
    let r = s.send(&build(base, cfg, &pairs)).await?;
    let mut v = Verdict::default();
    if !b.echoes {
        v.reflected = pairs.iter().enumerate().filter(|(_, (_, val))| r.body.contains(val.as_str())).map(|(i, _)| i).collect();
    }
    v.changed = b.change(&Fingerprint::of(&r, &strip_words(&pairs, b.echoes)));
    Ok(v)
}

/// What one group came to.
#[derive(Debug, Default)]
struct Outcome {
    clean: Vec<String>,
    found: Vec<(String, String)>,
    unstable: Vec<String>,
    unanswered: Vec<(String, String)>,
    note: Vec<String>,
}

/// Asks about `names`; if the request cannot be answered, cuts the group up until it can,
/// so only the names that really cannot be asked are left unanswered. Returns a merged
/// verdict over the names: the positions shown back, and how the page changed.
async fn robust<S: Sender>(
    s: &S,
    base: &str,
    cfg: &Config,
    b: &Baseline,
    names: &[&str],
    out: &mut Outcome,
) -> (Vec<usize>, Option<String>) {
    let mut stack: Vec<(usize, Vec<&str>)> = vec![(0, names.to_vec())];
    let mut reflected = Vec::new();
    let mut changed = None;
    while let Some((offset, group)) = stack.pop() {
        if group.is_empty() {
            continue;
        }
        match probe(s, base, cfg, b, &group).await {
            Ok(v) => {
                reflected.extend(v.reflected.iter().map(|i| offset + i));
                if changed.is_none() {
                    changed = v.changed;
                }
            }
            Err(_) if group.len() > 1 && s.stopped().is_none() => {
                let mid = group.len() / 2;
                stack.push((offset + mid, group[mid..].to_vec()));
                stack.push((offset, group[..mid].to_vec()));
            }
            Err(e) => {
                for n in group {
                    out.unanswered.push((n.to_string(), e.clone()));
                }
            }
        }
    }
    (reflected, changed)
}

/// True if asking about `names` again, up to twice, changes the page again. One odd reply
/// is not a finding: pages that sometimes add a banner or a random block would otherwise
/// send every run down a false trail.
async fn reproduces<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, names: &[&str], out: &mut Outcome) -> bool {
    for _ in 0..2 {
        let (r, c) = robust(s, base, cfg, b, names, out).await;
        if c.is_some() || !r.is_empty() {
            return true;
        }
    }
    false
}

/// A name that stood out is asked alone three times, each with a new marker value, and
/// three random names are asked alone as controls. It is found only if it differs every
/// time and the controls never do. A name that is shown back three times is found whatever
/// the controls do (a page that echoes everything is already known and not looked at this
/// way).
async fn confirm<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, name: &str, out: &mut Outcome) {
    let mut how: Option<String> = None;
    let (mut shown, mut differing) = (0, 0);
    for _ in 0..3 {
        match probe(s, base, cfg, b, &[name]).await {
            Ok(v) => {
                if !v.differs() {
                    // it did not stand out this time: not a name the page reacts to, as far as can be told
                    out.unstable.push(name.to_string());
                    return;
                }
                differing += 1;
                shown += usize::from(!v.reflected.is_empty());
                how = how.or(v.changed);
            }
            Err(e) => {
                out.unanswered.push((name.to_string(), e));
                return;
            }
        }
    }
    if shown == 3 {
        out.found.push((name.to_string(), "reflected".to_string()));
        return;
    }
    // The controls count against the name only if they change the page the same way, and
    // most of the time: a rare banner that lands on one control is not "any name does this".
    let kind = |c: &str| {
        if c.starts_with("status") || c.starts_with("redirect") || c.starts_with("type") {
            c.to_string()
        } else {
            c.split(' ').next().unwrap_or("").to_string()
        }
    };
    let named_kind = how.as_deref().map(kind);
    let mut control = 0;
    for _ in 0..3 {
        match probe(s, base, cfg, b, &[&random_name()]).await {
            Ok(v) => control += usize::from(v.changed.as_deref().map(kind) == named_kind && named_kind.is_some()),
            Err(e) => {
                out.unanswered.push((name.to_string(), e));
                return;
            }
        }
    }
    if differing == 3 && control < 2 {
        out.found.push((name.to_string(), how.unwrap_or_else(|| "page changed".into())));
    } else if control >= 2 {
        out.note.push(format!("'{name}' and a random name both changed the page; it reacts to any extra name, not to this one"));
        out.clean.push(name.to_string());
    } else {
        out.unstable.push(name.to_string());
    }
}

/// Everything for one group of names.
async fn group<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, names: Vec<String>) -> Outcome {
    let mut out = Outcome::default();
    if s.stopped().is_some() {
        return out;
    }
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let (reflected, changed) = robust(s, base, cfg, b, &all, &mut out).await;
    let unanswered: BTreeSet<String> = out.unanswered.iter().map(|(n, _)| n.clone()).collect();
    let mut candidates: Vec<String> = reflected.iter().map(|&i| all[i].to_string()).collect();
    let reflected_names: BTreeSet<&str> = reflected.iter().map(|&i| all[i]).collect();
    let rest: Vec<&str> = all.iter().copied().filter(|n| !reflected_names.contains(n) && !unanswered.contains(*n)).collect();
    // A name that is shown back changes the page by itself being shown. Ask again without
    // the names already found, or the names next to them would be blamed for it.
    let (rest, changed) = if !reflected.is_empty() && changed.is_some() && !rest.is_empty() {
        let (again, ch) = robust(s, base, cfg, b, &rest, &mut out).await;
        candidates.extend(again.iter().map(|&i| rest[i].to_string()));
        let skip: BTreeSet<&str> = again.iter().map(|&i| rest[i]).collect();
        (rest.iter().copied().filter(|n| !skip.contains(n)).collect::<Vec<&str>>(), ch)
    } else {
        (rest, changed)
    };
    // a page that changed once and not when asked again was only varying
    let changed = if changed.is_some() && !rest.is_empty() && !reproduces(s, base, cfg, b, &rest, &mut out).await {
        out.note.push("the page changed once for a group of names and not when asked again; it varies on its own".into());
        None
    } else {
        changed
    };
    if changed.is_none() {
        out.clean.extend(rest.iter().map(|n| n.to_string()));
    } else {
        // cut the changed group in halves until single names are left
        let mut level: Vec<Vec<&str>> = vec![rest.clone()];
        let mut guard = 0;
        while !level.is_empty() {
            guard += 1;
            if guard > 64 || s.stopped().is_some() {
                break;
            }
            let mut next: Vec<Vec<&str>> = Vec::new();
            for g in level {
                if g.len() <= 1 {
                    candidates.extend(g.iter().map(|n| n.to_string()));
                    continue;
                }
                let mid = g.len() / 2;
                let (a, z) = (&g[..mid], &g[mid..]);
                let (ra, ca) = robust(s, base, cfg, b, a, &mut out).await;
                let (rz, cz) = robust(s, base, cfg, b, z, &mut out).await;
                let mut explained = false;
                let mut cleared: Vec<&str> = Vec::new();
                for (half, refl, ch) in [(a, ra, ca), (z, rz, cz)] {
                    candidates.extend(refl.iter().map(|&i| half[i].to_string()));
                    let skip: BTreeSet<&str> = refl.iter().map(|&i| half[i]).collect();
                    let kept: Vec<&str> = half.iter().copied().filter(|n| !skip.contains(n)).collect();
                    if ch.is_some() {
                        explained = true;
                        next.push(kept);
                    } else {
                        cleared.extend(kept);
                    }
                }
                if explained {
                    out.clean.extend(cleared.iter().map(|n| n.to_string()));
                } else if reproduces(s, base, cfg, b, &g, &mut out).await {
                    // the group differs again but neither half does: it takes several names
                    // together. Ask each one alone.
                    out.note.push(format!("{} names changed the page only together; each was asked alone", g.len()));
                    for n in &g {
                        let (r1, c1) = robust(s, base, cfg, b, &[n], &mut out).await;
                        if !r1.is_empty() || c1.is_some() {
                            candidates.push(n.to_string());
                        } else {
                            out.clean.push(n.to_string());
                        }
                    }
                } else {
                    out.note.push("the page changed once for a group of names and not when asked again; it varies on its own".into());
                    out.clean.extend(g.iter().map(|n| n.to_string()));
                }
            }
            level = next;
        }
    }
    let mut seen = BTreeSet::new();
    for name in candidates {
        if seen.insert(name.clone()) {
            confirm(s, base, cfg, b, &name, &mut out).await;
        }
    }
    out
}

/// The whole list, asked `chunk` names at a time.
async fn pass<S: Sender>(s: &S, base: &str, names: &[String], cfg: &Config, b: &Baseline) -> Discovery {
    let mut d = Discovery { url: base.to_string(), tried: names.len(), ..Discovery::default() };
    let groups: Vec<Vec<String>> = names.chunks(cfg.chunk.max(1)).map(<[String]>::to_vec).collect();
    let outcomes: Vec<Outcome> = stream::iter(groups)
        .map(|g| async move { group(s, base, cfg, b, g).await })
        .buffer_unordered(cfg.concurrency.max(1))
        .collect()
        .await;
    // Each name gets one final state; where evidence overlaps, the stronger one wins:
    // found, then unstable, then unanswered, then not found.
    let mut state: std::collections::BTreeMap<String, u8> = std::collections::BTreeMap::new();
    let mut hows: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut reasons: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut set = |name: &str, rank: u8| {
        let e = state.entry(name.to_string()).or_insert(0);
        *e = (*e).max(rank);
    };
    for o in outcomes {
        o.clean.iter().for_each(|n| set(n, 1));
        o.unanswered.iter().for_each(|(n, why)| {
            set(n, 2);
            reasons.entry(n.clone()).or_insert_with(|| why.clone());
        });
        o.unstable.iter().for_each(|n| set(n, 3));
        o.found.iter().for_each(|(n, how)| {
            set(n, 4);
            hows.entry(n.clone()).or_insert_with(|| how.clone());
        });
        for n in o.note {
            if !d.notes.contains(&n) {
                d.notes.push(n);
            }
        }
    }
    for n in names {
        match state.get(n).copied() {
            Some(4) => d.found.push(Found { name: n.clone(), how: hows.remove(n).unwrap_or_default() }),
            Some(3) => d.unstable.push(n.clone()),
            Some(2) => d.unanswered.push((n.clone(), reasons.remove(n).unwrap_or_default())),
            Some(_) => d.not_found += 1,
            None => d.not_tried += 1,
        }
    }
    d
}

/// A request with `chunk - 1` random names and then `name` last.
async fn at_the_end<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, name: &str, position: usize) -> Option<bool> {
    let fillers: Vec<String> = (1..position).map(|_| random_name()).collect();
    let mut names: Vec<&str> = fillers.iter().map(String::as_str).collect();
    names.push(name);
    let v = probe(s, base, cfg, b, &names).await.ok()?;
    Some(v.changed.is_some() || v.reflected.contains(&(names.len() - 1)))
}

/// Some pages read only the first few names of a request. A name that is known to react is
/// put last in a full group: if it then does nothing, the largest position at which it
/// still works is found by halving. `None` means every position works (or cannot be told).
async fn names_read<S: Sender>(s: &S, base: &str, cfg: &Config, b: &Baseline, name: &str) -> Option<usize> {
    if cfg.chunk <= 1 || at_the_end(s, base, cfg, b, name, cfg.chunk).await? {
        return None;
    }
    let (mut works, mut fails) = (1usize, cfg.chunk);
    while fails - works > 1 {
        let mid = (works + fails) / 2;
        if at_the_end(s, base, cfg, b, name, mid).await? {
            works = mid;
        } else {
            fails = mid;
        }
    }
    Some(works)
}

/// A page that shows names back, asked with a full group: the last name is shown only if
/// the page read that far.
async fn echo_limit<S: Sender>(s: &S, base: &str, cfg: &Config) -> Option<usize> {
    if cfg.chunk <= 1 {
        return None;
    }
    let pairs: Vec<(String, String)> = (0..cfg.chunk).map(|_| (random_name(), marker())).collect();
    let r = s.send(&build(base, cfg, &pairs)).await.ok()?;
    let shown: Vec<bool> = pairs.iter().map(|(n, v)| r.body.contains(v.as_str()) || r.body.contains(n.as_str())).collect();
    let last = shown.iter().rposition(|x| *x)?;
    (last + 1 < cfg.chunk && !shown[cfg.chunk - 1]).then_some(last + 1)
}

/// Finds which of `names` the page at `base` reacts to.
pub async fn discover<S: Sender>(s: &S, base: &str, names: &[String], cfg: &Config) -> Discovery {
    let mut d = Discovery { url: base.to_string(), tried: names.len(), ..Discovery::default() };
    let (b, limit) = match learn(s, base, cfg).await {
        Ok(b) => b,
        Err(e) => {
            d.not_tried = names.len();
            d.notes.push(format!("not checked: could not learn how the page answers ({e})"));
            return d;
        }
    };
    if b.echoes {
        d.notes.push("the page shows back the names or values it is given, so only changes of the page count here".into());
    }
    if b.noisy {
        d.notes.push(
            "the page differs from one request to the next, so only names it shows back and changes of status, redirect or type can be found".into(),
        );
    }
    let mut cfg = cfg.clone();
    if let Some(limit) = limit.filter(|l| *l < cfg.chunk) {
        d.notes.push(if b.refuses == Refuses::EveryName {
            "the page refuses names it does not know, so each name is asked in a request of its own".into()
        } else {
            format!("the page answers a request with many names in another way, so names are asked {limit} at a time")
        });
        cfg.chunk = limit;
    }
    if b.echoes
        && let Some(limit) = echo_limit(s, base, &cfg).await
    {
        d.notes.push(format!("the page reads only about the first {limit} names of a request; they are asked {limit} at a time"));
        cfg.chunk = limit;
    }
    let mut first = pass(s, base, names, &cfg, &b).await;
    // a name that reacts shows whether the page reads every name of a long request
    if let Some(f) = first.found.first().cloned()
        && let Some(limit) = names_read(s, base, &cfg, &b, &f.name).await
    {
        first
            .notes
            .push(format!("the page reads only about the first {limit} names of a request; the rest were asked again {limit} at a time"));
        cfg.chunk = limit;
        let left: Vec<String> = names.iter().filter(|n| !first.found.iter().any(|f| &f.name == *n)).cloned().collect();
        let mut again = pass(s, base, &left, &cfg, &b).await;
        again.found.splice(0..0, first.found.clone());
        again.tried = names.len();
        again.notes.splice(0..0, first.notes.clone());
        first = again;
    }
    d.found = first.found;
    d.not_found = first.not_found;
    d.unstable = first.unstable;
    d.unanswered = first.unanswered;
    d.not_tried = first.not_tried;
    for n in first.notes {
        if !d.notes.contains(&n) {
            d.notes.push(n);
        }
    }
    d.found.sort_by(|a, b| a.name.cmp(&b.name));
    d
}

/// A page to look at, and the names to try on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub names: Vec<String>,
}

/// The pages worth looking at: hits fetched with GET that answered 200 to 399, once per
/// address (whatever its query string, which is kept: the page may not be there without
/// it). Each gets the names the page itself
/// shows (links, forms) first, then `list`, without the names its address already has.
/// Returns the pages, and how many more there were than `max`.
pub fn endpoints(records: &[crate::output::Record], list: &str, max: usize) -> (Vec<Endpoint>, usize) {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut over = 0;
    for r in records {
        if r.method != "GET" || !(200..400).contains(&r.status) {
            continue;
        }
        let base = r.url.split(['?', '#']).next().unwrap_or(&r.url).to_string();
        if !seen.insert(base.clone()) {
            continue;
        }
        if out.len() >= max {
            over += 1;
            continue;
        }
        let mut own: Vec<String> = r.params.clone();
        own.extend(r.forms.iter().flat_map(|f| f.inputs.iter().cloned()));
        let skip = query_names(&r.url);
        out.push(Endpoint { url: r.url.split('#').next().unwrap_or(&r.url).to_string(), names: names_from(list, &own, &skip) });
    }
    (out, over)
}

/// One page: `discover`, and with `thorough`, a second pass at a smaller chunk when the
/// first found nothing. Whatever the second pass finds replaces the first, with a note
/// that says so; if it finds nothing either, the note says that it was tried.
pub async fn discover_page<S: Sender>(s: &S, base: &str, names: &[String], cfg: &Config) -> Discovery {
    let first = discover(s, base, names, cfg).await;
    let small = Config { chunk: THOROUGH_CHUNK, ..cfg.clone() };
    if !cfg.thorough || cfg.chunk <= THOROUGH_CHUNK || !first.found.is_empty() || first.not_tried > 0 || names.is_empty() {
        return first;
    }
    let mut second = discover(s, base, names, &small).await;
    if second.found.is_empty() {
        let mut d = first;
        d.notes.push(if second.not_tried > 0 || !second.unanswered.is_empty() {
            format!(
                "asked again {THOROUGH_CHUNK} names at a time, but not completely ({} not tried, {} unanswered): nothing found so far, and that is not a clean result",
                second.not_tried,
                second.unanswered.len()
            )
        } else {
            format!("asked again {THOROUGH_CHUNK} names at a time, in case the page reads only the first few names of a request: nothing more")
        });
        return d;
    }
    let mut notes = first.notes;
    notes.append(&mut second.notes);
    notes.push(format!(
        "nothing was found asking {} names at a time, but {} {} when asking {THOROUGH_CHUNK} at a time: the page reads fewer names per request than {}",
        cfg.chunk,
        second.found.len(),
        if second.found.len() == 1 { "name was found" } else { "names were found" },
        cfg.chunk
    ));
    second.notes = notes;
    second
}

/// What a `--params` run came to.
#[derive(Debug, Default)]
pub struct Summary {
    pub pages: Vec<Discovery>,
    pub requests: u64,
    pub stopped: Option<String>,
    pub notes: Vec<String>,
}

/// Looks at every endpoint in turn; `on_page` is called as each is finished.
pub fn discover_blocking(
    opts: crate::engine::Options,
    endpoints: Vec<Endpoint>,
    cfg: &Config,
    on_page: &mut (dyn FnMut(&Discovery) + Send),
) -> Result<Summary, String> {
    // The futures here are deep (groups inside groups) and large in a debug build, more than
    // the main thread's stack holds on Windows, so the work runs on a thread of its own.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, || {
                crate::engine::runtime()?.block_on(async {
                    let prober = crate::engine::Prober::new(opts).await?;
                    let mut sum = Summary::default();
                    for e in endpoints {
                        let d = if let Some(why) = prober.stopped() {
                            sum.stopped.get_or_insert(why);
                            Discovery { url: e.url.clone(), tried: e.names.len(), not_tried: e.names.len(), ..Discovery::default() }
                        } else {
                            discover_page(&prober, &e.url, &e.names, cfg).await
                        };
                        on_page(&d);
                        sum.pages.push(d);
                    }
                    sum.stopped = sum.stopped.or_else(|| prober.stopped());
                    sum.requests = prober.requests();
                    sum.notes = prober.warnings();
                    Ok(sum)
                })
            })
            .map_err(|e| format!("could not start the parameter search: {e}"))?
            .join()
            .map_err(|_| "the parameter search stopped unexpectedly".to_string())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone)]
    enum Reaction {
        /// The marker value is printed in the page.
        Reflect,
        /// The page answers with this status.
        Status(u16),
        /// The page gets longer.
        Longer,
    }

    /// A page that knows some names and ignores the rest.
    struct Page {
        known: HashMap<&'static str, Reaction>,
        /// Fail any request that carries more than this many names.
        max_names: usize,
        /// The page prints the query back.
        echo: bool,
        /// Names that only matter together.
        pair: Option<(&'static str, &'static str)>,
        /// The page carries a different number each time.
        noisy: bool,
        /// The page has a random amount of content each time.
        varies: bool,
        /// A random banner on this share of replies.
        banner: f64,
        /// Only the first this many names of a request are read.
        reads: usize,
        sent: Mutex<usize>,
        calls: Mutex<Vec<usize>>,
    }

    impl Page {
        fn new(known: &[(&'static str, Reaction)]) -> Page {
            Page {
                known: known.iter().cloned().collect(),
                max_names: usize::MAX,
                echo: false,
                pair: None,
                noisy: false,
                varies: false,
                banner: 0.0,
                reads: usize::MAX,
                sent: Mutex::new(0),
                calls: Mutex::new(vec![]),
            }
        }
    }

    fn pairs_of(req: &Request) -> Vec<(String, String)> {
        let q = match &req.body {
            Some(b) => b.clone(),
            None => req.url.split_once('?').map_or(String::new(), |(_, q)| q.to_string()),
        };
        q.split('&').filter(|s| !s.is_empty()).filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    impl Sender for Page {
        fn send(&self, req: &Request) -> impl Future<Output = Result<Response, String>> + Send {
            let mut pairs = pairs_of(req);
            *self.sent.lock().unwrap() += 1;
            self.calls.lock().unwrap().push(pairs.len());
            let asked = pairs.len();
            pairs.truncate(self.reads);
            let mut status = 200;
            let mut body = String::from("<html><title>Shop</title><body>Welcome to the shop. Nothing to see. ");
            body.push_str(&"filler text for the page ".repeat(40));
            let mut failed = asked > self.max_names;
            if self.varies {
                body.push_str(&" story link text ".repeat(fastrand::usize(1..200)));
            }
            if fastrand::f64() < self.banner {
                body.push_str("<aside><h3>Flash sale</h3><ul><li>one</li><li>two</li></ul></aside> <p>for a limited time only</p>");
            }
            if self.noisy {
                body.push_str(&format!(" visitors {}", fastrand::u32(..)));
            }
            if self.echo {
                body.push_str(&format!(" you sent: {}", pairs.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(",")));
            }
            for (n, v) in &pairs {
                match self.known.get(n.as_str()) {
                    Some(Reaction::Reflect) => body.push_str(&format!(" value is {v} ")),
                    Some(Reaction::Status(c)) => status = *c,
                    Some(Reaction::Longer) => body.push_str(&" extra debugging output about the system ".repeat(30)),
                    None => {}
                }
            }
            if let Some((a, b)) = self.pair
                && pairs.iter().any(|(n, _)| n == a)
                && pairs.iter().any(|(n, _)| n == b)
            {
                status = 418;
            }
            if failed && pairs.is_empty() {
                failed = false;
            }
            let r = if failed {
                Err("request too long".to_string())
            } else {
                Ok(Response {
                    status,
                    content_type: "text/html".into(),
                    location: None,
                    raw_len: body.len(),
                    body,
                    elapsed_ms: 1,
                    meta: Default::default(),
                    leftover: None,
                })
            };
            std::future::ready(r)
        }
        fn stopped(&self) -> Option<String> {
            None
        }
    }

    fn cfg() -> Config {
        Config { place: Where::Get, chunk: 25, concurrency: 4, headers: vec![], thorough: false }
    }

    fn list(n: usize, real: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = (0..n).map(|i| format!("name{i}")).collect();
        for (i, r) in real.iter().enumerate() {
            v[(i * 37 + 5) % n] = r.to_string();
        }
        v
    }

    fn found(d: &Discovery) -> Vec<(&str, &str)> {
        d.found.iter().map(|f| (f.name.as_str(), f.how.as_str())).collect()
    }

    #[tokio::test]
    async fn finds_each_kind_of_reaction_and_nothing_else() {
        let page = Page::new(&[("q", Reaction::Reflect), ("debug", Reaction::Status(500)), ("verbose", Reaction::Longer)]);
        let names = list(300, &["q", "debug", "verbose"]);
        let d = discover(&page, "http://h.test/search", &names, &cfg()).await;
        let f = found(&d);
        assert_eq!(f.len(), 3, "{f:?}");
        assert!(f.contains(&("q", "reflected")));
        assert!(f.contains(&("debug", "status 200 -> 500")), "{f:?}");
        assert!(f.iter().any(|(n, how)| *n == "verbose" && how.starts_with("size")), "{f:?}");
        // every name accounted for
        assert_eq!(d.found.len() + d.not_found + d.unstable.len() + d.unanswered.len() + d.not_tried, 300);
        assert_eq!((d.not_found, d.unstable.len(), d.unanswered.len(), d.not_tried), (297, 0, 0, 0));
        // far fewer requests than one per name
        assert!(*page.sent.lock().unwrap() < 160, "{}", page.sent.lock().unwrap());
    }

    #[tokio::test]
    async fn names_that_are_ordinary_page_text_are_not_hits() {
        // "shop", "page", "text" and "title" are words on the page and in its markup
        let page = Page::new(&[("q", Reaction::Reflect)]);
        let mut names: Vec<String> = ["shop", "page", "text", "title", "html", "body", "welcome"].map(String::from).to_vec();
        names.extend(list(40, &["q"]));
        let d = discover(&page, "http://h.test/", &names, &cfg()).await;
        assert_eq!(found(&d), vec![("q", "reflected")], "{d:?}");
        assert!(d.unstable.is_empty(), "{:?}", d.unstable);
    }

    #[tokio::test]
    async fn a_name_next_to_a_reflected_one_is_not_blamed_for_its_effect() {
        let page = Page::new(&[("q", Reaction::Reflect)]);
        let d = discover(&page, "http://h.test/", &["q".to_string(), "other".to_string()], &cfg()).await;
        assert_eq!(found(&d), vec![("q", "reflected")], "{d:?}");
        assert_eq!((d.not_found, d.unstable.len()), (1, 0), "{d:?}");
    }

    #[tokio::test]
    async fn a_page_with_no_parameters_gives_no_hits() {
        let page = Page::new(&[]);
        let d = discover(&page, "http://h.test/", &list(200, &[]), &cfg()).await;
        assert!(d.found.is_empty());
        assert_eq!(d.not_found, 200);
        // baseline (6) + one request per group of 25
        assert_eq!(*page.sent.lock().unwrap(), 15 + 8);
    }

    #[tokio::test]
    async fn a_page_that_echoes_everything_does_not_make_every_name_a_hit() {
        let mut page = Page::new(&[("debug", Reaction::Status(500))]);
        page.echo = true;
        let d = discover(&page, "http://h.test/", &list(100, &["debug"]), &cfg()).await;
        assert_eq!(found(&d), vec![("debug", "status 200 -> 500")], "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("shows back")), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn names_that_matter_only_together_are_not_lost() {
        let mut page = Page::new(&[]);
        page.pair = Some(("name3", "name9"));
        let d = discover(&page, "http://h.test/", &list(25, &[]), &cfg()).await;
        // each alone does nothing, so neither can be reported, but the page is not blamed on others
        assert!(d.found.is_empty(), "{d:?}");
        assert_eq!(d.not_found, 25);
        assert!(d.notes.iter().any(|n| n.contains("only together")), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn requests_that_fail_are_cut_up_not_dropped() {
        let mut page = Page::new(&[("debug", Reaction::Status(500))]);
        page.max_names = 7;
        let mut c = cfg();
        c.chunk = 20;
        let d = discover(&page, "http://h.test/", &list(60, &["debug"]), &c).await;
        assert_eq!(found(&d), vec![("debug", "status 200 -> 500")], "{d:?}");
        assert_eq!(d.found.len() + d.not_found + d.unstable.len() + d.unanswered.len() + d.not_tried, 60);
        assert!(d.unanswered.is_empty(), "{:?}", d.unanswered);
    }

    #[tokio::test]
    async fn a_name_that_can_never_be_asked_is_listed_with_the_reason() {
        let mut page = Page::new(&[]);
        page.max_names = 0;
        let d = discover(&page, "http://h.test/", &list(10, &[]), &cfg()).await;
        // with room for no names at all, the baseline cannot be learned
        assert_eq!(d.not_tried, 10);
        assert!(d.notes[0].contains("not checked"), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn a_noisy_page_is_handled_without_false_hits() {
        let mut page = Page::new(&[("q", Reaction::Reflect)]);
        page.noisy = true;
        let d = discover(&page, "http://h.test/", &list(100, &["q"]), &cfg()).await;
        assert_eq!(found(&d), vec![("q", "reflected")], "{d:?}");
    }

    #[test]
    fn building_requests() {
        let c = cfg();
        let pairs = vec![("a b".to_string(), "x&y".to_string()), ("id".to_string(), "1".to_string())];
        assert_eq!(build("http://h/p", &c, &pairs).url, "http://h/p?a%20b=x%26y&id=1");
        assert_eq!(build("http://h/p?z=1#top", &c, &pairs).url, "http://h/p?z=1&a%20b=x%26y&id=1");
        assert_eq!(build("http://h/p", &c, &[]).url, "http://h/p");
        let post = build("http://h/p", &Config { place: Where::Post, ..c }, &pairs);
        assert_eq!((post.method.as_str(), post.body.as_deref()), ("POST", Some("a%20b=x%26y&id=1")));
        assert!(post.headers.iter().any(|(k, v)| k == "Content-Type" && v.contains("x-www-form-urlencoded")));
    }

    #[test]
    fn name_lists() {
        let skip: BTreeSet<String> = ["id".to_string()].into();
        let got = names_from("# comment\nq\n\nid\nq\n  page \nbad name\n", &["extra".into(), "q".into()], &skip);
        assert_eq!(got, vec!["extra", "q", "page"]);
        assert_eq!(query_names("http://h/p?a=1&b&=3&c=2#f"), ["a", "b", "c"].map(String::from).into());
        assert!(names_from(BUILT_IN, &[], &BTreeSet::new()).len() > 400);
    }

    /// MiSFiT's scenarios, run many times: the result must be exact every time.
    async fn runs<F: Fn() -> Page>(n: usize, make: F, names: &[String]) -> Vec<Discovery> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(discover(&make(), "http://h.test/p", names, &cfg()).await);
        }
        out
    }

    #[tokio::test]
    async fn a_page_that_varies_a_lot_still_gives_the_right_answer() {
        // the content differs every time; `debug` answers 403 and is the only real name
        let names = list(200, &["debug"]);
        for d in runs(
            60,
            || {
                let mut p = Page::new(&[("debug", Reaction::Status(403))]);
                p.varies = true;
                p
            },
            &names,
        )
        .await
        {
            assert_eq!(found(&d), vec![("debug", "status 200 -> 403")], "{d:?}");
            assert!(d.unanswered.is_empty() && d.not_tried == 0, "{d:?}");
        }
    }

    #[tokio::test]
    async fn a_page_that_varies_a_lot_and_has_nothing_gives_nothing() {
        let names = list(200, &[]);
        for d in runs(
            60,
            || {
                let mut p = Page::new(&[]);
                p.varies = true;
                p
            },
            &names,
        )
        .await
        {
            assert!(d.found.is_empty(), "{d:?}");
        }
    }

    #[tokio::test]
    async fn a_rare_random_banner_is_not_a_parameter() {
        let names = list(200, &[]);
        for d in runs(
            150,
            || {
                let mut p = Page::new(&[]);
                p.banner = 0.08;
                p
            },
            &names,
        )
        .await
        {
            assert!(d.found.is_empty(), "{d:?}");
        }
    }

    #[tokio::test]
    async fn a_real_parameter_is_still_found_next_to_a_rare_banner() {
        let names = list(200, &["debug"]);
        for d in runs(
            60,
            || {
                let mut p = Page::new(&[("debug", Reaction::Status(500))]);
                p.banner = 0.08;
                p
            },
            &names,
        )
        .await
        {
            assert_eq!(found(&d), vec![("debug", "status 200 -> 500")], "{d:?}");
        }
    }

    #[tokio::test]
    async fn a_page_that_reads_only_the_first_names_is_found_out_by_a_name_that_reacts() {
        // reads 10 names of each request; `q` is early, `debug` is far down the list
        let mut names = list(200, &[]);
        names[2] = "q".into();
        names[115] = "debug".into();
        let mut page = Page::new(&[("q", Reaction::Reflect), ("debug", Reaction::Status(500))]);
        page.reads = 10;
        let d = discover(&page, "http://h.test/p", &names, &cfg()).await;
        assert_eq!(d.found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["debug", "q"], "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("only about the first 10")), "{:?}", d.notes);
        assert_eq!(d.found.len() + d.not_found + d.unstable.len() + d.unanswered.len() + d.not_tried, 200);
    }

    #[tokio::test]
    async fn a_page_that_echoes_and_reads_only_the_first_names_is_noticed_at_once() {
        let mut names = list(200, &[]);
        names[115] = "debug".into();
        let mut page = Page::new(&[("debug", Reaction::Status(500))]);
        page.echo = true;
        page.reads = 10;
        let d = discover(&page, "http://h.test/p", &names, &cfg()).await;
        assert_eq!(found(&d), vec![("debug", "status 200 -> 500")], "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("only about the first 10")), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn thorough_asks_a_silent_page_again_with_fewer_names() {
        // reads 10 names of each request, and nothing on it shows the cap: no name reacts but `debug`, far down
        let mut names = list(200, &[]);
        names[115] = "debug".into();
        let mut page = Page::new(&[("debug", Reaction::Status(500))]);
        page.reads = 10;
        let plain = discover_page(&page, "http://h.test/p", &names, &cfg()).await;
        assert!(plain.found.is_empty(), "{plain:?}");
        let d = discover_page(&page, "http://h.test/p", &names, &Config { thorough: true, ..cfg() }).await;
        assert_eq!(found(&d), vec![("debug", "status 200 -> 500")], "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("8 at a time")), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn thorough_says_so_when_the_second_pass_finds_nothing_either() {
        let names = list(100, &[]);
        let d = discover_page(&Page::new(&[]), "http://h.test/p", &names, &Config { thorough: true, ..cfg() }).await;
        assert!(d.found.is_empty());
        assert!(d.notes.iter().any(|n| n.contains("nothing more")), "{:?}", d.notes);
    }

    /// Answers like the page it wraps until `left` requests have been sent, then fails them all.
    struct Cutoff<'a> {
        page: &'a Page,
        left: Mutex<usize>,
    }

    impl Sender for Cutoff<'_> {
        fn stopped(&self) -> Option<String> {
            None
        }

        fn send(&self, req: &Request) -> impl Future<Output = Result<Response, String>> + Send {
            let live = {
                let mut left = self.left.lock().unwrap();
                let live = *left > 0;
                *left = left.saturating_sub(1);
                live
            };
            let answer = if live { Some(self.page.send(req)) } else { None };
            async move {
                match answer {
                    Some(f) => f.await,
                    None => Err("connection refused".to_string()),
                }
            }
        }
    }

    #[tokio::test]
    async fn thorough_does_not_call_a_cut_short_second_pass_clean() {
        let names = list(100, &[]);
        let page = Page::new(&[]);
        // how many requests the first pass takes
        let _ = discover(&page, "http://h.test/p", &names, &cfg()).await;
        let first_pass = *page.sent.lock().unwrap();
        let cut = Cutoff { page: &Page::new(&[]), left: Mutex::new(first_pass) };
        let d = discover_page(&cut, "http://h.test/p", &names, &Config { thorough: true, ..cfg() }).await;
        assert!(d.found.is_empty(), "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("not completely")), "{:?}", d.notes);
        assert!(!d.notes.iter().any(|n| n.contains("nothing more")), "{:?}", d.notes);
    }

    #[tokio::test]
    async fn thorough_does_not_ask_again_when_something_was_found() {
        let names = list(100, &["debug"]);
        let page = Page::new(&[("debug", Reaction::Status(500))]);
        let d = discover_page(&page, "http://h.test/p", &names, &Config { thorough: true, ..cfg() }).await;
        assert_eq!(found(&d), vec![("debug", "status 200 -> 500")]);
        assert!(!d.notes.iter().any(|n| n.contains("8 at a time")), "{:?}", d.notes);
    }
}
