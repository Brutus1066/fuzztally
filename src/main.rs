use clap::Parser;
use fuzztally::engine::{Options, Outcome};
use fuzztally::output::{self, Format, Record, Summary};
use fuzztally::run::{self, FolderReport, Recursion};
use fuzztally::{cli::Args, prepare::prepare, resume};
use std::process::ExitCode;
use std::time::{Duration, Instant};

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

fn print_folder(f: &FolderReport, url_has_marker: bool, show_header: bool) {
    if show_header {
        let t = f.report.tally();
        println!("{}  ({} words)", f.url, thousands(t.words as u64));
    }
    let hits: Vec<_> = f.shown_hits().collect();
    let width = hits.iter().map(|(r, _)| label(url_has_marker, r).chars().count()).max().unwrap_or(0).min(60);
    for (r, h) in hits {
        let mut line = format!("{:<3}  {:<width$}  {:>8}", h.status, label(url_has_marker, r), size(h.raw_len));
        if let Some(to) = &h.redirect {
            line.push_str(&format!("  -> {to}"));
        }
        if let Some(t) = &h.title {
            line.push_str(&format!("  \"{t}\""));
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

fn main() -> ExitCode {
    // clap exits with 2 on a usage error, which here means "words left unfinished".
    // Usage errors exit with 1 instead; --help and --version still exit with 0.
    let args = match Args::try_parse() {
        Ok(a) => a,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { 1 } else { 0 });
        }
    };
    let plan = match prepare(&args) {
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
        let names: Vec<&str> = plan.specs.iter().map(|s| s.name.as_str()).collect();
        println!("{} requests, markers: {}", thousands(plan.total as u64), names.join(", "));
        for n in 0..plan.total.min(args.show) {
            let r = plan.request(n);
            println!("{} {}", r.method, r.url);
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

    let resume_path = args.resume.clone().unwrap_or_else(|| "fuzztally.resume".into());
    let only = match &args.resume {
        Some(path) => match resume::read(path, &plan) {
            Ok(p) => {
                eprintln!("resuming: {} words left from {path}", p.len());
                Some(p)
            }
            Err(e) => return fail(e),
        },
        None => None,
    };
    let plan_id = resume::plan_id(&plan);
    let total = plan.total;
    let target = plan.template.url.clone();
    let url_has_marker = plan.specs.iter().any(|s| target.contains(&s.name));
    let show_headers = recursion.is_some();

    let started = Instant::now();
    let opts = Options {
        concurrency: args.threads,
        timeout: Duration::from_secs(args.timeout),
        retries: args.retries,
        batch: args.batch,
        ..Options::default()
    };
    let mut on_folder = |f: &FolderReport| {
        for w in &f.report.warnings {
            eprintln!("note: {w}");
        }
        print_folder(f, url_has_marker, show_headers);
    };
    let run = match run::run(plan, &opts, &filter, recursion.as_ref(), only, &mut on_folder) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };

    // Totals over every folder.
    let mut sum = Summary { target: target.clone(), folders: run.folders.len(), ..Summary::default() };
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
        sum.requests += f.report.requests;
        kinds += t.kinds;
        retried += t.retried;
        stopped = stopped.or_else(|| f.report.stopped.clone());
        for (r, h) in f.shown_hits() {
            records.push(Record {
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
            });
        }
    }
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
    if sum.hidden_by_filters > 0 {
        line.push_str(&format!("; {} hidden by your filters", sum.hidden_by_filters));
    }
    if run.folders.len() > 1 {
        line.push_str(&format!("; {} folders", run.folders.len()));
    }
    line.push_str(&format!("  ({} requests, {:.1} s)", thousands(sum.requests), started.elapsed().as_secs_f64()));
    println!("{line}");
    if let Some(why) = &stopped {
        eprintln!("stopped: {why}");
    }
    for url in &run.not_scanned {
        eprintln!("not scanned (the scan stopped first): {url}");
    }
    if args.explain {
        run.folders.iter().for_each(explain);
    }

    let mut code = ExitCode::SUCCESS;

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

    let unfinished = sum.unanswered + sum.unstable + sum.not_tried > 0 || !run.not_scanned.is_empty();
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
    if recursion.is_some() {
        eprintln!("unanswered words are listed above; resume files are not written with --recursion yet");
    } else if let Some(f) = run.folders.first() {
        let pending = f.report.pending();
        match resume::write(&resume_path, &plan_id, total, &pending) {
            Ok(()) => eprintln!(
                "{} words still to do, saved to {resume_path}; run the same command with --resume {resume_path} to finish them",
                pending.len()
            ),
            Err(e) => {
                eprintln!("error: could not write {resume_path}: {e}");
                return ExitCode::from(1);
            }
        }
    }
    if matches!(code, ExitCode::SUCCESS) { ExitCode::from(2) } else { code }
}
