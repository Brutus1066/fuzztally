//! Cloudflare challenge detection and the cookie jar, end to end through the real binary.
//! A challenge page must never be read as an answer: no word may come out "found" or
//! "not found" because of one, and the run must say what happened.
mod support;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use support::*;
use tempfile::tempdir;

const WORDS: &[&str] = &["panel", "admin", "login", "backup", "config", "test", "old", "data", "hit"];

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn list(dir: &Path, words: &[&str]) -> String {
    let p = dir.join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    p.to_string_lossy().into_owned()
}

fn doc(dir: &Path, file: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap()
}

fn hit_urls(d: &serde_json::Value) -> BTreeSet<String> {
    d["results"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_challenge_is_never_taken_as_an_answer_and_the_run_says_so() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/cf/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "r.json"]);
    let j = doc(d.path(), "r.json");
    assert!(hit_urls(&j).is_empty(), "nothing is reported as found: {out}{err}");
    let sum = &j["summary"];
    assert_eq!(sum["not_found"], 0, "a challenge page is not a not-found page");
    assert_eq!(sum["found"], 0);
    assert!(sum["challenged"].as_u64().unwrap() > 0);
    let why = sum["stopped"].as_str().expect("the run stopped and said why");
    assert!(why.contains("Cloudflare challenge"), "{why}");
    assert!(why.contains("Ask the site's owner"), "it says what to do: {why}");
    assert!(!format!("{out}{err}").contains("clearance"), "and never how to get past it: {out}{err}");
    assert_ne!(code, 0, "{out}{err}");
    assert!(out.contains("Cloudflare challenge pages"), "the summary line counts them: {out}");
}

#[test]
fn a_challenge_known_only_from_its_page_is_recognised_too() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/cfclear/TALLY");
    let (_, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "r.json"]);
    let j = doc(d.path(), "r.json");
    assert!(hit_urls(&j).is_empty(), "{out}{err}");
    assert!(j["summary"]["challenged"].as_u64().unwrap() > 0);
}

#[test]
fn a_cookie_given_by_hand_is_sent() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/cfclear/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-b", "cf_clearance=ok", "-o", "r.json"]);
    assert_eq!(code, 0, "{out}{err}");
    let j = doc(d.path(), "r.json");
    assert_eq!(hit_urls(&j), BTreeSet::from([s.url("/cfclear/hit")]));
    assert_eq!(j["summary"]["challenged"], 0);
    assert!(j["summary"]["stopped"].is_null());
}

#[test]
fn a_plain_cloudflare_403_from_the_site_is_still_an_answer() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/plain403/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "r.json"]);
    assert_eq!(code, 0, "{out}{err}");
    let j = doc(d.path(), "r.json");
    assert_eq!(hit_urls(&j), BTreeSet::from([s.url("/plain403/hit")]));
    assert_eq!(j["summary"]["challenged"], 0, "the site's own 403 page is not a challenge");
}

#[test]
fn the_cookie_jar_sends_back_what_the_site_set() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = list(d.path(), WORDS);
    let url = s.url("/sess/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "off.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(hit_urls(&doc(d.path(), "off.json")).is_empty(), "without the jar the page stays hidden");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--keep-cookies", "-o", "on.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(hit_urls(&doc(d.path(), "on.json")), BTreeSet::from([s.url("/sess/hit")]));
}
