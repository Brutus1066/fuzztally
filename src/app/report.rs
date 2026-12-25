//! Turning a finished scan into what is printed: hits, parameters and totals.

use super::scan::Scan;
use super::text::{plain, plural, size, thousands};
use fuzztally::engine::{Hit, WordResult};
use fuzztally::insight;
use fuzztally::normalize::readable;
use fuzztally::output::{self, Record, Summary};
use fuzztally::params::Discovery;
use fuzztally::run::{FolderReport, JobKind, Run};
use std::io::Write;

/// What to show for a hit: the path when the marker is in the URL, else the words.
fn label(url_has_marker: bool, r: &WordResult) -> String {
    if url_has_marker {
        let u = &r.request.url;
        match u.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])) {
            Some(path) => path.to_string(),
            None => u.clone(),
        }
    } else {
        r.words.join(" ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Table,
    Jsonl,
    Silent,
    Brief,
}

/// A hit as it is written to the result files.
pub fn record(r: &WordResult, h: &Hit, kind: JobKind, url_shows_words: bool) -> Record {
    Record {
        input: if url_shows_words { vec![] } else { r.words.clone() },
        priority: insight::priority(h.status, &h.facts),
        tags: h.facts.tags.clone(),
        tech: h.facts.tech.clone(),
        forms: h.facts.forms.clone(),
        params: h.facts.params.clone(),
        allow: h.facts.allow.clone(),
        api: h.facts.api.clone(),
        found_by: kind.found_by(),
        method: r.request.method.clone(),
        url: r.request.url.clone(),
        status: h.status,
        size: h.raw_len,
        words: h.words,
        lines: h.lines,
        content_type: h.content_type.clone(),
        title: h.title.clone(),
        title_pattern: h.title_pattern.clone(),
        redirect: h.redirect.clone(),
        confirmed: h.confirmed,
        time_ms: h.time_ms,
        found_params: Vec::new(),
    }
}

/// One page's discovered parameters, as lines under the hits (standard error when
/// standard output is for machines).
pub fn print_params(d: &Discovery, out: Out) {
    let mut text = String::new();
    if d.found.is_empty() && d.unstable.is_empty() && d.unanswered.is_empty() && d.not_tried == 0 && d.notes.is_empty() {
        text.push_str(&format!("params {}: none of {} names change the page\n", d.url, thousands(d.tried as u64)));
    } else {
        text.push_str(&format!("params {}: {} found of {} names\n", d.url, d.found.len(), thousands(d.tried as u64)));
        for f in &d.found {
            text.push_str(&format!("  {:<24} {}\n", f.name, f.how));
        }
        if !d.unstable.is_empty() {
            text.push_str(&format!("  unstable (differed once, not when asked again): {}\n", d.unstable.join(", ")));
        }
        if !d.unanswered.is_empty() {
            let shown: Vec<String> = d.unanswered.iter().take(10).map(|(n, why)| format!("{n} ({why})")).collect();
            text.push_str(&format!("  unanswered: {}{}\n", shown.join(", "), if d.unanswered.len() > 10 { ", ..." } else { "" }));
        }
        if d.not_tried > 0 {
            text.push_str(&format!("  not tried: {}\n", d.not_tried));
        }
        for n in &d.notes {
            text.push_str(&format!("  note: {n}\n"));
        }
    }
    let text: String = text.lines().map(|l| plain(l) + "\n").collect();
    if out == Out::Table {
        print!("{text}");
    } else {
        eprint!("{text}");
    }
}

/// The hits of one finished folder, in the form standard output is meant to take.
pub fn print_folder(f: &FolderReport, url_has_marker: bool, url_shows_words: bool, show_header: bool, out: Out) {
    let mut stdout = std::io::stdout().lock();
    match out {
        Out::Table => {}
        // printed once, at the end
        Out::Brief => return,
        Out::Jsonl => {
            for (r, h) in f.shown_hits() {
                let _ = writeln!(stdout, "{}", output::json_line(&record(r, h, f.kind, url_shows_words)));
            }
            let _ = stdout.flush();
            return;
        }
        Out::Silent => {
            for (r, _) in f.shown_hits() {
                let _ = writeln!(stdout, "{}", r.request.url);
            }
            let _ = stdout.flush();
            return;
        }
    }
    drop(stdout);
    if show_header {
        let n = thousands(f.report.tally().words as u64);
        let names = plural(f.report.tally().words, "name", "names");
        match f.kind {
            JobKind::Folder => println!("{}  ({n} words)", plain(&f.url)),
            JobKind::Copies => println!("{}  (old copies of what was found, {names})", plain(&f.url)),
            JobKind::Crawl => println!("{}  (named by pages found, {names})", plain(&f.url)),
            JobKind::Leftover => println!("{}  (leftover files and the names in them, {names})", plain(&f.url)),
            JobKind::Archive => println!("{}  (seen by the web archive, {names})", plain(&f.url)),
            JobKind::Listed => println!("{}  (from --url-list, {names})", plain(&f.url)),
        }
    }
    let hits: Vec<_> = f.shown_hits().collect();
    let name = |r: &WordResult| {
        let mut name = label(url_has_marker, r);
        if url_has_marker && !url_shows_words {
            name.push_str(&format!("  [{}]", r.words.join(" ")));
        }
        plain(&name)
    };
    let width = hits.iter().map(|(r, _)| name(r).chars().count()).max().unwrap_or(0).min(60);
    for (r, h) in hits {
        let mut line = format!("{:<3}  {:<width$}  {:>8}", h.status, name(r), size(h.raw_len));
        if let Some(to) = &h.redirect {
            line.push_str(&format!("  -> {}", plain(to)));
        }
        if let Some(t) = &h.title {
            line.push_str(&format!("  \"{}\"", plain(t)));
        }
        if !h.facts.tags.is_empty() {
            line.push_str(&format!("  [{}]", h.facts.tags.join(", ")));
        }
        if !h.facts.allow.is_empty() {
            line.push_str(&format!("  allows {}", h.facts.allow.join(" ")));
        }
        if !h.confirmed {
            line.push_str("  (not fully confirmed: a check got no answer or was not made)");
        }
        println!("{line}");
    }
}

/// Where a word was asked, for the lists of unfinished words: the URL, and the words when
/// the URL does not show them.
pub fn place(r: &WordResult, url_shows_words: bool) -> String {
    if url_shows_words { r.request.url.clone() } else { format!("{}  [{}]", r.request.url, r.words.join(" ")) }
}

/// `--explain`: the not-found pages learned in a folder.
pub fn explain(f: &FolderReport) {
    eprintln!("not-found kinds learned in {}:", plain(&f.url));
    if f.report.clusters.list.is_empty() {
        eprintln!("  none: the target gave no usable answer to the calibration probes");
    }
    for c in &f.report.clusters.list {
        let mut line = format!(
            "  #{}  HTTP {}  {}  title {}  {}  from {}",
            c.id,
            c.status,
            if c.content_type.is_empty() { "-" } else { &c.content_type },
            c.title.as_ref().map_or("-".to_string(), |t| format!("\"{}\"", plain(&readable(t)))),
            if c.len.0 == c.len.1 { format!("{} B", c.len.0) } else { format!("{}-{} B", c.len.0, c.len.1) },
            c.source,
        );
        if let Some(to) = &c.redirect {
            line.push_str(&format!(", redirect to {}", plain(&readable(to))));
        }
        line.push_str(if c.trusted { ", trusted" } else { ", not verified" });
        if !c.active {
            line.push_str(", retired: it was a passing page, not a real not-found page");
        }
        eprintln!("{}", plain(&line));
    }
    eprintln!("  a word is reported when its reply matches none of these, and is the same on a second request");
}

/// A line that belongs to the results when a person reads them, and to standard error
/// when standard output is for a program.
pub fn say(out: Out, line: &str) {
    if out == Out::Table {
        println!("{line}");
    } else {
        eprintln!("{line}");
    }
}

/// The totals over every folder, and the hits to write out.
pub struct Totals {
    pub summary: Summary,
    pub records: Vec<Record>,
    copy_names: usize,
    kinds: usize,
    retried: usize,
}

pub fn totals(scan: &Scan, run: &Run) -> Totals {
    let folder_jobs = run.folders.iter().filter(|f| f.kind == JobKind::Folder).count();
    let mut sum =
        Summary { target: scan.plan.template.url.clone(), folders: folder_jobs, requests: scan.setup_requests, ..Summary::default() };
    if scan.plan.targets.len() > 1 {
        sum.targets = scan.plan.targets.clone();
    }
    let mut copy_names = 0;
    let mut kinds = 0;
    let mut retried = 0;
    let mut stopped: Option<String> = None;
    let mut records = Vec::new();
    for f in &run.folders {
        let t = f.report.tally();
        sum.words += t.words;
        sum.found += t.found;
        sum.shown += f.shown.len();
        sum.hidden_by_filters += f.hidden;
        sum.not_found += t.not_found;
        sum.unstable += t.unstable;
        sum.unanswered += t.unanswered;
        sum.not_tried += t.not_tried;
        sum.challenged += f.report.challenged;
        sum.requests += f.report.requests;
        sum.causes.merge(&f.report.causes());
        for (r, w) in f.report.withdrawn() {
            sum.withdrawn.push(output::WithdrawnRecord {
                url: plain(&r.request.url),
                words: r.words.iter().map(|w| plain(w)).collect(),
                reason: w.reason,
                first: w.first.clone(),
                later: w.later.clone(),
            });
        }
        for c in &f.report.clusters.list {
            sum.calibration.learned += 1;
            match c.source {
                "calibration" => sum.calibration.from_calibration += 1,
                "confirmation" => sum.calibration.from_confirmation += 1,
                _ => {}
            }
            if !c.active {
                sum.calibration.retired += 1;
            }
        }
        sum.calibration.drift.block_page += f.report.drift.block_page;
        sum.calibration.drift.rate_limit += f.report.drift.rate_limit;
        sum.calibration.drift.page_changed += f.report.drift.page_changed;
        if f.kind == JobKind::Copies {
            copy_names += t.words;
        }
        kinds += t.kinds;
        retried += t.retried;
        stopped = stopped.or_else(|| f.report.stopped.clone());
        for (r, h) in f.shown_hits() {
            records.push((
                format!("{:?}", (&r.request.method, &r.request.url, &r.request.headers, &r.request.body)),
                record(r, h, f.kind, scan.url_shows_words),
            ));
        }
    }
    // --recursion and --crawl can both reach a page; it is listed once
    let mut listed = std::collections::HashSet::new();
    // Told apart by the whole request: with the word in the body or a header, every hit has the same URL.
    records.retain(|(sent, _)| listed.insert(sent.clone()));
    let records = records.into_iter().map(|(_, r)| r).collect();
    sum.stopped = stopped.or_else(|| run.stopped.clone());
    Totals { summary: sum, records, copy_names, kinds, retried }
}

/// The line under the hits: how every word ended, and what it cost.
pub fn summary_line(scan: &Scan, totals: &Totals) -> String {
    let sum = &totals.summary;
    let kinds_text = if totals.kinds == 1 { "1 kind".to_string() } else { format!("{} kinds", totals.kinds) };
    let mut line = format!(
        "{} words: {} found, {} not found ({kinds_text}), {} unanswered",
        thousands(sum.words as u64),
        sum.found,
        thousands(sum.not_found as u64),
        sum.unanswered
    );
    if sum.unstable > 0 {
        line.push_str(&format!(", {} unstable", sum.unstable));
    }
    if sum.not_tried > 0 {
        line.push_str(&format!(", {} not tried", sum.not_tried));
    }
    if totals.retried > 0 {
        line.push_str(&format!("; {} answered after a retry", totals.retried));
    }
    if sum.challenged > 0 {
        line.push_str(&format!("; {} Cloudflare challenge pages (not counted as answers)", thousands(sum.challenged)));
    }
    if sum.hidden_by_filters > 0 {
        line.push_str(&format!("; {} hidden by your filters", sum.hidden_by_filters));
    }
    if scan.plan.targets.len() > 1 {
        line.push_str(&format!("; {} targets", scan.plan.targets.len()));
    }
    if sum.folders > scan.plan.targets.len() {
        line.push_str(&format!("; {} folders", sum.folders));
    }
    if totals.copy_names > 0 {
        line.push_str(&format!("; {} of the words were old-copy names", thousands(totals.copy_names as u64)));
    }
    line.push_str(&format!("  ({} requests, {:.1} s)", thousands(sum.requests), scan.started.elapsed().as_secs_f64()));
    line
}

/// Everything that follows the hits: the totals, what stopped the scan and `--explain`.
pub fn print_summary(scan: &Scan, run: &Run, totals: &Totals) {
    let sum = &totals.summary;
    for note in &run.notes {
        eprintln!("note: {}", plain(note));
    }
    say(scan.out, &summary_line(scan, totals));
    if !sum.causes.is_empty() {
        let n = sum.causes.total();
        say(scan.out, &format!("unfinished: {} ({})", plural(n, "word", "words"), sum.causes.percent_text()));
    }
    if let Some(why) = &sum.stopped {
        eprintln!("stopped: {why}");
    }
    for j in &run.not_scanned {
        let what = match j.kind {
            JobKind::Folder => "folder not scanned",
            JobKind::Copies => "old-copy check not done",
            _ => "named paths not asked for",
        };
        eprintln!("{what} (the scan stopped first): {}", plain(&j.url));
    }
    if scan.args.explain {
        run.folders.iter().for_each(explain);
        if !sum.withdrawn.is_empty() {
            eprintln!("withdrawn hits (a hit that was taken back after a second look):");
            for w in &sum.withdrawn {
                eprintln!("{}", w.line());
            }
        }
        eprintln!("{}", sum.calibration.line());
    }
}
