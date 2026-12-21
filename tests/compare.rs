//! `--compare`, hits that share a URL, and resume files that must not be overwritten, all
//! run through the real binary against the test server.
mod support;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use support::*;
use tempfile::tempdir;

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn words(dir: &Path, list: &[&str]) {
    std::fs::write(dir.join("w.txt"), list.join("\n")).unwrap();
}

fn report(dir: &Path, file: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap()
}

/// The last part of each URL in a list of the compare section.
fn ends(doc: &Value, list: &str) -> Vec<String> {
    let mut all: Vec<String> = doc["compare"][list]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string())
        .collect();
    all.sort();
    all
}

/// An earlier report, made from a real one and then altered: `page` dropped (so it is new
/// now), one status changed, and hits added that this site does not have.
fn doctored(dir: &Path, base: &str) -> Value {
    let mut doc = report(dir, "first.json");
    let hits = doc["results"].as_array_mut().unwrap();
    hits.retain(|h| !h["url"].as_str().unwrap().ends_with("/known1"));
    hits[0]["status"] = json!(403);
    for gone in ["removed", "never-listed"] {
        hits.push(json!({ "method": "GET", "url": format!("{base}/plain/{gone}"), "status": 200, "size": 10, "tags": [] }));
    }
    std::fs::write(dir.join("old.json"), doc.to_string()).unwrap();
    doc
}

#[test]
fn what_is_new_changed_and_gone_since_an_earlier_scan() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    words(d, &["known1", "known2", "removed", "nothing"]);
    let url = format!("{}/plain/TALLY", s.url(""));
    let (code, _, err) = run(d, &["-u", &url, "-w", "w.txt", "-o", "first.json"]);
    assert_eq!(code, 0, "{err}");

    // nothing differs from the scan just made
    let (code, out, err) = run(d, &["-u", &url, "-w", "w.txt", "--compare", "first.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("compared with first.json: 0 new, 0 changed, 0 gone, 0 unknown"), "{out}");

    doctored(d, &s.url(""));
    let (code, out, err) = run(d, &["-u", &url, "-w", "w.txt", "--compare", "old.json", "-o", "new.json"]);
    assert_eq!(code, 3, "{out}{err}");
    assert!(out.contains("1 new, 1 changed, 1 gone, 1 unknown"), "{out}");
    assert!(out.contains("status 403 -> 200"), "{out}");
    let doc = report(d, "new.json");
    assert_eq!(ends(&doc, "new"), ["known1"]);
    assert_eq!(ends(&doc, "changed"), ["known2"]);
    assert_eq!(ends(&doc, "gone"), ["removed"]);
    assert_eq!(ends(&doc, "unknown"), ["never-listed"]);
    assert_eq!(doc["compare"]["unknown"][0]["why"], "not asked in this scan");

    // with output for programs, standard output still holds only the hits
    let (code, out, err) = run(d, &["-u", &url, "-w", "w.txt", "--compare", "old.json", "--silent"]);
    assert_eq!(code, 3);
    assert!(out.lines().all(|l| l.starts_with("http://")), "{out}");
    assert!(err.contains("compared with old.json"), "{err}");
}

#[test]
fn a_page_that_was_not_reached_is_not_gone() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    let mut list: Vec<String> = (0..60).map(|i| format!("w{i}")).collect();
    list.push("known1".into());
    words(d, &list.iter().map(String::as_str).collect::<Vec<_>>());
    let url = format!("{}/plain/TALLY", s.url(""));
    assert_eq!(run(d, &["-u", &url, "-w", "w.txt", "-o", "base.json"]).0, 0);
    let before = std::fs::read_to_string(d.join("base.json")).unwrap();

    // stopped by the time limit before the known page is asked for
    let args = ["-u", &url, "-w", "w.txt", "--rate", "10", "-t", "1", "--max-time", "1s", "--compare", "base.json", "-o", "./base.json"];
    let (code, out, err) = run(d, &args);
    assert_eq!(code, 2, "{out}{err}");
    assert!(out.contains("0 gone, 1 unknown") && out.contains("not tried"), "{out}");
    assert!(err.contains("was left as it is"), "{err}");
    assert_eq!(std::fs::read_to_string(d.join("base.json")).unwrap(), before, "the earlier report is kept");
}

#[test]
fn a_report_that_cannot_be_used_stops_before_anything_is_sent() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    words(d, &["admin"]);
    let url = format!("{}/plain/TALLY", s.url(""));
    std::fs::write(d.join("bad.json"), "{\"results\": []}").unwrap();
    // a report from before 0.9.0 has no words, which a marker in the body needs
    std::fs::write(d.join("old.json"), r#"{"tool":"fuzztally 0.8.0","results":[{"method":"POST","url":"http://x/form","status":200}]}"#)
        .unwrap();
    for (args, why) in [
        (vec!["-u", &url, "--compare", "missing.json"], "could not read"),
        (vec!["-u", &url, "--compare", "bad.json"], "not a report written by fuzztally"),
        (vec!["-u", "http://127.0.0.1:1/form", "-d", "user=TALLY", "-X", "POST", "--compare", "old.json"], "0.9.0"),
        (vec!["-u", &url, "--compare", "old.json", "--resume", "x.resume"], "cannot be used with"),
    ] {
        let mut args = args;
        args.extend(["-w", "w.txt"]);
        let (code, _, err) = run(d, &args);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains(why), "{why}: {err}");
    }
    assert_eq!(s.requests_seen(), 0);
}

#[test]
fn every_hit_is_written_even_when_they_share_a_url() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    words(d, &["admin", "root", "bob", "carol"]);
    let url = s.url("/form");
    let base = ["-u", &url, "-X", "POST", "-d", "user=TALLY", "-w", "w.txt"];
    for file in ["r.json", "r.csv", "r.md"] {
        let (code, out, err) = run(d, &[&base[..], &["-o", file]].concat());
        assert_eq!(code, 0, "{out}{err}");
    }
    let doc = report(d, "r.json");
    assert_eq!(doc["summary"]["found"], 2);
    let mut inputs: Vec<&str> = doc["results"].as_array().unwrap().iter().map(|r| r["input"][0].as_str().unwrap()).collect();
    inputs.sort();
    assert_eq!(inputs, ["admin", "root"]);
    for (file, rows) in [("r.csv", [",admin", ",root"]), ("r.md", ["[admin]", "[root]"])] {
        let text = std::fs::read_to_string(d.join(file)).unwrap();
        assert!(rows.iter().all(|r| text.contains(r)), "{file}: {text}");
    }
    let (_, brief, _) = run(d, &[&base[..], &["--brief"]].concat());
    assert!(brief.contains("[\"admin\"]") && brief.contains("[\"root\"]"), "{brief}");
    let (_, lines, _) = run(d, &[&base[..], &["--jsonl"]].concat());
    assert_eq!(lines.lines().count(), 2, "{lines}");
    assert!(lines.contains("\"input\""), "{lines}");

    // and the same scan compared with its own report has nothing to say
    let (code, out, err) = run(d, &[&base[..], &["--compare", "r.json"]].concat());
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("0 new, 0 changed, 0 gone, 0 unknown"), "{out}");
    // a word that is in the URL needs no "input"
    words(d, &["known1"]);
    assert_eq!(run(d, &["-u", &format!("{}/plain/TALLY", s.url("")), "-w", "w.txt", "-o", "u.json"]).0, 0);
    assert!(report(d, "u.json")["results"][0].get("input").is_none());
}

#[test]
fn what_another_scan_left_over_is_not_overwritten() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    let list: Vec<String> = (0..60).map(|i| format!("w{i}")).collect();
    words(d, &list.iter().map(String::as_str).collect::<Vec<_>>());
    let scan = |folder: &str| {
        let url = format!("{}/{folder}/TALLY", s.url(""));
        run(d, &["-u", &url, "-w", "w.txt", "--rate", "10", "-t", "1", "--max-time", "1s"])
    };
    let read = |name: &str| std::fs::read_to_string(d.join(name)).unwrap();

    assert_eq!(scan("plain").0, 2);
    let first = read("fuzztally.resume");
    let (code, _, err) = scan("soft");
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("was not overwritten") && err.contains("fuzztally-2.resume"), "{err}");
    assert_eq!(read("fuzztally.resume"), first);
    assert!(read("fuzztally-2.resume").contains("/soft/TALLY"));

    // the same scan again uses its own file, not a new one
    assert_eq!(scan("soft").0, 2);
    assert!(!d.join("fuzztally-3.resume").exists());
    // a file that is not a resume file is left alone too
    std::fs::write(d.join("fuzztally.resume"), "my notes\n").unwrap();
    assert_eq!(scan("plain").0, 2);
    assert_eq!(read("fuzztally.resume"), "my notes\n");
}

#[test]
fn a_page_that_stopped_answering_is_not_gone() {
    let s = Server::start(Config::default());
    let dir = tempdir().unwrap();
    let d = dir.path();
    words(d, &["guide", "nothing"]);
    let url = s.url("/outage/docs/TALLY");
    assert_eq!(run(d, &["-u", &url, "-w", "w.txt", "-o", "base.json"]).0, 0);

    s.set_outage(true);
    let (code, out, err) = run(d, &["-u", &url, "-w", "w.txt", "--retries", "0", "--timeout", "2", "--compare", "base.json"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(out.contains("0 gone, 1 unknown") && out.contains("(unanswered: "), "{out}");
}
