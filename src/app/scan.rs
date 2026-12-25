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
use fuzztally::run::{self, FolderReport, Follow, JobKind, Recursion, Run, Start};
use fuzztally::{leftover, sources};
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
    /// Requests spent reading the site before the scan (`--target-words`, `--crawl`, `-e auto`).
    pub setup_requests: u64,
    /// The words `--target-words` and `-e auto` added.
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
    if args.extension_words().1 {
        eprintln!("note: -e auto adds nothing with --dry-run, which sends nothing");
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
        let raw = args.raw_path && fuzztally::rawsend::needs_raw(&r.url);
        let url = reqwest::Url::parse(&r.url).map_or(r.url.clone(), |mut u| {
            u.set_fragment(None);
            u.to_string()
        });
        println!("{} {}", r.method, if raw { &r.url } else { &url });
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
        // a time too far away to count to is no limit
        deadline: max_time.and_then(|m| started.checked_add(m)),
        follow_redirects: args.follow_redirects,
        jar: args.keep_cookies.then(|| Arc::new(fuzztally::cookies::Jar::new())),
        ask_options: args.options,
        raw_path: args.raw_path,
        progress: Some(progress),
        ..Options::default()
    };
    // scripts, source maps and Git indexes are large, and are read for names
    Ok(if args.crawl || args.leftovers { Options { max_body: 4 << 20, ..opts } } else { opts })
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

/// The entries of `--url-list`, read before anything is sent.
fn url_list(args: &Args) -> Result<Vec<String>, String> {
    let Some(path) = &args.url_list else { return Ok(vec![]) };
    let bytes = std::fs::read(path).map_err(|e| format!("--url-list: could not read {path}: {e}"))?;
    let list = sources::read_list(&fuzztally::wordlist::decode(&bytes));
    if list.is_empty() { Err(format!("--url-list: {path} has no URLs")) } else { Ok(list) }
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
    if let Some(out) = &args.output {
        let inputs = args.wordlists.iter().map(|w| fuzztally::marker::WordlistSpec::parse(w, &args.marker).path);
        let files = [&args.urls_file, &args.request, &args.url_list, &args.params, &args.resume];
        if let Some(f) = inputs.chain(files.into_iter().flatten().cloned()).find(|f| super::finish::same_file(f, out)) {
            return Err(format!("-o {out} would write over {f}, which this scan reads"));
        }
        let dir = std::path::Path::new(out).parent().filter(|d| !d.as_os_str().is_empty());
        if dir.is_some_and(|d| !d.is_dir()) {
            return Err(format!("-o {out}: that folder does not exist"));
        }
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
    if a.leftovers {
        e.push_str(&format!("leftovers {};", a.crawl_max));
    }
    if a.archive {
        e.push_str("archive;");
    }
    if let Some(f) = &a.url_list {
        e.push_str(&format!("url-list {f};"));
    }
    if a.extension_words().1 {
        e.push_str("ext-auto;");
    }
    if a.recursion || a.backups || a.follows().is_some() {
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

/// The words read from the target for `--target-words`, and how many requests that cost.
fn target_words(plan: &Plan, opts: &Options) -> Result<(Vec<String>, u64), String> {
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

/// The words `-e auto` adds: those of the list with the extensions the targets give away.
/// Also returns how many requests that cost.
fn auto_extensions(plan: &Plan, opts: &Options) -> (Vec<String>, u64) {
    let headers = site_headers(plan);
    let (mut exts, mut spent) = (Vec::new(), 0);
    for t in &plan.targets {
        let mut one = plan.clone();
        one.template.url = t.clone();
        let page = one.folder_url(0);
        match harvest::extensions_blocking(&page, &headers, opts) {
            Ok((found, requests)) => {
                spent += requests;
                exts.extend(found.into_iter().map(str::to_string));
            }
            Err(e) => eprintln!("note: -e auto could not read {page} ({e})"),
        }
    }
    let mut seen = std::collections::HashSet::new();
    exts.retain(|e| seen.insert(e.clone()));
    if exts.is_empty() {
        eprintln!("note: -e auto: the site gives no extension away, so none was added");
        return (vec![], spent);
    }
    let words = &plan.lists[0].words;
    let have: std::collections::HashSet<&String> = words.iter().collect();
    // a word that has an extension already is a file name
    let plain: Vec<String> = words.iter().filter(|w| !w.trim_start_matches('.').contains('.')).cloned().collect();
    let added: Vec<String> = fuzztally::prepare::with_extensions(&plain, &exts).into_iter().filter(|w| !have.contains(w)).collect();
    eprintln!("note: -e auto: the site uses {}; {} added", exts.join(", "), plural(added.len(), "word", "words"));
    (added, spent)
}

fn add_words(plan: &mut Plan, added: &[String]) -> Result<(), String> {
    if added.is_empty() {
        return Ok(());
    }
    let left_out = plan.add_words(plan.path_list().expect("checked by prepare"), added)?;
    if !left_out.is_empty() {
        eprintln!(
            "note: words of the site: {} not sent, because the URL would change on the way: {}",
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
    // what every saved job covers, so that nothing found again is asked for again
    let asked = s
        .jobs
        .iter()
        .flat_map(|j| {
            let dir = j.url.strip_suffix(marker.as_str()).unwrap_or(&j.url);
            j.words.as_ref().unwrap_or(&plan.lists[0].words).iter().map(move |w| format!("{dir}{w}"))
        })
        .collect();
    (Start { jobs, done: done.iter().map(|j| (j.kind, j.url.clone())).collect(), asked }, done)
}

/// The names from outside the wordlist: the settings, and what is known before the scan. A
/// resumed scan keeps the jobs it saved and reads nothing again. Also returns how many
/// requests that cost the site.
fn names_to_follow(args: &Args, plan: &Plan, opts: &Options, listed: &[String], resumed: bool) -> (Follow, u64) {
    let mut follow = Follow {
        max_depth: if args.crawl { args.crawl_depth } else { 0 },
        leftovers: args.leftovers,
        max_paths: args.crawl_max,
        seeds: vec![],
    };
    let mut spent = 0;
    if resumed || args.follows().is_none() {
        return (follow, 0);
    }
    let headers = site_headers(plan);
    let count = |n: usize| plural(n, "path", "paths");
    let (mut elsewhere, mut unreadable) = (0, 0);
    for t in &plan.targets {
        let page = t.strip_suffix(plan.specs[0].name.as_str()).unwrap_or(t);
        if args.crawl {
            match harvest::seeds_blocking(page, &headers, opts) {
                Ok((urls, requests)) => {
                    spent += requests;
                    follow.seeds.push((JobKind::Crawl, urls));
                }
                Err(e) => eprintln!("note: --crawl could not read {page} ({e})"),
            }
        }
        if args.leftovers {
            follow.seeds.push((JobKind::Leftover, leftover::FILES.iter().map(|f| format!("{page}{f}")).collect()));
        }
        if !listed.is_empty() {
            let paths = sources::onto(t, listed.iter().cloned());
            elsewhere += paths.elsewhere;
            unreadable += paths.unreadable;
            follow.seeds.push((JobKind::Listed, paths.urls));
        }
        if args.archive {
            eprintln!("note: --archive: asking {}, which can take a minute", args.archive_server);
            match sources::archive(t, &args.archive_server, opts) {
                Ok(paths) => {
                    eprintln!("note: --archive: the archive has seen {} on this host", count(paths.urls.len()));
                    follow.seeds.push((JobKind::Archive, paths.urls));
                }
                Err(e) => eprintln!("note: --archive gave nothing for {page} ({e})"),
            }
        }
    }
    if elsewhere > 0 {
        eprintln!("note: --url-list: {} on other hosts left out", plural(elsewhere, "URL", "URLs"));
    }
    if unreadable > 0 {
        eprintln!(
            "note: --url-list: {} no web address and left out",
            if unreadable == 1 { "1 line is".into() } else { format!("{unreadable} lines are") }
        );
    }
    (follow, spent)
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
    let listed = url_list(args)?;
    check(args, &opts)?;

    let extra = resume_extra(args, &plan.targets);
    let plan_id = resume::plan_id(&plan, &extra);
    let resume_path = args.resume.clone().unwrap_or_else(|| "fuzztally.resume".into());
    let saved: Option<Saved> = args.resume.as_ref().map(|path| resume::read(path, &plan, &extra)).transpose()?;

    // words the site adds to the list: as saved by an earlier run, or read from it now
    let mut added = saved.as_ref().map(|s| s.added.clone()).unwrap_or_default();
    let mut setup_requests = 0;
    add_words(&mut plan, &added)?;
    if saved.is_none() && args.target_words {
        let (words, spent) = target_words(&plan, &opts)?;
        add_words(&mut plan, &words)?;
        added.extend(words);
        setup_requests += spent;
    }
    if saved.is_none() && args.extension_words().1 {
        let (words, spent) = auto_extensions(&plan, &opts);
        add_words(&mut plan, &words)?;
        added.extend(words);
        setup_requests += spent;
    }
    let (start, carried) = starting_jobs(&plan, saved.as_ref(), &resume_path);
    let (follow, spent) = names_to_follow(args, &plan, &opts, &listed, saved.is_some());
    setup_requests += spent;

    let show_headers = recursion.is_some() || args.backups || args.follows().is_some() || plan.targets.len() > 1;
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
    let result = run::run(&plan, &opts, &filter, recursion.as_ref(), args.backups, &follow, start, &mut on_folder);
    if let (Some(s), Some(t)) = (&status, ticker) {
        s.finish(t);
    }
    let run = result?;
    let scan = Scan { args, plan, opts, out, url_shows_words, baseline, started, setup_requests, added, carried, resume_path, plan_id };
    Ok((scan, run, params))
}
