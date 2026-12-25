//! The resume file: what is still to do, tied to the exact command and wordlists through
//! a plan id, so it cannot be used with a different scan.
//!
//! A scan is a list of jobs (one folder, or several with `--recursion`, plus old-copy
//! checks with `--backups`, and linked names with `--crawl`). Each job is done, partly done (with the word positions still
//! to do), or not started. Words added by `--target-words` are kept, so a resumed scan
//! uses the same words.
//!
//! ```text
//! fuzztally resume 2
//! plan 9c1f0a33e8d2b417
//! total 4658
//! added robots-only-page
//! job folder 0 part https://site.test/TALLY
//! pending 12 15 99
//! job folder 1 todo https://site.test/docs/TALLY
//! job copies 0 done https://site.test/TALLY
//! word config.php.bak
//! word config.php~
//! ```
//!
//! Files written by 0.1 (`fuzztally resume 1`, one folder) are still read.

use crate::prepare::Plan;
use crate::run::{Job, JobKind};
use std::fs;

const HEADER_V1: &str = "fuzztally resume 1";
const HEADER: &str = "fuzztally resume 2";

fn fnv1a(h: &mut u64, s: &str) {
    for b in s.bytes().chain([0xff]) {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

/// Changes when the request, the markers, the mode or any wordlist changes, or `extra`:
/// the settings that decide which jobs a scan has (recursion, filters, `--backups`,
/// `--target-words`). With no such settings `extra` is empty and the id is the one 0.1
/// wrote, so its resume files still work.
pub fn plan_id(plan: &Plan, extra: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let t = &plan.template;
    fnv1a(&mut h, &t.method);
    fnv1a(&mut h, &t.url);
    for (k, v) in &t.headers {
        fnv1a(&mut h, k);
        fnv1a(&mut h, v);
    }
    fnv1a(&mut h, t.body.as_deref().unwrap_or("\u{0}none"));
    fnv1a(&mut h, &format!("{:?}", plan.combos.mode()));
    // --vhost: where the names are asked, which the URL does not say
    if let Some(c) = &plan.connect {
        fnv1a(&mut h, &c.domain);
        for a in &c.addresses {
            fnv1a(&mut h, &a.to_string());
        }
    }
    for (s, l) in plan.specs.iter().zip(&plan.lists) {
        fnv1a(&mut h, &s.name);
        for w in &l.words {
            fnv1a(&mut h, w);
        }
    }
    if !extra.is_empty() {
        fnv1a(&mut h, extra);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Done,
    /// Started; these word positions are still to do.
    Part(Vec<usize>),
    /// Not started.
    Todo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedJob {
    pub kind: JobKind,
    pub depth: usize,
    pub url: String,
    pub state: State,
    /// The words of every kind of job but a folder job.
    pub words: Option<Vec<String>>,
}

impl SavedJob {
    /// The job to run again, or `None` if it is done.
    pub fn to_job(&self) -> Option<Job> {
        let only = match &self.state {
            State::Done => return None,
            State::Part(p) => Some(p.clone()),
            State::Todo => None,
        };
        Some(Job { kind: self.kind, url: self.url.clone(), depth: self.depth, words: self.words.clone(), only })
    }

    /// Words still to do in this job.
    pub fn left(&self, total: usize) -> usize {
        match &self.state {
            State::Done => 0,
            State::Part(p) => p.len(),
            State::Todo => self.words.as_ref().map_or(total, Vec::len),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    /// Words `--target-words` added to the end of the wordlist.
    pub added: Vec<String>,
    pub jobs: Vec<SavedJob>,
}

/// `id` comes from `plan_id` before any added words; `total` is the wordlist size with
/// them.
/// Where a new scan saves what is left: `path`, unless a file there holds the leftovers of
/// a different scan (or is not a resume file at all). Then `path` with a number.
pub fn free_path(path: &str, id: &str) -> String {
    let ours = |p: &str| match fs::read_to_string(p) {
        Ok(text) => parse(p, &text).is_ok_and(|(other, _, _)| other == id),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    let (stem, ext) = path.rsplit_once('.').unwrap_or((path, "resume"));
    std::iter::once(path.to_string())
        .chain((2..100).map(|n| format!("{stem}-{n}.{ext}")))
        .find(|p| ours(p))
        .unwrap_or_else(|| format!("{stem}-{id}.{ext}"))
}

pub fn write(path: &str, id: &str, total: usize, saved: &Saved) -> std::io::Result<()> {
    let mut out = format!("{HEADER}\nplan {id}\ntotal {total}\n");
    for w in &saved.added {
        out.push_str(&format!("added {w}\n"));
    }
    for j in &saved.jobs {
        let state = match j.state {
            State::Done => "done",
            State::Part(_) => "part",
            State::Todo => "todo",
        };
        out.push_str(&format!("job {} {} {state} {}\n", j.kind.name(), j.depth, j.url));
        for w in j.words.iter().flatten() {
            out.push_str(&format!("word {w}\n"));
        }
        if let State::Part(p) = &j.state {
            let list: Vec<String> = p.iter().map(usize::to_string).collect();
            out.push_str(&format!("pending {}\n", list.join(" ")));
        }
    }
    fs::write(path, out)
}

/// Reads the plan id, the total and the rest of the file, without checking them.
fn parse(path: &str, text: &str) -> Result<(String, String, Saved), String> {
    let damaged = |why: String| format!("resume file '{path}' is damaged ({why})");
    let mut lines = text.lines().peekable();
    let header = lines.next();
    let v1 = header == Some(HEADER_V1);
    if !v1 && header != Some(HEADER) {
        return Err(format!("'{path}' is not a fuzztally resume file"));
    }
    let mut field = |name: &str| -> Result<String, String> {
        lines
            .next()
            .and_then(|l| l.strip_prefix(name))
            .and_then(|l| l.strip_prefix(' ').or(Some(l)))
            .map(str::to_string)
            .ok_or_else(|| damaged(format!("no '{name}' line")))
    };
    let id = field("plan")?;
    let total = field("total")?;
    let positions = |list: &str| -> Result<Vec<usize>, String> {
        list.split_whitespace().map(|p| p.parse().map_err(|_| damaged(format!("'{p}'")))).collect()
    };
    if v1 {
        let pending = positions(&field("pending")?)?;
        // the URL is filled in by `read`, which knows the plan
        let job = SavedJob { kind: JobKind::Folder, depth: 0, url: String::new(), state: State::Part(pending), words: None };
        return Ok((id, total, Saved { added: vec![], jobs: vec![job] }));
    }

    let mut saved = Saved::default();
    while let Some(line) = lines.next() {
        if let Some(w) = line.strip_prefix("added ") {
            if !saved.jobs.is_empty() {
                return Err(damaged("an 'added' line after the jobs".into()));
            }
            saved.added.push(w.to_string());
            continue;
        }
        let rest = line.strip_prefix("job ").ok_or_else(|| damaged(format!("unexpected line '{line}'")))?;
        let mut parts = rest.splitn(4, ' ');
        let (kind, depth, state, url) = (parts.next(), parts.next(), parts.next(), parts.next());
        let kind = match kind {
            Some(k) => JobKind::from_name(k).ok_or_else(|| damaged(format!("unknown job in '{line}'")))?,
            None => return Err(damaged(format!("unknown job in '{line}'"))),
        };
        let depth: usize = depth.and_then(|d| d.parse().ok()).ok_or_else(|| damaged(format!("no depth in '{line}'")))?;
        let url = url.filter(|u| !u.is_empty()).ok_or_else(|| damaged(format!("no URL in '{line}'")))?.to_string();
        let mut words = None;
        if kind != JobKind::Folder {
            let mut w = Vec::new();
            while let Some(l) = lines.peek().and_then(|l| l.strip_prefix("word ")) {
                w.push(l.to_string());
                lines.next();
            }
            if w.is_empty() {
                return Err(damaged(format!("no words for '{line}'")));
            }
            words = Some(w);
        }
        let state = match state {
            Some("done") => State::Done,
            Some("todo") => State::Todo,
            Some("part") => {
                let p = lines
                    .next()
                    .and_then(|l| l.strip_prefix("pending"))
                    .ok_or_else(|| damaged(format!("no 'pending' line after '{line}'")))?;
                State::Part(positions(p)?)
            }
            _ => return Err(damaged(format!("unknown state in '{line}'"))),
        };
        saved.jobs.push(SavedJob { kind, depth, url, state, words });
    }
    Ok((id, total, saved))
}

/// Reads a resume file, checking it belongs to this exact scan. `plan` is the plan before
/// any added words; `extra` is what `plan_id` was given.
pub fn read(path: &str, plan: &Plan, extra: &str) -> Result<Saved, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read resume file '{path}': {e}"))?;
    let (id, total, mut saved) = parse(path, &text)?;
    let different =
        || format!("resume file '{path}' belongs to a different scan: use the same URL, headers, body, mode, wordlists and options");
    if id != plan_id(plan, extra) {
        return Err(different());
    }
    // counted as the scan counted them: with several lists each added word is many requests,
    // and one that cannot be sent as written is none
    let full = if saved.added.is_empty() {
        plan.total
    } else {
        let mut p = plan.clone();
        p.add_words(plan.path_list().ok_or_else(different)?, &saved.added)?;
        p.total
    };
    if total != full.to_string() {
        return Err(different());
    }
    let total = full;
    let damaged = |why: String| format!("resume file '{path}' is damaged ({why})");
    if text.starts_with(HEADER_V1) {
        saved.jobs[0].url = plan.template.url.clone();
    }
    match saved.jobs.first() {
        Some(j) if j.kind == JobKind::Folder && j.url == plan.template.url && j.depth == 0 => {}
        _ => return Err(damaged("the first job is not the URL given".into())),
    }
    let marker = &plan.specs[0].name;
    for j in &saved.jobs {
        if j.kind != JobKind::Folder && !j.url.ends_with(marker.as_str()) {
            return Err(damaged(format!("'{}' does not end with the marker", j.url)));
        }
        let size = j.words.as_ref().map_or(total, Vec::len);
        if let State::Part(p) = &j.state
            && let Some(&n) = p.iter().find(|&&n| n >= size)
        {
            return Err(damaged(format!("index {n} out of range")));
        }
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(kind: JobKind, depth: usize, url: &str, state: State, words: Option<Vec<&str>>) -> SavedJob {
        SavedJob { kind, depth, url: url.into(), state, words: words.map(|w| w.into_iter().map(String::from).collect()) }
    }

    #[test]
    fn write_then_parse_gives_the_same_jobs() {
        let saved = Saved {
            added: vec!["from-robots".into(), "app.js".into()],
            jobs: vec![
                job(JobKind::Folder, 0, "http://h/TALLY", State::Part(vec![3, 9]), None),
                job(JobKind::Copies, 0, "http://h/TALLY", State::Todo, Some(vec!["a.bak", "a~"])),
                job(JobKind::Leftover, 1, "http://h/TALLY", State::Todo, Some(vec!["Old%20Site"])),
                job(JobKind::Leftover, 2, "http://h/TALLY", State::Part(vec![0]), Some(vec![".DS_Store", "x"])),
                job(JobKind::Folder, 1, "http://h/docs/TALLY", State::Done, None),
                job(JobKind::Folder, 1, "http://h/a b/TALLY", State::Part(vec![]), None),
            ],
        };
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("r");
        let p = p.to_str().unwrap();
        write(p, "abc", 12, &saved).unwrap();
        let (id, total, back) = parse(p, &fs::read_to_string(p).unwrap()).unwrap();
        assert_eq!((id.as_str(), total.as_str()), ("abc", "12"));
        assert_eq!(back, saved);
    }

    #[test]
    fn version_1_files_are_read() {
        let (id, total, saved) = parse("r", "fuzztally resume 1\nplan x\ntotal 5\npending 1 4\n").unwrap();
        assert_eq!((id.as_str(), total.as_str()), ("x", "5"));
        assert_eq!(saved.jobs.len(), 1);
        assert_eq!(saved.jobs[0].state, State::Part(vec![1, 4]));
    }

    #[test]
    fn damaged_files_are_refused() {
        for bad in [
            "not a resume file\n",
            "fuzztally resume 2\nplan x\n",
            "fuzztally resume 2\nplan x\ntotal 5\njob folder 0 part http://h/TALLY\n",
            "fuzztally resume 2\nplan x\ntotal 5\njob folder x done http://h/TALLY\n",
            "fuzztally resume 2\nplan x\ntotal 5\njob copies 0 todo http://h/TALLY\n",
            "fuzztally resume 2\nplan x\ntotal 5\njob folder 0 maybe http://h/TALLY\n",
            "fuzztally resume 2\nplan x\ntotal 5\njob folder 0 part http://h/TALLY\npending 1 x\n",
            "fuzztally resume 2\nplan x\ntotal 5\nsomething else\n",
        ] {
            assert!(parse("r", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_is_left() {
        assert_eq!(job(JobKind::Folder, 0, "u", State::Todo, None).left(7), 7);
        assert_eq!(job(JobKind::Copies, 0, "u", State::Todo, Some(vec!["a", "b"])).left(7), 2);
        assert_eq!(job(JobKind::Folder, 0, "u", State::Part(vec![1]), None).left(7), 1);
        assert_eq!(job(JobKind::Folder, 0, "u", State::Done, None).to_job(), None);
    }

    /// A saved scan must not carry on against another server: with --vhost the address in
    /// -u is not part of the URL that is hashed.
    #[test]
    fn the_server_behind_a_vhost_scan_is_part_of_the_plan_id() {
        use clap::Parser;
        let d = tempfile::tempdir().unwrap();
        let words = d.path().join("w.txt");
        fs::write(&words, "a\nb\n").unwrap();
        let id = |server: &str, domain: &str| {
            let args =
                crate::cli::Args::try_parse_from(["fuzztally", "-u", server, "--vhost", domain, "-w", words.to_str().unwrap()]).unwrap();
            plan_id(&crate::prepare::prepare(&args).unwrap(), "")
        };
        let base = id("http://127.0.0.1:8080/", "site.test");
        assert_eq!(base, id("http://127.0.0.1:8080/", "site.test"));
        assert_ne!(base, id("http://127.0.0.2:8080/", "site.test"), "another server");
        assert_ne!(base, id("http://127.0.0.1:8080/", "other.test"), "another domain");
    }
}
