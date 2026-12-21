//! `--params`, end to end through the real binary against a local server. The page
//! /app/search reacts to exactly two names: `q` (shows its value) and `debug` (answers 500).
//! Everything else, including every name in the built-in list, must be left alone.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use tempfile::tempdir;

fn server() -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let c = c.clone();
            thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or("");
                let target = line.split(' ').nth(1).unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let (status, body) = if path == "/app/search" {
                    c.fetch_add(1, Ordering::SeqCst);
                    let mut status = "200 OK";
                    let mut body = format!("<html><title>Search</title><body>Search the shop. {}", "some words on the page ".repeat(30));
                    for kv in query.split('&') {
                        match kv.split_once('=') {
                            Some(("q", v)) => body.push_str(&format!(" you searched for {v} ")),
                            Some(("debug", _)) => status = "500 Internal Server Error",
                            _ => {}
                        }
                    }
                    (status, body)
                } else {
                    ("404 Not Found", "nothing here".to_string())
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (port, count)
}

fn run(args: &[&str], dir: &std::path::Path) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn finds_the_two_real_parameters_with_the_built_in_list() {
    let (port, asked) = server();
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), "search\nlogin\nadmin\nold\n").unwrap();
    let url = format!("http://127.0.0.1:{port}/app/TALLY");
    let (code, out, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--params", "-o", "r.json"], dir.path());
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("2 found of"), "{out}");
    assert!(out.lines().any(|l| l.trim_start().starts_with('q') && l.contains("reflected")), "{out}");
    assert!(out.lines().any(|l| l.trim_start().starts_with("debug") && l.contains("status 200 -> 500")), "{out}");
    assert!(out.contains("params: 1 pages"), "{out}");
    // the result file carries them
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("r.json")).unwrap()).unwrap();
    let names: Vec<&str> = doc["results"][0]["found_params"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["debug", "q"], "{doc}");
    // about 560 names were asked in groups, not one request each
    assert!(asked.load(Ordering::SeqCst) < 200, "{}", asked.load(Ordering::SeqCst));
}

#[test]
fn a_file_of_names_and_post_are_accepted_and_a_missing_file_is_an_error() {
    let (port, _) = server();
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), "search\n").unwrap();
    std::fs::write(dir.path().join("names.txt"), "q\nnothing\n").unwrap();
    let url = format!("http://127.0.0.1:{port}/app/TALLY");
    let (code, out, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--params", "names.txt"], dir.path());
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("1 found of 2 names"), "{out}");
    let (code, _, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--params", "missing.txt"], dir.path());
    assert_ne!(code, 0);
    assert!(err.contains("--params") && err.contains("missing.txt"), "{err}");
    // POST puts the names in the body; this server only reads the query, so nothing is found
    let (_, out, _) = run(&["-u", &url, "-w", "w.txt", "-q", "--params", "names.txt", "--params-in", "post"], dir.path());
    assert!(out.contains("none of 2 names"), "{out}");
}
