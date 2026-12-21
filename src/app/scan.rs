//! From parsed arguments to a finished scan: the settings, the words the target names,
//! what an earlier run left over, and the run itself.

use super::live::{Live, StatusLine};
use super::report::{Out, print_folder};
use super::text::{plural, thousands};
use fuzztally::cli::Args;
use fuzztally::compare::{self, Baseline};
use fuzztally::engine::{self, Options, Outcome, Progress};
use fuzztally::filter::Filter;
use fuzztally::harvest;
use fuzztally::prepare::Plan;
use fuzztally::resume::{self, Saved, SavedJob, State};
use fuzztally::run::{self, Crawl, FolderReport, JobKind, Recursion, Run, Start};
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the steps after the scan need to know about it.
pub struct Scan<'a> {
    pub args: &'a Args,
    pub plan: Plan,
    pub opts: Options,
    pub out: Out,
    /// Every marker is in the URL, so a hit's URL says which words it was.
    pub url_shows_words: bool,
    /// The earlier report given with --compare.
    pub baseline: Option<Baseline>,
    pub started: Instant,
    /// Requests spent reading the site before the scan (`--target-words`, `--crawl`).
    pub setup_requests: u64,
    /// The words `--target-words` added.
    pub added: Vec<String>,
    /// Jobs an earlier run finished, carried into the next resume file.
    pub carried: Vec<SavedJob>,
    pub resume_path: String,
    pub plan_id: String,
}

/// `--dry-run`: the requests as they would be sent.
pub fn dry_run(args: &Args, plan: &Plan) {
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
}

fn output_mode(args: &Args) -> Out {
    if args.jsonl {
        Out::Jsonl
    } else if args.silent {
        Out::Silent
    } else if args.brief {
        Out::Brief
    } else {
        Out::Table
    }
}

/// The engine's settings, from the arguments.
fn options(args: &Args, plan: &Plan, progress: Arc<Progress>, started: Instant) -> Result<Options, String> {
    let (rate, delay, max_time) = (args.rate()?, args.delay_range()?, args.max_time()?);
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
        progress: Some(progress),
        ..Options::default()
    };
    // scripts and source maps are large, and --crawl reads them
    Ok(if args.crawl { Options { max_body: 4 << 20, ..opts } } else { opts })
}

/// Announces hits as they are confirmed. Only on a terminal: with the output redirected,
/// the table at the end of each folder is all there is.
fn with_live_hits(
    opts: Options,
    args: &Args,
    url_shows_words: bool,
    filter: &Filter,
    status: Option<&Arc<StatusLine>>,
) -> (Options, Option<Arc<Live>>) {
    let Some(status) = status.filter(|_| !args.no_live) else { return (opts, None) };
    let live = Arc::new(Live { url_has_marker: url_shows_words, ..Live::default() });
    let (announcer, status, filter) = (live.clone(), status.clone(), filter.clone());
    let on_hit = engine::LiveHit::new(move |r| {
        let Outcome::Found(h) = &r.outcome else { return };
        if filter.keep(&run::view_of(r, h)) {
            announcer.announce(&status, r, h);
        }
    });
    (Options { on_hit: Some(on_hit), ..opts }, Some(live))
}

fn params_list(args: &Args) -> Result<Option<String>, String> {
    match args.params.as_deref() {
        None => Ok(None),
        Some("") => Ok(Some(fuzztally::params::BUILT_IN.to_string())),
        Some(path) => std::fs::read_to_string(path).map(Some).map_err(|e| format!("--params: could not read {path}: {e}")),
    }
}

/// The `--compare` report, read before anything is sent.
fn read_baseline(args: &Args, needs_input: bool) -> Result<Option<Baseline>, String> {
    let Some(path) = &args.compare else { return Ok(None) };
    let text = std::fs::read_to_string(path).map_err(|e| format!("--compare: could not read {path}: {e}"))?;
    compare::parse(&text, needs_input).map(Some).map_err(|e| format!("--compare: {path}: {e}"))
}

/// Mistakes that are reported before anything is sent.
fn check(args: &Args, opts: &Options) -> Result<(), String> {
    if args.params_chunk == 0 {
        return Err("--params-chunk must be at least 1".into());
    }
    if args.raw_path && args.proxy.is_some() {
        return Err("--raw-path cannot be used with --proxy: the words it sends as written do not go through a proxy".into());
    }
    engine::build_client(opts, opts.proxy.as_deref())?;
    if let Some(rp) = &args.replay_proxy {
        engine::build_client(opts, Some(rp)).map_err(|e| format!("--replay-proxy: {e}"))?;
    }
    Ok(())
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

/// Headers for reading the site: those with a marker are part of the scan only.
fn site_headers(plan: &Plan) -> Vec<(String, String)> {
    plan.template.headers.iter().filter(|(k, v)| !plan.specs.iter().any(|s| k.contains(&s.name) || v.contains(&s.name))).cloned().collect()
}

/// The words to add to the wordlist: saved by an earlier run, or read from the target for
/// `--target-words`. Also returns how many requests that cost.
fn target_words(args: &Args, plan: &Plan, opts: &Options, saved: Option<&Saved>) -> Result<(Vec<String>, u64), String> {
    if let Some(s) = saved {
        return Ok((s.added.clone(), 0));
    }
    if !args.target_words {
        return Ok((vec![], 0));
    }
    let list = plan.path_list().expect("checked by prepare");
    let page = plan.folder_url(list);
    let found =
        harvest::collect_blocking(&page, &site_headers(plan), opts, &plan.lists[list].words).map_err(|e| format!("--target-words: {e}"))?;
    let from: Vec<String> = found.sources.iter().map(|(src, n)| format!("{n} from {src}")).collect();
    eprintln!("note: --target-words added {}: {}", plural(found.words.len(), "word", "words"), from.join(", "));
    for (src, why) in &found.skipped {
        eprintln!("note: --target-words could not read {src} ({why})");
    }
    Ok((found.words, found.requests))
}

fn add_words(plan: &mut Plan, added: &[String]) -> Result<(), String> {
    if added.is_empty() {
        return Ok(());
    }
    let left_out = plan.add_words(plan.path_list().expect("checked by prepare"), added)?;
    if !left_out.is_empty() {
        eprintln!(
            "note: --target-words: {} not sent, because the URL would change on the way: {}",
            plural(left_out.len(), "word", "words"),
            left_out.join(", ")
        );
    }
    Ok(())
}

/// The jobs to run: all of them for a new scan, what is left for a resumed one (with the
/// jobs already finished).
fn starting_jobs(plan: &Plan, saved: Option<&Saved>, resume_path: &str) -> (Start, Vec<SavedJob>) {
    let Some(s) = saved else { return (Start::fresh(plan), vec![]) };
    let jobs: Vec<_> = s.jobs.iter().filter_map(SavedJob::to_job).collect();
    let done: Vec<SavedJob> = s.jobs.iter().filter(|j| j.state == State::Done).cloned().collect();
    let left: usize = s.jobs.iter().map(|j| j.left(plan.total)).sum();
    let mut line = format!("resuming from {resume_path}: {} left in {}", plural(left, "word", "words"), plural(jobs.len(), "job", "jobs"));
    if !done.is_empty() {
        line.push_str(&format!("; {} finished earlier and not repeated (their hits were shown then)", plural(done.len(), "job", "jobs")));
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

/// What `--crawl` starts from. A resumed scan keeps the jobs it saved and reads nothing again.
fn crawl_settings(args: &Args, plan: &Plan, opts: &Options, resumed: bool) -> (Option<Crawl>, u64) {
    if !args.crawl {
        return (None, 0);
    }
    let (mut seeds, mut spent) = (Vec::new(), 0);
    if !resumed {
        let headers = site_headers(plan);
        for t in &plan.targets {
            let page = t.strip_suffix(plan.specs[0].name.as_str()).unwrap_or(t);
            match harvest::seeds_blocking(page, &headers, opts) {
                Ok((urls, requests)) => {
                    spent += requests;
                    seeds.extend(urls);
                }
                Err(e) => eprintln!("note: --crawl could not read {page} ({e})"),
            }
        }
    }
    (Some(Crawl { max_depth: args.crawl_depth, max_paths: args.crawl_max, seeds }), spent)
}

/// Scans, printing each folder as it is finished. Also returns the `--params` names,
/// read before anything is sent so that a bad file is reported at once.
pub fn run<'a>(args: &'a Args, mut plan: Plan) -> Result<(Scan<'a>, Run, Option<String>), String> {
    let filter = args.build_filter()?;
    let recursion = match args.recursion {
        true => Some(Recursion { max_depth: args.recursion_depth, status_ranges: args.recursion_ranges()? }),
        false => None,
    };
    let started = Instant::now();
    let out = output_mode(args);
    let progress = Arc::new(Progress::default());
    let status = (!args.quiet && !args.silent && std::io::stderr().is_terminal()).then(|| StatusLine::new(progress.clone()));
    let opts = options(args, &plan, progress, started)?;
    let url_has_marker = plan.connect.is_none() && plan.specs.iter().any(|s| plan.template.url.contains(&s.name));
    let url_shows_words = plan.specs.iter().all(|s| plan.template.url.contains(&s.name));
    // with --vhost the live line has to name the word: its URL is the server's
    let (opts, live) = with_live_hits(opts, args, url_shows_words && plan.connect.is_none(), &filter, status.as_ref());
    let params = params_list(args)?;
    let baseline = read_baseline(args, !url_shows_words)?;
    check(args, &opts)?;

    let extra = resume_extra(args, &plan.targets);
    let plan_id = resume::plan_id(&plan, &extra);
    let resume_path = args.resume.clone().unwrap_or_else(|| "fuzztally.resume".into());
    let saved: Option<Saved> = args.resume.as_ref().map(|path| resume::read(path, &plan, &extra)).transpose()?;

    let (added, mut setup_requests) = target_words(args, &plan, &opts, saved.as_ref())?;
    add_words(&mut plan, &added)?;
    let (start, carried) = starting_jobs(&plan, saved.as_ref(), &resume_path);
    let (crawl, spent) = crawl_settings(args, &plan, &opts, saved.is_some());
    setup_requests += spent;

    let show_headers = recursion.is_some() || args.backups || args.crawl || plan.targets.len() > 1;
    let ticker = status.as_ref().map(|s| s.start());
    let mut on_folder = |f: &FolderReport| {
        if let Some(s) = &status {
            s.clear();
        }
        for w in &f.report.warnings {
            eprintln!("note: {w}");
        }
        print_folder(f, url_has_marker, url_shows_words, show_headers, out);
        if let Some(live) = &live {
            live.settle(f);
        }
    };
    let result = run::run(&plan, &opts, &filter, recursion.as_ref(), args.backups, crawl.as_ref(), start, &mut on_folder);
    if let (Some(s), Some(t)) = (&status, ticker) {
        s.finish(t);
    }
    let run = result?;
    let scan = Scan { args, plan, opts, out, url_shows_words, baseline, started, setup_requests, added, carried, resume_path, plan_id };
    Ok((scan, run, params))
}
