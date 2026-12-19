//! 0.8.0 "why": the cause of unfinished words, `suggested_next`, evidence for withdrawn
//! hits and the calibration line. Local servers only; none of this changes what is sent.
mod support;
use clap::Parser;
use fuzztally::cause::Cause;
use fuzztally::cli::Args;
use fuzztally::engine::{Options, Outcome, Report, scan_blocking};
use fuzztally::prepare::prepare;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use support::*;
use tempfile::tempdir;

const WORDS: &[&str] = &["panel", "admin", "login", "backup", "config", "test", "old", "data", "hit"];

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn list(dir: &Path, words: &[&str]) -> String {
    let p = dir.join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    p.to_string_lossy().into_owned()
}

fn doc(dir: &Path, file: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap()
}

fn scan(url: &str, words: &[&str], opts: Options) -> Report {
    let d = tempdir().unwrap();
    let w = list(d.path(), words);
    let args = Args::parse_from(["fuzztally", "-u", url, "-w", &w]);
    scan_blocking(prepare(&args).unwrap(), opts, None).unwrap()
}

// ---- 1. cause of unfinished words ----

#[test]
fn a_site_that_refuses_everything_is_rate_limited_not_blocked() {
    let s = Server::start(Config { limit_after: 0, limit_for: 1_000_000, ..Config::default() });
    let r = scan(&s.url("/limit/TALLY"), WORDS, Options { concurrency: 2, retries: 0, ..Options::default() });
    let c = r.causes();
    assert!(r.tally().unanswered > 0);
    assert_eq!(c.get(Cause::RateLimited), r.tally().unanswered, "{:?}", r.results.iter().map(|x| &x.outcome).collect::<Vec<_>>());
    assert_eq!(c.get(Cause::Blocked), 0);
}

#[test]
fn a_lasting_page_change_leaves_words_in_the_changed_cause_and_is_a_drift_event() {
    const PLAIN: &[&str] = &[
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
        "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango", "hit",
    ];
    let s = Server::start(Config { block_after: 21, block_for: 1_000_000, ..Config::default() });
    let opts = Options { concurrency: 1, recovery_wait: std::time::Duration::from_secs(1), ..Options::default() };
    let r = scan(&s.url("/block/TALLY"), PLAIN, opts);
    assert_eq!(r.causes().get(Cause::Changed), 21, "the whole batch is left, and says why");
    assert_eq!(r.drift.total(), 1);
    assert_eq!(r.drift.page_changed, 1, "no challenge and no 429 explain it: {:?}", r.drift);
}

#[test]
fn the_summary_line_and_json_say_why_and_suggest_asking_the_owner() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/cf/TALLY");
    let (_code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--brief", "-o", "r.json"]);
    assert!(out.contains("\"unfinished_causes\""), "{out}");
    let brief: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    assert!(brief["unfinished_causes"]["blocked"].as_u64().unwrap() > 0, "{brief}");
    let next = brief["suggested_next"].as_array().expect("a block page gets advice");
    assert_eq!(next[0]["action"], "ask_owner_to_allow_scan");
    let advice = next.iter().map(|n| n.to_string().to_ascii_lowercase()).collect::<String>();
    for banned in ["different ip", "cookie", "user-agent", "proxy", "bypass", "vpn"] {
        assert!(!advice.contains(banned), "advice must not help get past a block: {advice}");
    }
    assert!(err.contains("unfinished:") && err.contains("blocked"), "the summary says why: {err}");
    let j = doc(d.path(), "r.json");
    assert!(j["summary"]["unfinished_causes"]["blocked"].as_u64().unwrap() > 0);
    assert_eq!(j["summary"]["suggested_next"][0]["action"], "ask_owner_to_allow_scan");
}

#[test]
fn a_clean_scan_has_no_cause_line_and_no_advice() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/rec/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--brief"]);
    assert_eq!(code, 0, "{out}{err}");
    let brief: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    assert_eq!(brief["complete"], true);
    for k in ["unfinished_causes", "suggested_next", "withdrawn"] {
        assert!(brief.get(k).is_none(), "{k} is left out when there is nothing to say: {brief}");
    }
    assert!(!err.contains("unfinished:"), "{err}");
}

// ---- 2. evidence for withdrawn hits ----

/// A server whose `/w/hit` is a real page for its first two requests (the scan's first look
/// and its confirmation) and something else from the third on (the look at the end of the
/// batch). Every other path is a plain 404. `later` is what the third look gets.
fn changing_server(later: &'static str) -> (SocketAddr, Arc<AtomicU64>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicU64::new(0));
    let counter = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let counter = counter.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (status, body) = if path == "/w/hit" {
                    let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    if n <= 2 {
                        (200, "<title>Control panel</title>\nthe real page of this site, with its own words in it\n".repeat(6))
                    } else if later == "notfound" {
                        (404, "no such file\n".to_string())
                    } else {
                        (200, "<title>Maintenance</title>\ncompletely different text, nothing like the first reply at all\n".repeat(9))
                    }
                } else {
                    (404, "no such file\n".to_string())
                };
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let reply = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            });
        }
    });
    (addr, hits)
}

#[test]
fn a_hit_that_is_a_not_found_page_on_the_second_look_is_withdrawn_with_its_evidence() {
    let (addr, _) = changing_server("notfound");
    let opts = Options { concurrency: 1, retries: 0, ..Options::default() };
    let r = scan(&format!("http://{addr}/w/TALLY"), &["alpha", "bravo", "hit"], opts);
    assert_eq!(r.found().count(), 0, "it is not a hit any more");
    let (word, w) = r.withdrawn().next().expect("the hit was taken back, and that is kept");
    assert_eq!(word.words, vec!["hit".to_string()]);
    assert_eq!(w.reason, "recheck_is_not_found");
    assert_eq!(w.first.status, 200);
    let later = w.later.as_ref().unwrap();
    assert_eq!(later.status, 404);
    assert_ne!(w.first.hash, later.hash, "two different pages");
    assert!(matches!(word.outcome, Outcome::NotFound { .. }));
}

#[test]
fn a_hit_whose_second_look_differs_is_withdrawn_and_left_unstable() {
    let (addr, _) = changing_server("different");
    let opts = Options { concurrency: 1, retries: 0, ..Options::default() };
    let r = scan(&format!("http://{addr}/w/TALLY"), &["alpha", "bravo", "hit"], opts);
    let (word, w) = r.withdrawn().next().expect("the hit was taken back");
    assert_eq!(w.reason, "recheck_mismatch");
    assert!(matches!(word.outcome, Outcome::Unstable));
    assert_eq!(r.causes().get(Cause::Unstable), 1);
}

#[test]
fn withdrawn_evidence_is_in_json_brief_and_explain() {
    let (addr, _) = changing_server("notfound");
    let d = tempdir().unwrap();
    let w = list(d.path(), &["alpha", "bravo", "hit"]);
    let url = format!("http://{addr}/w/TALLY");
    let (_code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--retries", "0", "-t", "1", "--brief", "--explain", "-o", "r.json"]);
    let brief: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    let wd = &brief["withdrawn"][0];
    assert_eq!(wd["reason"], "recheck_is_not_found", "{brief}");
    assert_eq!(wd["first"]["status"], 200);
    assert_eq!(wd["later"]["status"], 404);
    assert!(wd["first"]["hash"].as_str().unwrap().len() == 16);
    assert!(brief.get("suggested_next").is_none(), "one withdrawn hit is normal, not advice: {brief}");
    let j = doc(d.path(), "r.json");
    assert_eq!(j["summary"]["withdrawn"][0]["reason"], "recheck_is_not_found");
    assert!(err.contains("withdrawn hits") && err.contains("recheck_is_not_found"), "{err}");
}

// ---- 3. calibration summary ----

#[test]
fn explain_ends_with_the_calibration_line_and_it_is_in_json() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/rec/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--explain", "-o", "r.json"]);
    assert_eq!(code, 0, "{out}{err}");
    let line = err.lines().find(|l| l.starts_with("calibration:")).unwrap_or_else(|| panic!("{err}"));
    assert!(line.contains("not-found kind") && line.contains("learned") && line.ends_with("drift events: none"), "{line}");
    let j = doc(d.path(), "r.json");
    assert!(j["summary"]["calibration"]["not_found_kinds"].as_u64().unwrap() >= 1);
    assert_eq!(j["summary"]["calibration"]["drift_events"]["total"], 0);
}

#[test]
fn the_calibration_line_names_each_kind_of_drift() {
    let s = Server::start(Config { block_after: 21, block_for: 6, ..Config::default() });
    let d = tempdir().unwrap();
    let words: Vec<&str> = vec![
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo", "lima", "mike",
        "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango", "hit",
    ];
    let w = list(d.path(), &words);
    let url = s.url("/block/TALLY");
    let (_code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-t", "1", "--explain"]);
    let line = err.lines().find(|l| l.starts_with("calibration:")).unwrap_or_else(|| panic!("{out}{err}"));
    assert!(line.contains("drift events: 1 (1 page changed)"), "{line}");
    assert!(line.contains("retired as passing pages"), "the block page was learned, then dropped: {line}");
}
