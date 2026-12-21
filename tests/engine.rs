//! Accuracy against the ground-truth server: every real page found, nothing else reported.
mod support;
use clap::Parser;
use fuzztally::cli::Args;
use fuzztally::engine::{Options, Outcome, Report, scan_blocking};
use fuzztally::prepare::prepare;
use support::*;
use tempfile::TempDir;

/// Common words a real wordlist would have, none of which exist on the server.
const DECOYS: &[&str] = &[
    "index",
    "login",
    "backup",
    "config",
    "test",
    "old",
    "images",
    "css",
    "js",
    "static",
    "uploads",
    "private",
    "secret",
    "dev",
    "staging",
    "wp-admin",
    "server-status",
    ".git",
    ".env",
    "robots.txt",
    "api",
    "v1",
    "v2",
    "status",
    "health",
    "metrics",
    "debug",
    "tmp",
    "data",
    "files",
    "docs",
    "readme.txt",
    "panel2",
    "user",
    "account",
    "logout",
];

fn scan_folder(s: &Server, folder: &str, real: &[&str]) -> (Report, TempDir) {
    scan_with(s, folder, DECOYS, real, Options { concurrency: 8, ..Options::default() })
}

fn scan_with(s: &Server, folder: &str, decoys: &[&str], real: &[&str], opts: Options) -> (Report, TempDir) {
    let d = tempfile::tempdir().unwrap();
    let mut words: Vec<&str> = decoys.to_vec();
    words.extend_from_slice(real);
    let p = d.path().join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    let url = s.url(&format!("{folder}TALLY"));
    let args = Args::parse_from(["fuzztally", "-u", &url, "-w", p.to_str().unwrap()]);
    let plan = prepare(&args).unwrap();
    let r = scan_blocking(plan, opts, None).unwrap();
    (r, d)
}

fn found_paths(r: &Report) -> Vec<String> {
    let mut v: Vec<String> = r
        .found()
        .map(|(w, _)| w.request.url.split_once("//").unwrap().1.split_once('/').unwrap().1.to_string())
        .map(|p| format!("/{p}"))
        .collect();
    v.sort();
    v
}

fn assert_exact(folder: &str, real: &[&str]) {
    let s = Server::start(Config::default());
    let (r, _d) = scan_folder(&s, folder, real);
    let expected: Vec<String> = {
        let mut e: Vec<String> = real.iter().map(|w| format!("{folder}{w}")).collect();
        e.sort();
        e
    };
    assert_eq!(found_paths(&r), expected, "folder {folder}");
    let t = r.tally();
    assert_eq!(t.unanswered, 0);
    assert_eq!(t.unstable, 0);
    assert_eq!(t.found + t.not_found, t.words, "every word accounted for");
}

#[test]
fn issue_387_403_everywhere_plus_real_page_with_same_line_count() {
    assert_exact("/a387/", &["panel"]);
}

#[test]
fn soft_404_with_timestamp_and_reflection() {
    assert_exact("/soft/", &["admin"]);
}

#[test]
fn json_api_with_changing_error_bodies() {
    assert_exact("/api/", &["users"]);
}

#[test]
fn case_insensitive_folder() {
    assert_exact("/ci/", &["admin"]);
}

#[test]
fn wildcard_folder_reports_nothing() {
    assert_exact("/wild/", &[]);
}

#[test]
fn plain_404_site() {
    // the root: plain 404 everywhere except the home page and robots.txt, which is one
    // of the decoy words and really exists here
    let s = Server::start(Config::default());
    let (r, _d) = scan_folder(&s, "/", &[]);
    assert_eq!(found_paths(&r), vec!["/robots.txt".to_string()]);
}

#[test]
fn every_hit_is_confirmed_by_a_second_request() {
    let s = Server::start(Config::default());
    let (r, _d) = scan_folder(&s, "/soft/", &["admin"]);
    let hits: Vec<_> = r.found().collect();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.confirmed);
    assert_eq!(hits[0].1.title.as_deref(), Some("Admin login"));
}

#[test]
fn unreachable_target_leaves_every_word_unanswered() {
    // nothing listens on this port after the server is dropped
    let addr = {
        let s = Server::start(Config::default());
        s.addr
    };
    std::thread::sleep(std::time::Duration::from_millis(50));
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.txt");
    std::fs::write(&p, "a1\nb2\nc3\n").unwrap();
    let url = format!("http://{addr}/TALLY");
    let args = Args::parse_from(["fuzztally", "-u", &url, "-w", p.to_str().unwrap(), "--timeout", "2"]);
    let opts = Options { retries: 1, ..Options::default() };
    let r = scan_blocking(prepare(&args).unwrap(), opts, None).unwrap();
    let t = r.tally();
    assert_eq!(t.words, 3);
    assert_eq!(t.found, 0);
    assert_eq!(t.unanswered, 3, "{:?}", r.results.iter().map(|x| &x.outcome).collect::<Vec<_>>());
    assert!(r.results.iter().all(|x| matches!(x.outcome, Outcome::Unanswered(_))));
    assert!(r.stopped.as_deref().unwrap_or("").contains("did not answer"), "{:?}", r.stopped);
    assert_eq!(r.pending(), vec![0, 1, 2]);
}

fn assert_found(r: &Report, expected: &[&str]) {
    let want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    assert_eq!(found_paths(r), want);
}

#[test]
fn dropped_connections_lose_no_words() {
    let s = Server::start(Config::default());
    let (r, _d) = scan_folder(&s, "/flaky/", &["found"]);
    assert_found(&r, &["/flaky/found"]);
    let t = r.tally();
    assert_eq!(t.unanswered, 0, "every word answered in the end");
    assert_eq!(t.found + t.not_found, t.words);
    assert!(t.retried > 0, "some words needed a retry round");
}

#[test]
fn rate_limit_window_is_waited_out() {
    let s = Server::start(Config::default());
    let (r, _d) = scan_folder(&s, "/limit/", &["hit"]);
    assert_found(&r, &["/limit/hit"]);
    let t = r.tally();
    assert_eq!(t.unanswered, 0);
    assert_eq!(t.found + t.not_found, t.words);
    assert!(t.retried > 0, "words refused with 429 were tried again");
}

/// Plain words, so the request count is easy to follow: 3 calibration probes, then one
/// request per decoy. The block page starts on decoy 19 and still covers the real page.
const PLAIN: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo", "lima", "mike", "november",
    "oscar", "papa", "quebec", "romeo", "sierra", "tango",
];

#[test]
fn passing_block_page_does_not_hide_a_real_page() {
    let s = Server::start(Config { block_after: 21, block_for: 6, ..Config::default() });
    let opts = Options { concurrency: 1, ..Options::default() };
    let (r, _d) = scan_with(&s, "/block/", PLAIN, &["hit"], opts);
    assert_found(&r, &["/block/hit"]);
    let t = r.tally();
    assert_eq!((t.unanswered, t.unstable), (0, 0));
    assert!(r.warnings.iter().any(|w| w.contains("changed during the scan")), "{:?}", r.warnings);
    // the block page was learned during the scan, then retired once it went away
    assert!(r.clusters.list.iter().any(|c| c.title.as_deref() == Some("Access denied") && !c.active));
}

#[test]
fn lasting_change_stops_and_leaves_words_to_resume() {
    let s = Server::start(Config { block_after: 21, block_for: 1_000_000, ..Config::default() });
    let opts = Options { concurrency: 1, recovery_wait: std::time::Duration::from_secs(1), ..Options::default() };
    let (r, _d) = scan_with(&s, "/block/", PLAIN, &["hit"], opts);
    assert!(r.stopped.as_deref().unwrap_or("").contains("did not change back"), "{:?}", r.stopped);
    assert_eq!(r.tally().found, 0, "nothing reported from the block page");
    assert_eq!(r.pending().len(), 21, "the whole batch is left to resume");
}

// ---- step 6: recursion, filters, output ----

use fuzztally::filter::{self, Filter};
use fuzztally::run::{self, Recursion};

fn run_rec(s: &Server, words: &[&str], extra: &[&str], depth: usize) -> (run::Run, TempDir) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    let url = s.url("/rec/TALLY");
    let mut argv = vec!["fuzztally", "-u", &url, "-w", p.to_str().unwrap(), "--recursion"];
    argv.extend_from_slice(extra);
    let args = Args::parse_from(argv);
    let plan = prepare(&args).unwrap();
    let rec = Recursion { max_depth: depth, status_ranges: args.recursion_ranges().unwrap() };
    let opts = Options { concurrency: 8, ..Options::default() };
    let filter = args.build_filter().unwrap();
    let start = run::Start::fresh(&plan);
    let r = run::run(&plan, &opts, &filter, Some(&rec), false, None, start, &mut |_| {}).unwrap();
    (r, d)
}

fn shown_urls(r: &run::Run) -> Vec<String> {
    let mut v: Vec<String> = r
        .folders
        .iter()
        .flat_map(|f| f.shown_hits().map(|(w, _)| w.request.url.split_once("//").unwrap().1.split_once('/').unwrap().1.to_string()))
        .map(|p| format!("/{p}"))
        .collect();
    v.sort();
    v
}

const REC_WORDS: &[&str] = &["docs", "deeper", "guide", "secret", "nothing", "alpha", "bravo", "charlie", "delta", "echo"];

#[test]
fn recursion_scans_inside_folders_found() {
    let s = Server::start(Config::default());
    let (r, _d) = run_rec(&s, REC_WORDS, &[], 2);
    assert_eq!(
        shown_urls(&r),
        vec!["/rec/docs", "/rec/docs/deeper", "/rec/docs/guide", "/rec/docs/deeper/secret"]
            .into_iter()
            .map(String::from)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    );
    assert_eq!(r.folders.len(), 3, "root, /rec/docs/ and /rec/docs/deeper/");
    assert_eq!(r.folders.iter().map(|f| f.depth).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert!(r.folders.iter().all(|f| f.report.tally().unanswered == 0));
}

#[test]
fn recursion_depth_is_respected() {
    let s = Server::start(Config::default());
    let (r, _d) = run_rec(&s, REC_WORDS, &[], 1);
    assert_eq!(r.folders.len(), 2);
    assert!(!shown_urls(&r).iter().any(|u| u.ends_with("/secret")));
    let (r0, _d0) = run_rec(&s, REC_WORDS, &[], 0);
    assert_eq!(r0.folders.len(), 1);
}

#[test]
fn recursion_ignores_hits_the_filters_hide() {
    let s = Server::start(Config::default());
    // hiding every 301 means the folders are never shown, so never entered
    let (r, _d) = run_rec(&s, REC_WORDS, &["--fc", "301"], 2);
    assert_eq!(r.folders.len(), 1);
    assert!(shown_urls(&r).is_empty());
    assert_eq!(r.folders[0].hidden, 1);
}

#[test]
fn a_folder_is_scanned_once() {
    let s = Server::start(Config::default());
    // "docs" twice in the list is deduplicated; "docs/" would be the same folder again
    let (r, _d) = run_rec(&s, &["docs", "docs/", "docs", "guide", "alpha", "bravo"], &[], 3);
    let urls: Vec<&str> = r.folders.iter().map(|f| f.url.as_str()).collect();
    let unique: std::collections::HashSet<_> = urls.iter().collect();
    assert_eq!(urls.len(), unique.len(), "{urls:?}");
}

#[test]
fn filter_expressions_hide_but_account_for_hits() {
    let s = Server::start(Config::default());
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.txt");
    std::fs::write(&p, "docs\nalpha\nbravo\ncharlie\n").unwrap();
    let url = s.url("/rec/TALLY");
    let args = Args::parse_from(["fuzztally", "-u", &url, "-w", p.to_str().unwrap(), "--filter", "status = 301"]);
    let f: Filter = args.build_filter().unwrap();
    let plan = prepare(&args).unwrap();
    let start = run::Start::fresh(&plan);
    let r = run::run(&plan, &Options::default(), &f, None, false, None, start, &mut |_| {}).unwrap();
    assert_eq!(r.folders[0].shown.len(), 0);
    assert_eq!(r.folders[0].hidden, 1);
    assert_eq!(r.folders[0].report.tally().found, 1, "still counted as found");
    let _ = filter::parse("status = 1").unwrap();
}

#[test]
fn block_page_over_a_confirmation_never_loses_the_hit() {
    // Regression: with 20 requests in flight, the block window could land on a hit's
    // second request. The word came back "unstable", was never asked again, and the run
    // ended with exit 0 and the page missing. Repeated runs shake out the timing.
    for run in 0..25 {
        let s = Server::start(Config { block_after: 30, block_for: 10, ..Config::default() });
        let (r, _d) = scan_with(&s, "/block/", DECOYS, &["hit"], Options::default());
        let t = r.tally();
        assert_eq!(t.found + t.not_found + t.unstable + t.unanswered + t.not_tried, t.words, "run {run}");
        assert_eq!(found_paths(&r), vec!["/block/hit".to_string()], "run {run}: {:?}", r.pending());
        assert_eq!((t.unstable, t.unanswered), (0, 0), "run {run}");
    }
}

#[test]
fn a_word_that_stays_unsettled_is_never_dropped_silently() {
    // The block page never ends, so no word can be settled after it starts. Whatever the
    // scan could not settle must be in `pending()`, never silently counted as answered.
    let s = Server::start(Config { block_after: 30, block_for: 1_000_000, ..Config::default() });
    let opts = Options { recovery_wait: std::time::Duration::from_secs(1), ..Options::default() };
    let (r, _d) = scan_with(&s, "/block/", DECOYS, &["hit"], opts);
    let t = r.tally();
    assert_eq!(t.found, 0, "nothing reported from the block page");
    assert!(r.stopped.is_some() || !r.pending().is_empty(), "the run must say it did not finish");
    let accounted = t.found + t.not_found + r.pending().len();
    assert_eq!(accounted, t.words, "every word is answered or pending");
}

#[test]
fn block_window_over_a_words_first_and_second_request_is_not_reported_as_found() {
    // Regression for a false positive seen on CI: with one request in flight the order of
    // requests is fixed (3 calibration probes, then one per word). A two-request window
    // starting at request 13 covers a word's first request and its confirmation, but not
    // the random control probe. Both agree on "Access denied", so only a later check can
    // tell it from a real page. Before the fix this reported /block/<word> in roughly one
    // run in fifteen.
    for run in 0..30 {
        let s = Server::start(Config { block_after: 13, block_for: 2, ..Config::default() });
        let opts = Options { concurrency: 1, ..Options::default() };
        let (r, _d) = scan_with(&s, "/block/", DECOYS, &["hit"], opts);
        assert_eq!(found_paths(&r), vec!["/block/hit".to_string()], "run {run}");
        let t = r.tally();
        assert_eq!((t.unstable, t.unanswered), (0, 0), "run {run}");
    }
}
