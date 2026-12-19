use clap::Parser;
use fuzztally::engine::{self, Options, Outcome, Progress};
use fuzztally::output::{self, Format, Record, Summary};
use fuzztally::resume::{Saved, SavedJob, State};
use fuzztally::run::{self, Crawl, FolderReport, JobKind, Recursion, Start};
use fuzztally::{brief, cli::Args, harvest, insight, mcp, prepare::prepare, resume};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The status line on standard error while a scan runs: words done, speed, hits, errors
/// and time left in the current job. Drawn only on a terminal; every other line printed
/// during the scan clears it first, so it never ends up in the middle of the output.
struct StatusLine {
    progress: Arc<Progress>,
    /// Characters on screen now (0: nothing shown).
    shown: Mutex<usize>,
    done: AtomicBool,
}

impl StatusLine {
    fn clear(&self) {
        let mut shown = self.shown.lock().unwrap();
        if *shown > 0 {
            let mut e = std::io::stderr().lock();
            let _ = write!(e, "\r{}\r", " ".repeat(*shown));
            let _ = e.flush();
            *shown = 0;
        }
    }

    fn draw(&self, text: &str) {
        let mut shown = self.shown.lock().unwrap();
        let mut e = std::io::stderr().lock();
        let pad = shown.saturating_sub(text.chars().count());
        let _ = write!(e, "\r{text}{}", " ".repeat(pad));
        let _ = e.flush();
        *shown = text.chars().count();
    }

    /// Redraws four times a second until the scan is over.
    fn start(self: &Arc<Self>) -> std::thread::JoinHandle<()> {
        let me = self.clone();
        std::thread::spawn(move || {
            let p = &me.progress;
            let mut last = (Instant::now(), 0u64, 0usize);
            let (mut req_rate, mut word_rate) = (0.0f64, 0.0f64);
            while !me.done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                let now = Instant::now();
                let (requests, done) = (p.requests.load(Ordering::Relaxed), p.job_done.load(Ordering::Relaxed));
                let dt = now.duration_since(last.0).as_secs_f64().max(0.001);
                // smoothed over about two seconds; a new job starts its word count again
                let smooth = |old: f64, new: f64| if old == 0.0 { new } else { old * 0.85 + new * 0.15 };
                req_rate = smooth(req_rate, requests.saturating_sub(last.1) as f64 / dt);
                word_rate = smooth(word_rate, done.saturating_sub(last.2.min(done)) as f64 / dt);
                last = (now, requests, done);
                let words = p.job_words.load(Ordering::Relaxed);
                let mut text = format!("{}/{} words", thousands(done as u64), thousands(words as u64));
                let (jobs_done, jobs_known) = (p.jobs_done.load(Ordering::Relaxed), p.jobs_known.load(Ordering::Relaxed));
                if jobs_known > 1 {
                    text.push_str(&format!(" | job {}/{jobs_known}", (jobs_done + 1).min(jobs_known)));
                }
                text.push_str(&format!(" | {req_rate:.0} req/s | {} hits", p.hits.load(Ordering::Relaxed)));
                let errors = p.errors.load(Ordering::Relaxed);
                if errors > 0 {
                    text.push_str(&format!(" | {errors} to retry"));
                }
                if word_rate > 0.5 && done < words {
                    let left = ((words - done) as f64 / word_rate) as u64;
                    text.push_str(&format!(" | {}:{:02} left", left / 60, left % 60));
                }
                if !me.done.load(Ordering::Relaxed) {
                    me.draw(&text);
                }
            }
            me.clear();
        })
    }
}

/// One line for a hit announced during the scan.
fn live_line(url: &str, h: &fuzztally::engine::Hit) -> String {
    let mut line = format!("hit  {:<3}  {}  {}", h.status, url, size(h.raw_len));
    if let Some(to) = &h.redirect {
        line.push_str(&format!("  -> {}", plain(to)));
    }
    if let Some(t) = &h.title {
        line.push_str(&format!("  \"{}\"", plain(t)));
    }
    line
}

/// Hits printed while a folder was still being scanned.
#[derive(Default)]
struct Live {
    /// Told apart by the words, not the URL: with the word in the body or a header every
    /// request has the same URL.
    announced: Mutex<Vec<(Vec<String>, String)>>,
    /// Every marker is in the URL, so the URL says which words it was.
    url_has_marker: bool,
}

/// Where a hit is: its URL, and the words unless the URL itself carries the marker (a word that
/// merely appears inside a URL says nothing about which request it was).
fn where_of(r: &fuzztally::engine::WordResult, url_has_marker: bool) -> String {
    let url = plain(&r.request.url);
    if url_has_marker { url } else { format!("{url}  [{}]", plain(&r.words.join(" "))) }
}

impl Live {
    fn announce(&self, status: &StatusLine, r: &fuzztally::engine::WordResult, h: &fuzztally::engine::Hit) {
        self.announced.lock().unwrap().push((r.words.clone(), where_of(r, self.url_has_marker)));
        status.clear();
        eprintln!("{}", live_line(&where_of(r, self.url_has_marker), h));
    }

    /// The folder is done and its table printed: says so for every announced hit that
    /// is not in it (a page learned later explained it, or it was asked again and differed).
    fn settle(&self, f: &FolderReport) {
        let announced = std::mem::take(&mut *self.announced.lock().unwrap());
        let kept: std::collections::HashSet<&Vec<String>> = f.shown_hits().map(|(r, _)| &r.words).collect();
        for (_, place) in announced.iter().filter(|(words, _)| !kept.contains(words)) {
            eprintln!("withdrawn  {place}  (not a hit after all)");
        }
    }
}

fn size(n: usize) -> String {
    if n < 1024 { format!("{n} B") } else { format!("{:.1} KB", n as f64 / 1024.0) }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {msg}");
    ExitCode::from(1)
}

/// Text from the target, safe to print: no control characters, so a page cannot send
/// escape codes to the terminal.
fn plain(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// What to show for a hit: the path when the marker is in the URL, else the words.
fn label(url_has_marker: bool, r: &fuzztally::engine::WordResult) -> String {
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
enum Out {
    Table,
    Jsonl,
    Silent,
    Brief,
}

fn record(r: &fuzztally::engine::WordResult, h: &fuzztally::engine::Hit, kind: JobKind) -> Record {
    Record {
        priority: insight::priority(h.status, &h.facts),
        tags: h.facts.tags.clone(),
        tech: h.facts.tech.clone(),
        forms: h.facts.forms.clone(),
        params: h.facts.params.clone(),
        allow: h.facts.allow.clone(),
        api: h.facts.api.clone(),
        found_by: match kind {
            JobKind::Folder => "wordlist",
            JobKind::Copies => "old-copy",
            JobKind::Crawl => "crawl",
        },
        method: r.request.method.clone(),
        url: r.request.url.clone(),
        status: h.status,
        size: h.raw_len,
        words: h.words,
        lines: h.lines,
        content_type: h.content_type.clone(),
        title: h.title.clone(),
        redirect: h.redirect.clone(),
        confirmed: h.confirmed,
        time_ms: h.time_ms,
        found_params: Vec::new(),
    }
}

/// One page's discovered parameters, as lines under the hits (standard error when
/// standard output is for machines).
fn print_params(d: &fuzztally::params::Discovery, out: Out) {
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
    if out == Out::Table {
        print!("{text}");
    } else {
        eprint!("{text}");
    }
}

fn print_folder(f: &FolderReport, url_has_marker: bool, show_header: bool, out: Out) {
    let mut stdout = std::io::stdout().lock();
    match out {
        Out::Table => {}
        // printed once, at the end
        Out::Brief => return,
        Out::Jsonl => {
            for (r, h) in f.shown_hits() {
                let _ = writeln!(stdout, "{}", output::json_line(&record(r, h, f.kind)));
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
        match f.kind {
            JobKind::Folder => println!("{}  ({n} words)", f.url),
            JobKind::Copies => println!("{}  (old copies of the files found, {n} names)", f.url),
            JobKind::Crawl => println!("{}  (named by pages found, {n} names)", plain(&f.url)),
        }
    }
    let hits: Vec<_> = f.shown_hits().collect();
    let width = hits.iter().map(|(r, _)| plain(&label(url_has_marker, r)).chars().count()).max().unwrap_or(0).min(60);
    for (r, h) in hits {
        let mut line = format!("{:<3}  {:<width$}  {:>8}", h.status, plain(&label(url_has_marker, r)), size(h.raw_len));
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
            line.push_str("  (not fully confirmed: a confirming request failed)");
        }
        println!("{line}");
    }
}

fn explain(f: &FolderReport) {
    eprintln!("not-found kinds learned in {}:", f.url);
    if f.report.clusters.list.is_empty() {
        eprintln!("  none: the target gave no usable answer to the calibration probes");
    }
    for c in &f.report.clusters.list {
        let mut line = format!(
            "  #{}  HTTP {}  {}  title {}  {}  from {}",
            c.id,
            c.status,
            if c.content_type.is_empty() { "-" } else { &c.content_type },
            c.title.as_ref().map_or("-".to_string(), |t| format!("\"{t}\"")),
            if c.len.0 == c.len.1 { format!("{} B", c.len.0) } else { format!("{}-{} B", c.len.0, c.len.1) },
            c.source,
        );
        if let Some(to) = &c.redirect {
            line.push_str(&format!(", redirect to {to}"));
        }
        line.push_str(if c.trusted { ", trusted" } else { ", not verified" });
        if !c.active {
            line.push_str(", retired: it was a passing page, not a real not-found page");
        }
        eprintln!("{line}");
    }
    eprintln!("  a word is reported when its reply matches none of these, and is the same on a second request");
}

/// The settings that decide which jobs a scan has, for the resume file's plan id. Empty
/// for a plain scan, so 0.1 resume files still match.
fn resume_extra(a: &Args, targets: &[String]) -> String {
    let mut e = String::new();
    if targets.len() > 1 {
        e.push_str(&format!("targets {};", targets.join(" ")));
    }
    if a.recursion {
        e.push_str(&format!("recursion {} {:?};", a.recursion_depth, a.recursion_status));
    }
    if a.backups {
        e.push_str("backups;");
    }
    if a.target_words {
        e.push_str("target-words;");
    }
    if a.crawl {
        e.push_str(&format!("crawl {} {};", a.crawl_depth, a.crawl_max));
    }
    if a.recursion || a.backups || a.crawl {
        // the filters decide which hits are entered as folders or get old-copy checks
        e.push_str(&format!(
            "filters {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?};",
            a.match_expr, a.filter_expr, a.mc, a.fc, a.fs, a.fw, a.fl, a.fr
        ));
    }
    e
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n as u64), if n == 1 { one } else { many })
}

/// Headers for reading the site: those with a marker are part of the scan only.
fn site_headers(plan: &fuzztally::prepare::Plan) -> Vec<(String, String)> {
    plan.template
        .headers
        .iter()
        .filter(|(k, v)| !plan.specs.iter().any(|s| k.contains(&s.name) || v.contains(&s.name)))
        .cloned()
        .collect()
}

fn main() -> ExitCode {
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some("mcp") {
        return mcp::main(raw);
    }
    // clap exits with 2 on a usage error, which here means "words left unfinished".
    // Usage errors exit with 1 instead; --help and --version still exit with 0.
    let args = match Args::try_parse() {
        Ok(a) => a,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { 1 } else { 0 });
        }
    };
    let mut plan = match prepare(&args) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let filter = match args.build_filter() {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    let recursion = if args.recursion {
        match args.recursion_ranges() {
            Ok(status_ranges) => Some(Recursion { max_depth: args.recursion_depth, status_ranges }),
            Err(e) => return fail(e),
        }
    } else {
        None
    };
    for w in &plan.warnings {
        eprintln!("note: {w}");
    }

    if args.dry_run {
        if args.target_words {
            eprintln!("note: --target-words reads nothing with --dry-run, which sends nothing");
        }
        let names: Vec<&str> = plan.specs.iter().map(|s| s.name.as_str()).collect();
        if plan.targets.len() > 1 {
            println!(
                "{} requests for each of {} targets, markers: {}; the first target's:",
                thousands(plan.total as u64),
                plan.targets.len(),
                names.join(", ")
            );
        } else {
            println!("{} requests, markers: {}", thousands(plan.total as u64), names.join(", "));
        }
        for n in 0..plan.total.min(args.show) {
            let r = plan.request(n);
            // as it goes on the wire: percent-encoded, without a fragment
            let url = reqwest::Url::parse(&r.url).map_or(r.url.clone(), |mut u| {
                u.set_fragment(None);
                u.to_string()
            });
            println!("{} {}", r.method, url);
            for (k, v) in &r.headers {
                println!("    {k}: {v}");
            }
            if let Some(b) = &r.body {
                println!("    body: {b}");
            }
        }
        if plan.total > args.show {
            println!("... and {} more", plan.total - args.show);
        }
        return ExitCode::SUCCESS;
    }

    let (rate, delay, max_time) = match (args.rate(), args.delay_range(), args.max_time()) {
        (Ok(r), Ok(d), Ok(m)) => (r, d, m),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return fail(e),
    };
    let started = Instant::now();
    let out = if args.jsonl {
        Out::Jsonl
    } else if args.silent {
        Out::Silent
    } else if args.brief {
        Out::Brief
    } else {
        Out::Table
    };
    let progress = Arc::new(Progress::default());
    let status = (!args.quiet && !args.silent && std::io::stderr().is_terminal()).then(|| {
        Arc::new(StatusLine { progress: progress.clone(), shown: Mutex::new(0), done: AtomicBool::new(false) })
    });
    let opts = Options {
        connect_to: plan.connect.clone(),
        concurrency: args.threads,
        timeout: Duration::from_secs(args.timeout),
        retries: args.retries,
        batch: args.batch,
        proxy: args.proxy.clone(),
        insecure: args.insecure,
        rate,
        delay,
        deadline: max_time.map(|m| started + m),
        follow_redirects: args.follow_redirects,
        jar: args.keep_cookies.then(|| Arc::new(fuzztally::cookies::Jar::new())),
        ask_options: args.options,
        raw_path: args.raw_path,
        progress: Some(progress.clone()),
        ..Options::default()
    };
    // Hits are printed as they are confirmed, on a terminal only: with the output
    // redirected, the table at the end of each folder is all there is.
    let url_has_marker = plan.connect.is_none() && plan.specs.iter().any(|s| plan.template.url.contains(&s.name));
    // a hit's word may be left out of a live line only when every marker is in the URL
    let markers_in_url = plan.connect.is_none() && plan.specs.iter().all(|s| plan.template.url.contains(&s.name));
    let live = (status.is_some() && !args.no_live).then(|| Arc::new(Live { url_has_marker: markers_in_url, ..Live::default() }));
    let opts = match (&live, &status) {
        (Some(live), Some(status)) => {
            let (live, status, filter) = (live.clone(), status.clone(), filter.clone());
            Options {
                on_hit: Some(engine::LiveHit::new(move |r| {
                    let Outcome::Found(h) = &r.outcome else { return };
                    if filter.keep(&run::view_of(r, h)) {
                        live.announce(&status, r, h);
                    }
                })),
                ..opts
            }
        }
        _ => opts,
    };
    // scripts and source maps are large, and --crawl reads them
    let opts = if args.crawl { Options { max_body: 4 << 20, ..opts } } else { opts };
    let params_list: Option<String> = match args.params.as_deref() {
        None => None,
        Some("") => Some(fuzztally::params::BUILT_IN.to_string()),
        Some(path) => match std::fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) => return fail(format!("--params: could not read {path}: {e}")),
        },
    };
    if args.params_chunk == 0 {
        return fail("--params-chunk must be at least 1");
    }
    if args.raw_path && args.proxy.is_some() {
        return fail("--raw-path cannot be used with --proxy: the words it sends as written do not go through a proxy");
    }
    // a bad proxy is an error before anything is sent
    if let Err(e) = engine::build_client(&opts, opts.proxy.as_deref()) {
        return fail(e);
    }
    if let Some(rp) = &args.replay_proxy
        && let Err(e) = engine::build_client(&opts, Some(rp))
    {
        return fail(format!("--replay-proxy: {e}"));
    }

    let extra = resume_extra(&args, &plan.targets);
    let plan_id = resume::plan_id(&plan, &extra);
    let resume_path = args.resume.clone().unwrap_or_else(|| "fuzztally.resume".into());
    let saved: Option<Saved> = match &args.resume {
        Some(path) => match resume::read(path, &plan, &extra) {
            Ok(s) => Some(s),
            Err(e) => return fail(e),
        },
        None => None,
    };

    let mut setup_requests = 0;
    let added: Vec<String> = match &saved {
        Some(s) => s.added.clone(),
        None if args.target_words => {
            let list = plan.path_list().expect("checked by prepare");
            let page = plan.folder_url(list);
            let headers = site_headers(&plan);
            match harvest::collect_blocking(&page, &headers, &opts, &plan.lists[list].words) {
                Ok(h) => {
                    setup_requests = h.requests;
                    let from: Vec<String> = h.sources.iter().map(|(src, n)| format!("{n} from {src}")).collect();
                    eprintln!("note: --target-words added {}: {}", plural(h.words.len(), "word", "words"), from.join(", "));
                    for (src, why) in &h.skipped {
                        eprintln!("note: --target-words could not read {src} ({why})");
                    }
                    h.words
                }
                Err(e) => return fail(format!("--target-words: {e}")),
            }
        }
        None => vec![],
    };
    if !added.is_empty() {
        match plan.add_words(plan.path_list().expect("checked by prepare"), &added) {
            Ok(left_out) if !left_out.is_empty() => eprintln!(
                "note: --target-words: {} not sent, because the URL would change on the way: {}",
                plural(left_out.len(), "word", "words"),
                left_out.join(", ")
            ),
            Ok(_) => {}
            Err(e) => return fail(e),
        }
    }
    let total = plan.total;

    let (start, carried): (Start, Vec<SavedJob>) = match &saved {
        Some(s) => {
            let jobs: Vec<_> = s.jobs.iter().filter_map(SavedJob::to_job).collect();
            let done: Vec<SavedJob> = s.jobs.iter().filter(|j| j.state == State::Done).cloned().collect();
            let left: usize = s.jobs.iter().map(|j| j.left(total)).sum();
            let mut line = format!(
                "resuming from {resume_path}: {} left in {}",
                plural(left, "word", "words"),
                plural(jobs.len(), "job", "jobs")
            );
            if !done.is_empty() {
                line.push_str(&format!(
                    "; {} finished earlier and not repeated (their hits were shown then)",
                    plural(done.len(), "job", "jobs")
                ));
            }
            eprintln!("{line}");
            let marker = &plan.specs[0].name;
            let asked = s
                .jobs
                .iter()
                .filter(|j| j.kind == JobKind::Crawl)
                .flat_map(|j| {
                    let dir = j.url.strip_suffix(marker.as_str()).unwrap_or(&j.url);
                    j.words.iter().flatten().map(move |w| format!("{dir}{w}"))
                })
                .collect();
            (Start { jobs, done: done.iter().map(|j| (j.kind, j.url.clone())).collect(), asked }, done)
        }
        None => (Start::fresh(&plan), vec![]),
    };

    let crawl = args.crawl.then(|| {
        let mut seeds = Vec::new();
        // a resumed scan keeps the jobs it saved and reads nothing again
        if saved.is_none() {
            let headers = site_headers(&plan);
            for t in &plan.targets {
                let page = t.strip_suffix(plan.specs[0].name.as_str()).unwrap_or(t);
                match harvest::seeds_blocking(page, &headers, &opts) {
                    Ok((urls, requests)) => {
                        setup_requests += requests;
                        seeds.extend(urls);
                    }
                    Err(e) => eprintln!("note: --crawl could not read {page} ({e})"),
                }
            }
        }
        Crawl { max_depth: args.crawl_depth, max_paths: args.crawl_max, seeds }
    });

    let target = plan.template.url.clone();
    let show_headers = recursion.is_some() || args.backups || args.crawl || plan.targets.len() > 1;
    let ticker = status.as_ref().map(|s| s.start());
    let mut on_folder = |f: &FolderReport| {
        if let Some(s) = &status {
            s.clear();
        }
        for w in &f.report.warnings {
            eprintln!("note: {w}");
        }
        print_folder(f, url_has_marker, show_headers, out);
        if let Some(live) = &live {
            live.settle(f);
        }
    };
    let result = run::run(&plan, &opts, &filter, recursion.as_ref(), args.backups, crawl.as_ref(), start, &mut on_folder);
    if let (Some(s), Some(t)) = (&status, ticker) {
        s.done.store(true, Ordering::Relaxed);
        let _ = t.join();
    }
    let run = match result {
        Ok(r) => r,
        Err(e) => return fail(e),
    };

    // Totals over every folder.
    let folder_jobs = run.folders.iter().filter(|f| f.kind == JobKind::Folder).count();
    let mut sum = Summary { target: target.clone(), folders: folder_jobs, requests: setup_requests, ..Summary::default() };
    if plan.targets.len() > 1 {
        sum.targets = plan.targets.clone();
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
            records.push(record(r, h, f.kind));
        }
    }
    // --recursion and --crawl can both reach a page; it is listed once
    let mut listed = std::collections::HashSet::new();
    records.retain(|r| listed.insert((r.method.clone(), r.url.clone())));
    for note in &run.notes {
        eprintln!("note: {note}");
    }
    let stopped = stopped.or_else(|| run.stopped.clone());
    sum.stopped = stopped.clone();

    let kinds_text = if kinds == 1 { "1 kind".to_string() } else { format!("{kinds} kinds") };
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
    if retried > 0 {
        line.push_str(&format!("; {retried} answered after a retry"));
    }
    if sum.challenged > 0 {
        line.push_str(&format!("; {} Cloudflare challenge pages (not counted as answers)", thousands(sum.challenged)));
    }
    if sum.hidden_by_filters > 0 {
        line.push_str(&format!("; {} hidden by your filters", sum.hidden_by_filters));
    }
    if plan.targets.len() > 1 {
        line.push_str(&format!("; {} targets", plan.targets.len()));
    }
    if folder_jobs > plan.targets.len() {
        line.push_str(&format!("; {folder_jobs} folders"));
    }
    if copy_names > 0 {
        line.push_str(&format!("; {} of the words were old-copy names", thousands(copy_names as u64)));
    }
    line.push_str(&format!("  ({} requests, {:.1} s)", thousands(sum.requests), started.elapsed().as_secs_f64()));
    // with --jsonl or --silent, standard output holds only the hits
    if out == Out::Table {
        println!("{line}");
    } else {
        eprintln!("{line}");
    }
    if !sum.causes.is_empty() {
        let n = sum.causes.total();
        let line = format!("unfinished: {} ({})", plural(n, "word", "words"), sum.causes.percent_text());
        if out == Out::Table {
            println!("{line}");
        } else {
            eprintln!("{line}");
        }
    }
    if let Some(why) = &stopped {
        eprintln!("stopped: {why}");
    }
    for j in &run.not_scanned {
        let what = if j.kind == JobKind::Copies { "old-copy check not done" } else { "folder not scanned" };
        eprintln!("{what} (the scan stopped first): {}", j.url);
    }
    if args.explain {
        run.folders.iter().for_each(explain);
        if !sum.withdrawn.is_empty() {
            eprintln!("withdrawn hits (a hit that was taken back after a second look):");
            for w in &sum.withdrawn {
                eprintln!("{}", w.line());
            }
        }
        eprintln!("{}", sum.calibration.line());
    }

    let mut code = ExitCode::SUCCESS;

    if let Some(list) = &params_list {
        let (pages, over) = fuzztally::params::endpoints(&records, list, args.params_max);
        if pages.is_empty() {
            eprintln!("params: no page was found that can be asked for parameters (GET, status 200 to 399)");
        } else {
            if over > 0 {
                eprintln!("note: --params looks at {} of the pages; {over} more were left out (--params-max)", pages.len());
            }
            let cfg = fuzztally::params::Config {
                place: args.params_in,
                chunk: args.params_chunk,
                concurrency: args.threads.clamp(1, 16),
                headers: plan.template.headers.clone(),
                thorough: args.params_thorough,
            };
            let mut shown = |d: &fuzztally::params::Discovery| print_params(d, out);
            match fuzztally::params::discover_blocking(opts.clone(), pages, &cfg, &mut shown) {
                Ok(sum) => {
                    let (mut found, mut asked, mut left) = (0, 0, 0);
                    for d in &sum.pages {
                        found += d.found.len();
                        asked += d.tried;
                        left += d.unanswered.len() + d.not_tried;
                        if let Some(rec) = records.iter_mut().find(|r| r.method == "GET" && r.url.split(['?', '#']).next() == Some(d.url.as_str())) {
                            rec.found_params = d.found.iter().map(|f| (f.name.clone(), f.how.clone())).collect();
                        }
                    }
                    let line = format!(
                        "params: {} pages, {} names asked: {} found, {} without an answer  ({} requests)",
                        sum.pages.len(),
                        thousands(asked as u64),
                        found,
                        left,
                        thousands(sum.requests)
                    );
                    if out == Out::Table {
                        println!("{line}");
                    } else {
                        eprintln!("{line}");
                    }
                    for n in &sum.notes {
                        eprintln!("note: {n}");
                    }
                    let empty = sum.pages.iter().filter(|d| d.found.is_empty() && d.not_tried < d.tried).count();
                    if empty > 0 && args.params_chunk > 1 && !args.params_thorough {
                        eprintln!(
                            "note: names were asked {} at a time. A page that reads fewer names per request than that hides the rest, and on the {} page(s) where nothing was found there was no name that reacts to check it with; --params-thorough asks those pages again with fewer names per request",
                            args.params_chunk, empty
                        );
                    }
                    if let Some(why) = &sum.stopped {
                        eprintln!("stopped: {why}");
                    }
                    if left > 0 {
                        code = ExitCode::from(2);
                    }
                }
                Err(e) => eprintln!("params: {e}"),
            }
        }
    }

    if let Some(rp) = &args.replay_proxy {
        let hits: Vec<_> = run.folders.iter().flat_map(|f| f.shown_hits().map(|(r, _)| r.request.clone())).collect();
        if hits.is_empty() {
            eprintln!("replay: no hits to send to {rp}");
        } else {
            match engine::replay_blocking(&hits, &opts, rp) {
                Ok(failed) => {
                    eprintln!("replay: sent {} of {} to {rp}", hits.len() - failed.len(), plural(hits.len(), "hit", "hits"));
                    for (url, why) in &failed {
                        eprintln!("replay failed: {url} ({why})");
                    }
                }
                Err(e) => eprintln!("replay: {e}"),
            }
        }
    }

    if out == Out::Brief {
        let unfinished: Vec<String> = run
            .folders
            .iter()
            .flat_map(|f| &f.report.results)
            .filter(|r| matches!(r.outcome, Outcome::Unanswered(_) | Outcome::Unstable | Outcome::NotTried))
            .map(|r| r.request.url.clone())
            .chain(run.not_scanned.iter().map(|j| j.url.clone()))
            .collect();
        let mut notes = run.notes.clone();
        notes.extend(plan.warnings.iter().cloned());
        notes.extend(run.folders.iter().flat_map(|f| f.report.warnings.iter().cloned()));
        notes.dedup();
        print!("{}", brief::render(&sum, &records, &unfinished, &notes));
        let _ = std::io::stdout().flush();
    }

    if let Some(path) = &args.output {
        let format = args.format.or_else(|| Format::from_path(path)).unwrap_or(Format::Json);
        match std::fs::write(path, output::render(format, &sum, &records)) {
            Ok(()) => eprintln!("wrote {} hits to {path}", records.len()),
            Err(e) => {
                eprintln!("error: could not write {path}: {e}");
                code = ExitCode::from(1);
            }
        }
    }

    // Every job, in the order a resume needs: the URL given first.
    let mut jobs: Vec<SavedJob> = carried;
    for f in &run.folders {
        let pending = f.report.pending();
        let state = if pending.is_empty() { State::Done } else { State::Part(pending) };
        jobs.push(SavedJob { kind: f.kind, depth: f.depth, url: f.url.clone(), state, words: f.words.clone() });
    }
    for j in &run.not_scanned {
        let state = j.only.clone().map_or(State::Todo, State::Part);
        jobs.push(SavedJob { kind: j.kind, depth: j.depth, url: j.url.clone(), state, words: j.words.clone() });
    }
    jobs.sort_by_key(|j| !(j.kind == JobKind::Folder && j.depth == 0 && j.url == target));

    let unfinished = jobs.iter().any(|j| j.state != State::Done);
    if !unfinished {
        if args.resume.is_some() && std::fs::remove_file(&resume_path).is_ok() {
            eprintln!("every word has an answer now; removed {resume_path}");
        }
        return code;
    }
    for f in &run.folders {
        for r in &f.report.results {
            match &r.outcome {
                Outcome::Unanswered(why) => eprintln!("unanswered: {} ({why})", r.request.url),
                Outcome::Unstable => {
                    eprintln!("unstable: {} (answered differently each time it was asked)", r.request.url)
                }
                _ => {}
            }
        }
    }
    let left: usize = jobs.iter().map(|j| j.left(total)).sum();
    let saved = Saved { added, jobs };
    match resume::write(&resume_path, &plan_id, total, &saved) {
        Ok(()) => eprintln!(
            "{} still to do, saved to {resume_path}; run the same command with --resume {resume_path} to finish them",
            plural(left, "word", "words")
        ),
        Err(e) => {
            eprintln!("error: could not write {resume_path}: {e}");
            return ExitCode::from(1);
        }
    }
    if matches!(code, ExitCode::SUCCESS) { ExitCode::from(2) } else { code }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuzztally::engine::test_result;
    use fuzztally::request::Request;

    fn result(url: &str, words: &[&str]) -> fuzztally::engine::WordResult {
        let mut r = test_result(Request { method: "POST".into(), url: url.into(), headers: vec![], body: Some("a=x".into()) });
        r.words = words.iter().map(|w| w.to_string()).collect();
        r
    }

    #[test]
    fn a_hit_is_told_apart_by_its_word_when_the_url_is_the_same() {
        let a = where_of(&result("http://h.test/login", &["admin"]), false);
        let b = where_of(&result("http://h.test/login", &["root"]), false);
        assert_ne!(a, b);
        assert!(a.ends_with("[admin]") && b.ends_with("[root]"), "{a} / {b}");
    }

    #[test]
    fn a_word_that_only_happens_to_be_inside_the_url_is_still_shown() {
        // the word is in the body; "login" and "test" are both parts of the URL
        let a = where_of(&result("http://h.test/login", &["login"]), false);
        let b = where_of(&result("http://h.test/login", &["test"]), false);
        assert_ne!(a, b, "{a}");
    }

    #[test]
    fn a_word_that_is_in_the_url_template_is_not_repeated() {
        assert_eq!(where_of(&result("http://h.test/admin", &["admin"]), true), "http://h.test/admin");
    }
}
