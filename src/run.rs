//! Runs a scan as a queue of jobs. Without recursion or `--backups` that is one job: the
//! folder in the URL. With recursion, every shown hit that is a folder gets its own scan,
//! with its own calibration, so a not-found page learned for one folder never hides a
//! real page in another. With `--backups`, every shown file gets a second, small scan in
//! its folder for old copies of it (`NAME.bak`, `NAME~`, ...), also with its own
//! calibration, since many servers answer `.bak` or `~` names differently.
//!
//! Folders are found three ways: the URL ends in `/`, a redirect points to the same URL
//! plus `/`, or the status is one the user listed with `--recursion-status`. A folder is
//! scanned once, and never deeper than `--recursion-depth`, which also ends loops such as
//! `/a/a/a/...` on servers that answer for every depth.
//!
//! With `--crawl`, the paths that found pages name (links, scripts, source maps, API
//! descriptions) become more jobs, one per folder, with those names as their words. They
//! are calibrated and checked like any other word, so a link to a page that is gone is
//! not reported. Only the site being scanned is asked, and paths that look like they sign
//! out or delete something are left alone. Names read out of leftover files
//! (`--leftovers`), a web archive (`--archive`) or a list of URLs (`--url-list`) take the
//! same way.

use crate::engine::{Hit, Options, Report, WordResult, scan_blocking};
use crate::filter::{Filter, View};
use crate::leftover;
use crate::prepare::Plan;
use crate::wordlist::{Combos, Wordlist};
use std::collections::{HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKind {
    /// The wordlist in one folder.
    Folder,
    /// Old-copy names of the files found in one folder.
    Copies,
    /// Names in one folder that found pages link to.
    Crawl,
    /// Names that a `.DS_Store`, `.git/index` or the like lists, and those files.
    Leftover,
    /// Names a web archive has seen.
    Archive,
    /// Names from the user's list of URLs.
    Listed,
}

impl JobKind {
    const ALL: [JobKind; 6] = [JobKind::Folder, JobKind::Copies, JobKind::Crawl, JobKind::Leftover, JobKind::Archive, JobKind::Listed];

    /// As written in a resume file.
    pub fn name(self) -> &'static str {
        match self {
            JobKind::Folder => "folder",
            JobKind::Copies => "copies",
            JobKind::Crawl => "crawl",
            JobKind::Leftover => "leftover",
            JobKind::Archive => "archive",
            JobKind::Listed => "listed",
        }
    }

    pub fn from_name(name: &str) -> Option<JobKind> {
        JobKind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// As written in the reports, for each hit.
    pub fn found_by(self) -> &'static str {
        match self {
            JobKind::Folder => "wordlist",
            JobKind::Copies => "old-copy",
            JobKind::Listed => "url-list",
            other => other.name(),
        }
    }

    /// Its names came from somewhere else than the wordlist, one URL at a time.
    fn is_named(self) -> bool {
        !matches!(self, JobKind::Folder | JobKind::Copies)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub kind: JobKind,
    /// The template URL, e.g. `https://site.test/docs/TALLY`.
    pub url: String,
    pub depth: usize,
    /// The words of every kind of job but a folder job, which uses the plan's wordlist.
    pub words: Option<Vec<String>>,
    /// Only these word positions (when resuming a job that was partly done).
    pub only: Option<Vec<usize>>,
}

impl Job {
    pub fn folder(url: String, depth: usize) -> Job {
        Job { kind: JobKind::Folder, url, depth, words: None, only: None }
    }
}

/// Where a run starts: the jobs to do, and the jobs an earlier run already finished
/// (so they are not done again if they are found again).
pub struct Start {
    pub jobs: Vec<Job>,
    pub done: Vec<(JobKind, String)>,
    /// URLs an earlier run's jobs already cover.
    pub asked: Vec<String>,
}

impl Start {
    /// One folder job for each target, in the order given.
    pub fn fresh(plan: &Plan) -> Start {
        Start { jobs: plan.targets.iter().map(|t| Job::folder(t.clone(), 0)).collect(), done: vec![], asked: vec![] }
    }
}

pub struct FolderReport {
    pub kind: JobKind,
    /// The template URL scanned, e.g. `https://site.test/docs/TALLY`.
    pub url: String,
    pub depth: usize,
    /// The words of every kind of job but a folder job.
    pub words: Option<Vec<String>>,
    pub report: Report,
    /// Positions in `report.results` of hits that passed the filters.
    pub shown: Vec<usize>,
    /// Hits the user's filters hid.
    pub hidden: usize,
}

impl FolderReport {
    pub fn shown_hits(&self) -> impl Iterator<Item = (&WordResult, &Hit)> {
        self.shown.iter().filter_map(|&i| match &self.report.results[i].outcome {
            crate::engine::Outcome::Found(h) => Some((&self.report.results[i], h)),
            _ => None,
        })
    }
}

#[derive(Default)]
pub struct Run {
    pub folders: Vec<FolderReport>,
    /// Jobs found but not started because the scan stopped first.
    pub not_scanned: Vec<Job>,
    /// Why jobs were not started, when the run itself stopped them (the time limit was
    /// reached between two jobs).
    pub stopped: Option<String>,
    /// Named paths that were left out, and why.
    pub notes: Vec<String>,
}

/// Which names from outside the wordlist are asked for.
#[derive(Default)]
pub struct Follow {
    /// How many steps from the start a page may be for its links to be followed. 0 follows
    /// none.
    pub max_depth: usize,
    /// Look for the files in `leftover::FILES` in every folder found.
    pub leftovers: bool,
    /// At most this many paths are taken in one run.
    pub max_paths: usize,
    /// URLs known before the scan, by where they come from.
    pub seeds: Vec<(JobKind, Vec<String>)>,
}

/// Files that are only looks or media: asking for them says nothing.
const SKIP_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "ico", "bmp", "css", "woff", "woff2", "ttf", "otf", "eot", "mp4", "webm", "mp3",
    "wav", "ogg",
];

/// Names that change something when asked for.
const DANGEROUS: &[&str] = &[
    "logout",
    "log-out",
    "log_out",
    "logoff",
    "signout",
    "sign-out",
    "sign_out",
    "delete",
    "destroy",
    "remove",
    "unsubscribe",
    "shutdown",
    "reboot",
];

/// What a run remembers about names from outside the wordlist.
#[derive(Default)]
struct Named {
    /// URLs already queued by name, or already sent by any job.
    known: HashSet<String>,
    taken: usize,
    left_alone: Vec<String>,
    over_limit: usize,
}

impl Named {
    /// Jobs for the paths in `links` that nothing asked for yet, one per folder. Every
    /// folder on the way to a path is asked for too.
    fn jobs(&mut self, kind: JobKind, links: &[String], markers: &[&str], depth: usize, max_paths: usize) -> Vec<Job> {
        let marker = markers[0];
        let mut by_dir: Vec<(String, Vec<String>)> = Vec::new();
        for link in links {
            let Some(base) = origin(link) else { continue };
            let path = link[base.len()..].split(['?', '#']).next().unwrap_or("");
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            let mut dir = format!("{base}/");
            for (i, part) in parts.iter().enumerate() {
                let folder = i + 1 < parts.len() || path.ends_with('/');
                let name = if folder { format!("{part}/") } else { (*part).to_string() };
                let url = format!("{dir}{name}");
                let next_dir = format!("{dir}{part}/");
                // Cloudflare's own paths, not the site's
                if *part == "cdn-cgi" {
                    break;
                }
                let lower = part.to_ascii_lowercase();
                let (stem, ext) = lower.rsplit_once('.').unwrap_or((&lower, ""));
                if DANGEROUS.contains(&stem) {
                    if !self.left_alone.contains(&url) {
                        self.left_alone.push(url);
                    }
                    break;
                }
                // a marker in the path would be replaced by the word
                if markers.iter().any(|m| url.contains(m)) || !sent_as_written(&url) {
                    break;
                }
                if !(!folder && SKIP_EXT.contains(&ext)) && !self.known.contains(&url) {
                    if self.taken >= max_paths {
                        self.over_limit += 1;
                    } else {
                        self.taken += 1;
                        self.known.insert(url);
                        match by_dir.iter_mut().find(|(d, _)| *d == dir) {
                            Some((_, words)) => words.push(name),
                            None => by_dir.push((dir.clone(), vec![name])),
                        }
                    }
                }
                dir = next_dir;
            }
        }
        by_dir.into_iter().map(|(dir, words)| Job { kind, url: format!("{dir}{marker}"), depth, words: Some(words), only: None }).collect()
    }

    fn notes(&self) -> Vec<String> {
        let mut n = Vec::new();
        if !self.left_alone.is_empty() {
            let shown: Vec<&str> = self.left_alone.iter().take(5).map(String::as_str).collect();
            let more = self.left_alone.len().saturating_sub(shown.len());
            n.push(format!(
                "did not request {} that may sign out or delete: {}{}",
                if self.left_alone.len() == 1 { "1 path".to_string() } else { format!("{} paths", self.left_alone.len()) },
                shown.join(", "),
                if more > 0 { format!(" and {more} more") } else { String::new() }
            ));
        }
        if self.over_limit > 0 {
            n.push(format!("the limit for named paths was reached; {} more were not asked for (--crawl-max)", self.over_limit));
        }
        n
    }
}

/// True if the URL parser leaves this URL as it is, so the path asked is the path named.
fn sent_as_written(url: &str) -> bool {
    !url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        && reqwest::Url::parse(url).is_ok_and(|u| {
            let after = |s: &str| s.split_once("://").and_then(|(_, r)| r.find('/').map(|i| r[i..].to_string()));
            after(u.as_str()) == after(url)
        })
}

pub struct Recursion {
    pub max_depth: usize,
    /// Status codes (inclusive ranges) that count as a folder even without a trailing slash.
    pub status_ranges: Vec<(u16, u16)>,
}

pub fn view_of<'a>(r: &'a WordResult, h: &'a Hit) -> View<'a> {
    View {
        status: h.status,
        size: h.raw_len,
        words: h.words,
        lines: h.lines,
        time_ms: h.time_ms,
        content_type: &h.content_type,
        title: h.title.as_deref().unwrap_or(""),
        redirect: h.redirect.as_deref().unwrap_or(""),
        body: &h.body,
        word: r.words.first().map_or("", String::as_str),
        headers: &h.headers,
    }
}

/// `https://host:port` of a URL.
fn origin(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find('/').unwrap_or(rest.len());
    Some(&url[..scheme.len() + 3 + end])
}

/// The folder this hit stands for, as a URL ending in `/`, if it is one.
pub fn folder_of(r: &WordResult, h: &Hit, status_ranges: &[(u16, u16)]) -> Option<String> {
    let base = r.request.url.split('?').next().unwrap_or("");
    if base.ends_with('/') {
        return Some(base.to_string());
    }
    let with_slash = format!("{base}/");
    if let Some(loc) = &h.redirect {
        // compared as the client would send them: `docs/` and `/Old%20Site/` count too
        let loc = loc.split('?').next().unwrap_or("");
        let leads_to = reqwest::Url::parse(base).and_then(|b| b.join(loc)).ok();
        if leads_to.is_some() && leads_to == reqwest::Url::parse(&with_slash).ok() {
            return Some(with_slash);
        }
    }
    status_ranges.iter().any(|&(a, b)| (a..=b).contains(&h.status)).then_some(with_slash)
}

/// Old-copy names tried for a file found as `name`: editor backups, swap files, rotated and
/// packed files, and the names people and file managers give a copy.
pub fn copy_names(name: &str) -> Vec<String> {
    let mut v = vec![
        format!("{name}.bak"),
        format!("{name}.old"),
        format!("{name}.orig"),
        format!("{name}.save"),
        format!("{name}.tmp"),
        format!("{name}~"),
        format!("{name}.swp"),
        format!(".{name}.swp"),
        format!("{name}.txt"),
        format!("{name}.1"),
        format!("{name}.dist"),
        format!("{name}.gz"),
        format!("{name}.zip"),
        format!("Copy%20of%20{name}"),
    ];
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
    {
        v.push(format!("{stem}.bak"));
        v.push(format!("{stem}.old"));
        for mark in ["_old", "-old", ".old", "_bak", ".bak", "_backup", "-copy", "%20-%20Copy", "2"] {
            v.push(format!("{stem}{mark}.{ext}"));
        }
    }
    v
}

/// Names of a folder's packed copy, next to the folder `name`.
pub fn archive_names(name: &str) -> Vec<String> {
    ["zip", "tar.gz", "tgz", "rar", "7z", "bak", "old"].iter().map(|e| format!("{name}.{e}")).collect()
}

/// Names of a whole site's packed copy or database dump, which are often called after the
/// host: `shop.example.com.zip`, `example.com.sql`, `example.tar.gz`. An address gives none.
pub fn site_copy_names(url: &str) -> Vec<String> {
    let host = reqwest::Url::parse(url).ok().and_then(|u| u.domain().map(str::to_string)).unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let mut names = vec![host];
    let mut rest = host;
    while let Some((label, parent)) = rest.split_once('.') {
        // `co.uk` is nobody's site
        let is_suffix = ["co", "com", "org", "net", "ac", "gov", "edu"].contains(&parent.split('.').next().unwrap_or(""));
        if is_suffix || !parent.contains('.') {
            names.push(label);
            break;
        }
        names.push(parent);
        rest = parent;
    }
    let mut out = Vec::new();
    for n in names.into_iter().filter(|n| !n.is_empty()) {
        for e in ["zip", "tar.gz", "sql"] {
            let name = format!("{n}.{e}");
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// The folder (ending in `/`) and file name of a hit's URL, if it names a file.
pub fn split_file(url: &str) -> Option<(&str, &str)> {
    let base = url.split(['?', '#']).next().unwrap_or("");
    let after_host = base.split_once("://")?.1;
    if !after_host.contains('/') {
        return None;
    }
    let i = base.rfind('/')?;
    let name = &base[i + 1..];
    (!name.is_empty()).then(|| (&base[..=i], name))
}

/// The plan for one job: the same request, aimed at the job's URL, with the job's words.
fn plan_for(plan: &Plan, job: &Job) -> Plan {
    let mut p = plan.clone();
    p.template.url = job.url.clone();
    p.warnings.clear();
    if let Some(words) = &job.words {
        p.lists = vec![Wordlist { words: words.clone(), duplicates_removed: 0, gaps: 0 }];
        p.combos = Combos::new(vec![words.len()], p.combos.mode());
        p.total = words.len();
        // names built from hits are sent as they are
        p.encoders.clear();
    }
    p
}

/// Copies jobs for the files and folders among `fr`'s shown hits, one per folder they are
/// in. URLs in `known` are left out: they were asked for.
fn copies_jobs(fr: &FolderReport, known: &mut HashSet<String>, marker: &str) -> Vec<Job> {
    let mut by_dir: Vec<(String, Vec<String>)> = Vec::new();
    let mut add = |dir: &str, names: Vec<String>| {
        for name in names {
            if known.insert(format!("{dir}{name}")) {
                match by_dir.iter_mut().find(|(d, _)| d == dir) {
                    Some((_, words)) => words.push(name),
                    None => by_dir.push((dir.to_string(), vec![name])),
                }
            }
        }
    };
    if fr.kind == JobKind::Folder
        && fr.depth == 0
        && let Some(dir) = fr.url.strip_suffix(marker).filter(|d| d.ends_with('/'))
    {
        add(dir, site_copy_names(&fr.url));
    }
    for (r, h) in fr.shown_hits() {
        let folder = folder_of(r, h, &[]);
        let url = folder.as_deref().map_or(r.request.url.as_str(), |f| f.trim_end_matches('/'));
        if let Some((dir, name)) = split_file(url) {
            add(dir, if folder.is_some() { archive_names(name) } else { copy_names(name) });
        }
    }
    by_dir
        .into_iter()
        .map(|(dir, words)| Job { kind: JobKind::Copies, url: format!("{dir}{marker}"), depth: fr.depth, words: Some(words), only: None })
        .collect()
}

/// Runs the jobs in `start`, and the ones they lead to, breadth first. `on_folder` is
/// called as soon as each job is done, so output can start early.
#[allow(clippy::too_many_arguments)] // each is a separate choice of the caller
pub fn run(
    plan: &Plan,
    opts: &Options,
    filter: &Filter,
    recursion: Option<&Recursion>,
    backups: bool,
    follow: &Follow,
    start: Start,
    on_folder: &mut dyn FnMut(&FolderReport),
) -> Result<Run, String> {
    let marker = plan.specs[0].name.clone();
    let mut run = Run::default();
    let mut seen: HashSet<(JobKind, String)> = start.done.into_iter().collect();
    let mut queue: VecDeque<Job> = VecDeque::new();
    for j in start.jobs {
        // only a folder is one job: other kinds have their own words, and can come back to
        // the same folder with new ones
        if j.kind != JobKind::Folder || seen.insert((j.kind, j.url.clone())) {
            queue.push_back(j);
        }
    }
    let mut stopped = false;
    let progress = opts.progress.clone();
    let known = |n: usize| {
        if let Some(p) = &progress {
            p.jobs_known.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let markers: Vec<&str> = plan.specs.iter().map(|s| s.name.as_str()).collect();
    let mut named = Named { known: start.asked.into_iter().collect(), ..Named::default() };
    // every URL a job has sent
    let mut sent: HashSet<String> = HashSet::new();
    for (kind, urls) in &follow.seeds {
        queue.extend(named.jobs(*kind, urls, &markers, 1, follow.max_paths));
    }
    known(queue.len());

    while let Some(mut job) = queue.pop_front() {
        if !stopped && opts.deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            stopped = true;
            run.stopped = Some("the time limit (--max-time) was reached".into());
        }
        // names another job has sent meanwhile are not asked again
        if job.kind.is_named() && job.only.is_none() {
            let dir = job.url.strip_suffix(marker.as_str()).unwrap_or(&job.url).to_string();
            if let Some(words) = &mut job.words {
                words.retain(|w| !sent.contains(&format!("{dir}{w}")));
                if words.is_empty() {
                    if let Some(p) = &progress {
                        p.jobs_done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    continue;
                }
            }
        }
        if stopped {
            run.not_scanned.push(job);
            continue;
        }
        let report = scan_blocking(plan_for(plan, &job), opts.clone(), job.only.clone())?;
        sent.extend(report.results.iter().map(|r| r.request.url.clone()));
        named.known.extend(report.results.iter().map(|r| r.request.url.clone()));
        stopped = report.stopped.is_some();
        if let Some(p) = &progress {
            p.jobs_done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let queued_before = queue.len();

        let mut shown = Vec::new();
        let mut hidden = 0;
        for (i, r) in report.results.iter().enumerate() {
            if let crate::engine::Outcome::Found(h) = &r.outcome {
                if filter.keep(&view_of(r, h)) {
                    shown.push(i);
                } else {
                    hidden += 1;
                }
            }
        }
        let fr = FolderReport { kind: job.kind, url: job.url, depth: job.depth, words: job.words, report, shown, hidden };

        if fr.kind != JobKind::Copies {
            if backups {
                // checked right after their folder, before the folders below it
                for j in copies_jobs(&fr, &mut named.known, &marker).into_iter().rev() {
                    queue.push_front(j);
                }
            }
            if let Some(rec) = recursion
                && fr.depth < rec.max_depth
            {
                for (r, h) in fr.shown_hits() {
                    if let Some(dir) = folder_of(r, h, &rec.status_ranges) {
                        let child = Job::folder(format!("{dir}{marker}"), fr.depth + 1);
                        if seen.insert((child.kind, child.url.clone())) {
                            queue.push_back(child);
                        }
                    }
                }
            }
        }
        // names never lead off the site that was scanned
        let base = origin(&fr.url).map(str::to_ascii_lowercase);
        let mut queue_named = |kind: JobKind, mut urls: Vec<String>| {
            urls.retain(|u| origin(u).map(str::to_ascii_lowercase) == base);
            queue.extend(named.jobs(kind, &urls, &markers, fr.depth + 1, follow.max_paths));
        };
        if fr.depth < follow.max_depth {
            let mut links = Vec::new();
            for (r, h) in fr.shown_hits() {
                links.extend(h.facts.links.iter().cloned());
                // where a redirect on this site leads
                if let Some(to) = h.redirect.as_deref().and_then(|to| crate::harvest::resolve(&r.request.url, to)) {
                    links.push(to);
                }
            }
            queue_named(JobKind::Crawl, links);
        }
        if follow.leftovers {
            let mut names = Vec::new();
            for (r, h) in fr.shown_hits() {
                names.extend(h.facts.leftover.iter().cloned());
                if let Some(dir) = folder_of(r, h, &[]) {
                    names.extend(leftover::FILES.iter().map(|f| format!("{dir}{f}")));
                }
            }
            queue_named(JobKind::Leftover, names);
        }
        known(queue.len() - queued_before);
        on_folder(&fr);
        run.folders.push(fr);
    }
    run.notes = named.notes();
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Request;

    fn result(url: &str) -> WordResult {
        crate::engine::test_result(Request { method: "GET".into(), url: url.into(), headers: vec![], body: None })
    }

    fn hit(status: u16, redirect: Option<&str>) -> Hit {
        Hit {
            status,
            raw_len: 0,
            content_type: String::new(),
            title: None,
            title_pattern: None,
            redirect: redirect.map(str::to_string),
            words: 0,
            lines: 0,
            body: String::new(),
            confirmed: true,
            time_ms: 0,
            facts: Default::default(),
            headers: vec![],
        }
    }

    #[test]
    fn crawl_paths_become_jobs_per_folder() {
        let mut n = Named::default();
        let links: Vec<String> = [
            "http://h/a/b.js",
            "http://h/a/c/",
            "http://h/logo.png",
            "http://h/account/logout",
            "http://h/x/TALLY",
            "http://h/a/b.js",
            "http://h/",
        ]
        .map(String::from)
        .to_vec();
        let jobs = n.jobs(JobKind::Crawl, &links, &["TALLY"], 1, 100);
        let got: Vec<(&str, Vec<&str>)> =
            jobs.iter().map(|j| (j.url.as_str(), j.words.iter().flatten().map(String::as_str).collect())).collect();
        assert_eq!(got, vec![("http://h/TALLY", vec!["a/", "account/", "x/"]), ("http://h/a/TALLY", vec!["b.js", "c/"])]);
        assert_eq!(n.left_alone, vec!["http://h/account/logout"]);
        // known paths are not queued twice, and the limit is counted
        assert!(n.jobs(JobKind::Crawl, &links, &["TALLY"], 1, 100).is_empty());
        assert!(n.jobs(JobKind::Crawl, &["http://h/new".to_string()], &["TALLY"], 1, 5).is_empty());
        assert_eq!(n.over_limit, 1);
    }

    #[test]
    fn folder_detection() {
        let none: &[(u16, u16)] = &[];
        // trailing slash
        assert_eq!(folder_of(&result("http://h/a/"), &hit(200, None), none).as_deref(), Some("http://h/a/"));
        // a redirect to the same URL plus a slash, absolute or relative to the host
        assert_eq!(folder_of(&result("http://h/a"), &hit(301, Some("/a/")), none).as_deref(), Some("http://h/a/"));
        assert_eq!(folder_of(&result("http://h:8080/a"), &hit(301, Some("http://h:8080/a/")), none).as_deref(), Some("http://h:8080/a/"));
        // a redirect somewhere else is not a folder
        assert_eq!(folder_of(&result("http://h/a"), &hit(301, Some("/login")), none), None);
        assert_eq!(folder_of(&result("http://h/a"), &hit(301, Some("http://evil/a/")), none), None);
        // a plain file is not a folder, unless the user lists its status
        assert_eq!(folder_of(&result("http://h/a"), &hit(200, None), none), None);
        assert_eq!(folder_of(&result("http://h/a"), &hit(403, None), &[(403, 403)]).as_deref(), Some("http://h/a/"));
        // the query string is ignored
        assert_eq!(folder_of(&result("http://h/a?x=1"), &hit(301, Some("/a/?x=1")), none).as_deref(), Some("http://h/a/"));
    }

    #[test]
    fn copy_names_for_a_file() {
        assert_eq!(
            copy_names("config.php"),
            vec![
                "config.php.bak",
                "config.php.old",
                "config.php.orig",
                "config.php.save",
                "config.php.tmp",
                "config.php~",
                "config.php.swp",
                ".config.php.swp",
                "config.php.txt",
                "config.php.1",
                "config.php.dist",
                "config.php.gz",
                "config.php.zip",
                "Copy%20of%20config.php",
                "config.bak",
                "config.old",
                "config_old.php",
                "config-old.php",
                "config.old.php",
                "config_bak.php",
                "config.bak.php",
                "config_backup.php",
                "config-copy.php",
                "config%20-%20Copy.php",
                "config2.php",
            ]
        );
        // no extension, or a dot file: no stem variants
        assert_eq!(copy_names("README").len(), 14);
        assert_eq!(copy_names(".htaccess").len(), 14);
    }

    #[test]
    fn site_copies_are_named_after_the_host() {
        let names = site_copy_names("https://www.shop.example.com:8443/a/TALLY");
        for n in ["shop.example.com.zip", "example.com.sql", "example.tar.gz"] {
            assert!(names.iter().any(|x| x == n), "{n} not in {names:?}");
        }
        assert!(site_copy_names("http://shop.co.uk/TALLY").iter().all(|n| n.starts_with("shop.")));
        assert!(!names.iter().any(|n| n.starts_with("com.") || n.starts_with("www")), "{names:?}");
        assert!(site_copy_names("http://127.0.0.1:8080/TALLY").is_empty());
        assert_eq!(site_copy_names("http://intranet/TALLY"), ["intranet.zip", "intranet.tar.gz", "intranet.sql"]);
    }

    #[test]
    fn kinds_read_back() {
        assert!(JobKind::ALL.iter().all(|k| JobKind::from_name(k.name()) == Some(*k)));
        assert_eq!(JobKind::from_name("other"), None);
    }

    #[test]
    fn splitting_a_file_url() {
        assert_eq!(split_file("http://h/a/b.php?x=1"), Some(("http://h/a/", "b.php")));
        assert_eq!(split_file("http://h/b"), Some(("http://h/", "b")));
        assert_eq!(split_file("http://h/a/"), None);
        assert_eq!(split_file("http://h"), None);
    }

    #[test]
    fn origin_of_url() {
        assert_eq!(origin("https://h.test/a/b"), Some("https://h.test"));
        assert_eq!(origin("http://h:81"), Some("http://h:81"));
        assert_eq!(origin("nonsense"), None);
    }
}
