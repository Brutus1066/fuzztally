//! Runs a scan folder by folder. Without recursion that is one folder. With recursion,
//! every shown hit that is a folder gets its own scan, with its own calibration, so a
//! not-found page learned for one folder never hides a real page in another.
//!
//! Folders are found three ways: the URL ends in `/`, a redirect points to the same URL
//! plus `/`, or the status is one the user listed with `--recursion-status`. A folder is
//! scanned once, and never deeper than `--recursion-depth`, which also ends loops such as
//! `/a/a/a/...` on servers that answer for every depth.

use crate::engine::{Hit, Options, Report, WordResult, scan_blocking};
use crate::filter::{Filter, View};
use crate::prepare::Plan;
use std::collections::{HashSet, VecDeque};

pub struct FolderReport {
    /// The template URL scanned, e.g. `https://site.test/docs/TALLY`.
    pub url: String,
    pub depth: usize,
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
    /// Folders found but not scanned because the scan stopped first.
    pub not_scanned: Vec<String>,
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
        content_type: &h.content_type,
        title: h.title.as_deref().unwrap_or(""),
        redirect: h.redirect.as_deref().unwrap_or(""),
        body: &h.body,
        word: r.words.first().map_or("", String::as_str),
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
        let loc = loc.split('?').next().unwrap_or("");
        let absolute = if loc.starts_with("http://") || loc.starts_with("https://") {
            loc.to_string()
        } else if loc.starts_with('/') {
            format!("{}{loc}", origin(base)?)
        } else {
            String::new()
        };
        if absolute == with_slash {
            return Some(with_slash);
        }
    }
    status_ranges.iter().any(|&(a, b)| (a..=b).contains(&h.status)).then_some(with_slash)
}

fn plan_for(plan: &Plan, url: String) -> Plan {
    let mut p = plan.clone();
    p.template.url = url;
    p.warnings.clear();
    p
}

/// Scans the root folder, then (with recursion) each folder found, breadth first.
/// `on_folder` is called as soon as each folder is done, so output can start early.
pub fn run(
    plan: Plan,
    opts: &Options,
    filter: &Filter,
    recursion: Option<&Recursion>,
    only: Option<Vec<usize>>,
    on_folder: &mut dyn FnMut(&FolderReport),
) -> Result<Run, String> {
    let marker = plan.specs[0].name.clone();
    let mut run = Run::default();
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(plan.template.url.clone());
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((plan.template.url.clone(), 0));
    let mut first = true;
    let mut stopped = false;

    while let Some((url, depth)) = queue.pop_front() {
        if stopped {
            run.not_scanned.push(url);
            continue;
        }
        let folder_plan = plan_for(&plan, url.clone());
        let report = scan_blocking(folder_plan, opts.clone(), if first { only.clone() } else { None })?;
        first = false;
        stopped = report.stopped.is_some();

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
        let fr = FolderReport { url, depth, report, shown, hidden };

        if let Some(rec) = recursion
            && depth < rec.max_depth
        {
            for (r, h) in fr.shown_hits() {
                if let Some(dir) = folder_of(r, h, &rec.status_ranges) {
                    let child = format!("{dir}{marker}");
                    if seen.insert(child.clone()) {
                        queue.push_back((child, depth + 1));
                    }
                }
            }
        }
        on_folder(&fr);
        run.folders.push(fr);
    }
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
            redirect: redirect.map(str::to_string),
            words: 0,
            lines: 0,
            body: String::new(),
            confirmed: true,
        }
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
    fn origin_of_url() {
        assert_eq!(origin("https://h.test/a/b"), Some("https://h.test"));
        assert_eq!(origin("http://h:81"), Some("http://h:81"));
        assert_eq!(origin("nonsense"), None);
    }
}
