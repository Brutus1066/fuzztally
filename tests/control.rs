//! The 0.4 options, run end to end through the real binary against the test server:
//! cookies and user agent, saved requests, wordlists on standard input, encoders, several
//! targets, following redirects, speed limits, the time limit and resuming after it,
//! output for pipes, and the response-time field. Where an option changes what is sent,
//! the server only answers correctly to the right request, so the hit itself is the proof.
mod support;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;
use support::*;
use tempfile::tempdir;

fn run_with(dir: &Path, args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fuzztally"));
    c.current_dir(dir).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = c.spawn().unwrap();
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    run_with(dir, args, None)
}

fn list(dir: &Path, name: &str, words: &[&str]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, words.join("\n")).unwrap();
    p.to_string_lossy().into_owned()
}

/// The results in a JSON result file.
fn results(dir: &Path, file: &str) -> Vec<serde_json::Value> {
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
    doc["results"].as_array().unwrap().clone()
}

/// Full URLs of the hits in a JSON result file.
fn urls(dir: &Path, file: &str) -> BTreeSet<String> {
    results(dir, file).iter().map(|r| r["url"].as_str().unwrap().to_string()).collect()
}

fn paths(dir: &Path, file: &str) -> BTreeSet<String> {
    urls(dir, file)
        .iter()
        .map(|u| {
            let after = u.split_once("://").unwrap().1;
            after[after.find('/').unwrap()..].to_string()
        })
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|p| p.to_string()).collect()
}

/// The request count and seconds from the summary line.
fn requests_and_seconds(summary: &str) -> (u64, f64) {
    let inside = summary.rsplit_once('(').unwrap().1;
    let (req, secs) = inside.split_once(" requests, ").unwrap();
    (req.replace(',', "").parse().unwrap(), secs.trim_end_matches([')', ' ', 's', '\n', '\r']).parse().unwrap())
}

const WORDS: &[&str] = &["panel", "admin", "login", "backup", "config", "test", "old", "data"];

// ---- -b and -A ----

#[test]
fn cookie_and_user_agent_are_sent() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", WORDS);
    let url = s.url("/auth/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "none.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "none.json"), set(&[]), "without them the panel stays hidden");
    let (code, out, err) =
        run(d.path(), &["-u", &url, "-w", &w, "-b", "theme=dark; session=good", "-A", "scanner-test", "-o", "auth.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "auth.json"), set(&["/auth/panel"]));
    // -b replaces a Cookie header given with -H, it does not send two
    let (code, _, err) = run(
        d.path(),
        &["-u", &url, "-w", &w, "-H", "Cookie: session=bad", "-b", "session=good", "-A", "scanner-test", "-o", "both.json"],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(paths(d.path(), "both.json"), set(&["/auth/panel"]));
}

// ---- --request ----

#[test]
fn a_saved_request_is_sent_as_saved() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "users.txt", &["guest", "admin", "root", "test", "operator"]);
    // as Burp saves it: CRLF, a length that is wrong once a word is put in, compression
    let raw = format!(
        "POST /rq/login HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: 17\r\nAccept-Encoding: gzip, deflate, br\r\nConnection: keep-alive\r\n\r\n{{\"user\":\"TALLY\"}}",
        s.addr
    );
    std::fs::write(d.path().join("req.txt"), raw).unwrap();
    let (code, out, err) = run(d.path(), &["--request", "req.txt", "--scheme", "http", "-w", &w, "-o", "rq.json"]);
    assert_eq!(code, 0, "{out}{err}");
    // the marker is in the body, so the table shows the word
    assert!(out.lines().any(|l| l.starts_with("200") && l.contains("admin")), "{out}");
    assert!(out.contains("5 words: 1 found, 4 not found"), "{out}");
    assert!(err.contains("Content-Length, Accept-Encoding, Connection not sent as written"), "{err}");
    let r = results(d.path(), "rq.json");
    assert_eq!((r.len(), r[0]["method"].as_str()), (1, Some("POST")));
}

#[test]
fn request_file_errors() {
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["a"]);
    std::fs::write(d.path().join("nohost.txt"), "GET /TALLY HTTP/1.1\r\nAccept: */*\r\n\r\n").unwrap();
    let (code, _, err) = run(d.path(), &["--request", "nohost.txt", "-w", &w]);
    assert_eq!(code, 1);
    assert!(err.contains("nohost.txt: the request file has no Host header"), "{err}");
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", &w, "--scheme", "http"]);
    assert_eq!(code, 1);
    assert!(err.contains("--scheme is only for --request"), "{err}");
    let (code, _, err) = run(d.path(), &["--request", "missing.txt", "-w", &w]);
    assert_eq!(code, 1);
    assert!(err.contains("cannot read request file 'missing.txt'"), "{err}");
}

// ---- -w - ----

#[test]
fn wordlist_from_standard_input() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let url = s.url("/plain/TALLY");
    let (code, out, err) =
        run_with(d.path(), &["-u", &url, "-w", "-", "-o", "in.json"], Some("nothing\nknown1\r\nknown2\nknown1\nzzz\n"));
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "in.json"), set(&["/plain/known1", "/plain/known2"]));
    assert!(err.contains("standard input: 1 repeated lines removed, 4 words kept"), "{err}");
    // two lists cannot both come from standard input; an empty one is an error
    let (code, _, err) = run_with(d.path(), &["-u", "http://127.0.0.1:9/A/B", "-w", "-:A", "-w", "-:B"], Some("x\n"));
    assert_eq!(code, 1);
    assert!(err.contains("only one wordlist can be read from standard input"), "{err}");
    let (code, _, err) = run_with(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", "-"], Some("\n\n"));
    assert_eq!(code, 1);
    assert!(err.contains("has no words"), "{err}");
}

// ---- --encode ----

#[test]
fn encoders_change_the_words_on_the_wire() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["admin", "a b/c", "login", "Admin"]);
    let url = s.url("/enc/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "plain.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "plain.json"), set(&[]), "as written, nothing is there");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--encode", "base64", "-o", "b64.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "b64.json"), set(&["/enc/YWRtaW4="]));
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--encode", "urlencode", "-o", "url.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "url.json"), set(&["/enc/a%20b%2Fc"]));
    // in order: lower first makes "Admin" the same as "admin", which is sent once
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--encode", "lower,base64", "-o", "lb.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(paths(d.path(), "lb.json"), set(&["/enc/YWRtaW4="]));
    assert!(err.contains("--encode: 1 words of"), "{err}");
    assert!(out.contains("3 words: 1 found"), "{out}");
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", &w, "--encode", "NOPE:hex"]);
    assert_eq!(code, 1);
    assert!(err.contains("no wordlist uses the marker 'NOPE'"), "{err}");
}

// ---- several targets ----

#[test]
fn several_targets_each_get_their_own_scan() {
    let a = Server::start(Config::default());
    let b = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["known1", "known2", "nothing", "admin"]);
    let (ua, ub) = (a.url("/plain/TALLY"), b.url("/plain/TALLY"));
    let want = set(&[
        &a.url("/plain/known1"),
        &a.url("/plain/known2"),
        &b.url("/plain/known1"),
        &b.url("/plain/known2"),
    ]);
    let (code, out, err) = run(d.path(), &["-u", &ua, "-u", &ub, "-w", &w, "-o", "two.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(urls(d.path(), "two.json"), want);
    assert!(out.contains(&format!("{ua}  (4 words)")) && out.contains(&format!("{ub}  (4 words)")), "{out}");
    assert!(out.contains("8 words: 4 found, 4 not found") && out.contains("; 2 targets"), "{out}");
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("two.json")).unwrap()).unwrap();
    assert_eq!(doc["targets"].as_array().unwrap().len(), 2);

    // the same from a file, with a comment, a blank line and a repeat
    std::fs::write(d.path().join("targets.txt"), format!("# sites\n{ua}\n\n{ub}\n{ua}\n")).unwrap();
    let (code, out, err) = run(d.path(), &["--urls-file", "targets.txt", "-w", &w, "-o", "file.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(urls(d.path(), "file.json"), want);

    // different paths are refused, and so is a marker in the host part
    let (code, _, err) = run(d.path(), &["-u", &ua, "-u", &b.url("/other/TALLY"), "-w", &w]);
    assert_eq!(code, 1);
    assert!(err.contains("each must have the same path after the host"), "{err}");
    let (code, _, err) = run(d.path(), &["-u", "http://TALLY.a.test/x", "-u", "http://TALLY.b.test/x", "-w", &w]);
    assert_eq!(code, 1);
    assert!(err.contains("cannot be in the host part"), "{err}");
}

#[test]
fn several_targets_resume_where_one_failed() {
    // the second target is not there at all: its words stay unanswered and are saved
    let a = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["known1", "nothing"]);
    let dead = "http://127.0.0.1:9/plain/TALLY";
    let (code, out, err) = run(d.path(), &["-u", &a.url("/plain/TALLY"), "-u", dead, "-w", &w, "--retries", "0", "--timeout", "2"]);
    assert_eq!(code, 2, "{out}{err}");
    let saved = std::fs::read_to_string(d.path().join("fuzztally.resume")).unwrap();
    assert!(saved.contains(&format!("job folder 0 done {}", a.url("/plain/TALLY"))), "{saved}");
    assert!(saved.contains(&format!("job folder 0 part {dead}")), "{saved}");
    // resuming with the same command only goes back to the second target
    let (code, out, err) =
        run(d.path(), &["-u", &a.url("/plain/TALLY"), "-u", dead, "-w", &w, "--retries", "0", "--timeout", "2", "--resume", "fuzztally.resume"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("2 words left in 1 job; 1 job finished earlier"), "{err}");
}

// ---- -r ----

#[test]
fn follow_redirects_reports_the_page_reached() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["docs", "nothing", "other"]);
    let url = s.url("/rec/TALLY");
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "no.json"]);
    assert_eq!(code, 0, "{err}");
    let r = results(d.path(), "no.json");
    assert_eq!((r.len(), r[0]["status"].as_u64(), r[0]["redirect"].as_str()), (1, Some(301), Some("/rec/docs/")));
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-r", "-o", "yes.json"]);
    assert_eq!(code, 0, "{err}");
    let r = results(d.path(), "yes.json");
    let reached = s.url("/rec/docs/");
    assert_eq!((r.len(), r[0]["status"].as_u64(), r[0]["redirect"].as_str()), (1, Some(200), Some(reached.as_str())));
    assert_eq!(r[0]["title"].as_str(), Some("Docs"));
    assert!(out.contains(&format!("-> {reached}")), "{out}");
}

// ---- --rate, --delay ----

#[test]
fn rate_caps_every_request() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["known1", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8", "a9", "b1", "b2"]);
    let url = s.url("/plain/TALLY");
    let start = Instant::now();
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--rate", "20"]);
    let wall = start.elapsed().as_secs_f64();
    assert_eq!(code, 0, "{out}{err}");
    let (requests, _) = requests_and_seconds(out.lines().last().unwrap());
    // every request, probes and re-checks included, at most 20 a second
    let floor = (requests - 1) as f64 / 20.0;
    assert!(wall >= floor, "{requests} requests in {wall:.2} s, at 20/s needs {floor:.2} s");
    assert_eq!(s.requests_seen(), requests, "the server saw what was counted");
    assert!(out.contains("12 words: 1 found, 11 not found"), "{out}");
}

#[test]
fn delay_waits_before_each_request() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["known1", "a1", "a2", "a3"]);
    let start = Instant::now();
    let (code, out, err) = run(d.path(), &["-u", &s.url("/plain/TALLY"), "-w", &w, "-t", "1", "--delay", "0.1-0.2"]);
    let wall = start.elapsed().as_secs_f64();
    assert_eq!(code, 0, "{out}{err}");
    let (requests, _) = requests_and_seconds(out.lines().last().unwrap());
    // one at a time, each after at least 0.1 s
    assert!(wall >= requests as f64 * 0.1, "{requests} requests in {wall:.2} s");
    let (code, _, err) = run(d.path(), &["-u", &s.url("/plain/TALLY"), "-w", &w, "--delay", "0.5-0.1"]);
    assert_eq!(code, 1);
    assert!(err.contains("--delay: '0.5-0.1'"), "{err}");
}

// ---- --max-time ----

#[test]
fn max_time_stops_and_the_rest_is_resumed() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let mut words: Vec<String> = (0..240).map(|i| format!("w{i}")).collect();
    words.push("known2".into());
    words.insert(0, "known1".into());
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let w = list(d.path(), "w.txt", &refs);
    let url = s.url("/plain/TALLY");
    // 30 a second for 2 s cannot get through 242 words (all of them take 8 s or more)
    let base = ["-u", url.as_str(), "-w", w.as_str(), "--rate", "30", "-o", "part.json"];
    let start = Instant::now();
    let (code, out, err) = run(d.path(), &[&base[..], &["--max-time", "2"]].concat());
    let wall = start.elapsed().as_secs_f64();
    assert_eq!(code, 2, "{out}{err}");
    assert!(wall < 6.0, "stopped near the limit, not at the end: {wall:.2} s");
    assert!(err.contains("stopped: the time limit (--max-time) was reached"), "{err}");
    assert!(out.contains("not tried"), "{out}");
    assert!(err.contains("saved to fuzztally.resume"), "{err}");
    let first = paths(d.path(), "part.json");
    // the rest, without a limit: together every word has an answer and both pages are found
    let (code, out, err) = run(d.path(), &[&base[..], &["--resume", "fuzztally.resume"]].concat());
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("every word has an answer now"), "{err}");
    let all: BTreeSet<String> = first.union(&paths(d.path(), "part.json")).cloned().collect();
    assert_eq!(all, set(&["/plain/known1", "/plain/known2"]));
    let (code, _, err) = run(d.path(), &[&base[..], &["--max-time", "soon"]].concat());
    assert_eq!(code, 1);
    assert!(err.contains("--max-time: 'soon'"), "{err}");
}

// ---- --jsonl, --silent, status line ----

#[test]
fn jsonl_and_silent_keep_standard_output_for_the_hits() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["known1", "known2", "nothing"]);
    let url = s.url("/plain/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--jsonl"]);
    assert_eq!(code, 0, "{err}");
    let lines: Vec<serde_json::Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let got: BTreeSet<String> = lines.iter().map(|v| v["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(got, set(&[&s.url("/plain/known1"), &s.url("/plain/known2")]));
    assert!(lines.iter().all(|v| v["status"] == 200 && v["time_ms"].is_u64()));
    assert!(err.contains("3 words: 2 found, 1 not found"), "the summary is on standard error: {err}");

    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--silent"]);
    assert_eq!(code, 0, "{err}");
    let got: BTreeSet<String> = out.lines().map(str::to_string).collect();
    assert_eq!(got, set(&[&s.url("/plain/known1"), &s.url("/plain/known2")]));

    // not a terminal: no status line, so no carriage returns anywhere
    let (_, out, err) = run(d.path(), &["-u", &url, "-w", &w]);
    assert!(!out.contains('\r') && !err.contains('\r'), "{err:?}");
    let (code, _, _) = run(d.path(), &["-u", &url, "-w", &w, "-q"]);
    assert_eq!(code, 0);
}

// ---- time ----

#[test]
fn response_time_can_be_matched() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), "w.txt", &["sleepy", "quick", "nothing"]);
    let url = s.url("/slow/TALLY");
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "all.json"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(paths(d.path(), "all.json"), set(&["/slow/sleepy", "/slow/quick"]));
    let slow = results(d.path(), "all.json").into_iter().find(|r| r["url"].as_str().unwrap().ends_with("sleepy")).unwrap();
    assert!(slow["time_ms"].as_u64().unwrap() >= 700, "{slow}");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--match", "time > 500", "-o", "slow.json"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(paths(d.path(), "slow.json"), set(&["/slow/sleepy"]));
    assert!(out.contains("1 hidden by your filters"), "{out}");
}
