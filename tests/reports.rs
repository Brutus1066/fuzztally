//! What the user types and reads: each test failed on 1.0.0.
use fuzztally::insight::{self, Meta, api_endpoints};
use fuzztally::output::{Format, Record, Summary, render};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

/// (method and path, headers in lower case, body) to (status, type, body); `None` hangs up.
type Page = Option<(u16, &'static str, String)>;
type Answer = fn(&str, &str, &str) -> Page;

fn serve(answer: Answer) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || one(s, answer, &log));
        }
    });
    (url, seen)
}

fn one(mut s: TcpStream, answer: Answer, log: &Mutex<Vec<String>>) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut first = String::new();
    let _ = r.read_line(&mut first);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        head.push_str(&line.to_lowercase());
    }
    let len = head.lines().find_map(|l| l.strip_prefix("content-length: ")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0; len];
    let _ = r.read_exact(&mut body);
    let body = String::from_utf8_lossy(&body).into_owned();
    let path = first.split(' ').nth(1).unwrap_or("").to_string();
    log.lock().unwrap().push(format!("{path}\n{head}\n{body}"));
    if let Some((status, kind, text)) = answer(&path, &head, &body) {
        let _ =
            write!(s, "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
    }
}

const HTML: &str = "text/html";
fn page(text: &str) -> Page {
    Some((200, HTML, text.to_string()))
}
fn none() -> Page {
    Some((404, HTML, "<title>nf</title>not here".into()))
}
fn site(path: &str, _: &str, _: &str) -> Page {
    match path {
        "/a1" => page("<title>A</title>page one"),
        "/a2" => page("<title>B</title>page two is longer"),
        "/v" => page("<title>Shop 8.2.7</title>page"),
        _ => none(),
    }
}
fn slow_site(path: &str, a: &str, b: &str) -> Page {
    std::thread::sleep(Duration::from_millis(100));
    if path == "/" { page("<a href=\"/extra\">x</a><a href=\"/more\">x</a>") } else { site(path, a, b) }
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}
fn put(dir: &Path, name: &str, words: &[&str]) {
    std::fs::write(dir.join(name), words.join("\n")).unwrap();
}
fn json_file(p: std::path::PathBuf) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}
fn many(first: &[&str], n: usize, last: &[&str]) -> Vec<String> {
    let mid = (0..n).map(|i| format!("n{i}"));
    first.iter().map(|s| s.to_string()).chain(mid).chain(last.iter().map(|s| s.to_string())).collect()
}

#[test]
fn a_reader_that_leaves_does_not_lose_the_scan() {
    let (a, _) = serve(slow_site);
    let (b, _) = serve(slow_site);
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["a1", "a2", "zz"]);
    let mut c = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(d.path())
        .args(["-u", &format!("{a}/TALLY"), "-u", &format!("{b}/TALLY"), "-w", "w.txt", "-o", "hits.json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let out = c.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(json_file(d.path().join("hits.json"))["results"].as_array().unwrap().len(), 4);
}

#[test]
fn a_resumed_scan_keeps_the_hits_of_the_first_part() {
    let (u, _) = serve(slow_site);
    let d = tempdir().unwrap();
    let w = many(&["a1"], 40, &["a2"]);
    put(d.path(), "w.txt", &w.iter().map(String::as_str).collect::<Vec<_>>());
    let url = format!("{u}/TALLY");
    let args = ["-u", &url, "-w", "w.txt", "-t", "1", "--batch", "5", "-o", "hits.json"];
    assert_eq!(run(d.path(), &[&args[..], &["--max-time", "3s"]].concat()).0, 2);
    let (code, _, err) = run(d.path(), &[&args[..], &["--resume", "fuzztally.resume"]].concat());
    assert_eq!(code, 0, "{err}");
    let all: String = std::fs::read_dir(d.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hits"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert!(all.contains("/a1\"") && all.contains("/a2\""), "a hit is in no file: {all}");
}

#[test]
fn target_words_with_two_lists_can_be_resumed() {
    let (u, _) = serve(slow_site);
    let d = tempdir().unwrap();
    let w = many(&[], 20, &[]);
    put(d.path(), "p.txt", &w.iter().map(String::as_str).collect::<Vec<_>>());
    put(d.path(), "q.txt", &["1", "2"]);
    let url = format!("{u}/PA?x=QB");
    let args = ["-u", &url, "-w", "p.txt:PA", "-w", "q.txt:QB", "--target-words", "-t", "1", "--batch", "5"];
    assert_eq!(run(d.path(), &[&args[..], &["--max-time", "3s"]].concat()).0, 2);
    let (code, _, err) = run(d.path(), &[&args[..], &["--resume", "fuzztally.resume"]].concat());
    assert_eq!(code, 0, "{err}");
}

#[test]
fn a_form_body_is_sent_as_a_form() {
    let (u, seen) = serve(|_, head, body| {
        if head.contains("content-type: application/x-www-form-urlencoded") && body.contains("user=admin&") {
            page("welcome back")
        } else {
            none()
        }
    });
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["admin", "bob"]);
    let (_, out, _) = run(d.path(), &["-u", &format!("{u}/login"), "-X", "POST", "-d", "user=TALLY&pass=x", "-w", "w.txt"]);
    assert!(out.contains("1 found"), "{out}\n{}", seen.lock().unwrap()[0]);
}

#[test]
fn unfinished_words_in_a_body_are_named() {
    let (u, _) = serve(|_, _, body| if body.contains("bad") { None } else { none() });
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["good", "bad1", "bad2"]);
    let (code, out, err) =
        run(d.path(), &["-u", &format!("{u}/login"), "-X", "POST", "-d", "user=TALLY", "-w", "w.txt", "--retries", "0", "--brief"]);
    assert_eq!(code, 2);
    assert!(err.contains("bad1") && err.contains("bad2"), "{err}");
    assert!(out.contains("bad1") && out.contains("bad2"), "{out}");
}

#[test]
fn unanswered_parameters_are_in_the_reports() {
    let (u, _) = serve(|p, _, _| {
        if p.contains("token=") {
            None
        } else if p.starts_with("/page") {
            page("<title>P</title>x")
        } else {
            none()
        }
    });
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["page", "zz"]);
    put(d.path(), "names.txt", &["token", "foo"]);
    let (code, out, _) =
        run(d.path(), &["-u", &format!("{u}/TALLY"), "-w", "w.txt", "--params", "names.txt", "--retries", "0", "--brief", "-o", "r.json"]);
    assert_eq!(code, 2);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["complete"], false, "{v}");
    assert_eq!(v["params"]["unanswered"][0]["name"], "token");
    assert_eq!(json_file(d.path().join("r.json"))["summary"]["params"]["left"], 1);
}

#[test]
fn pages_that_look_the_same_keep_their_own_parameters_in_brief() {
    let rec = |u: &str| Record { method: "GET".into(), url: u.into(), status: 200, confirmed: true, priority: 1, ..Record::default() };
    let b = Record { found_params: vec![("debug".into(), "reflected".into())], ..rec("http://h/b") };
    let c = Record { confirmed: false, ..rec("http://h/c") };
    let out = fuzztally::brief::render(&Summary::default(), &[rec("http://h/a"), b, c], &[], &[]);
    assert!(out.contains("debug"), "{out}");
    assert!(out.contains("\"confirmed\":false"), "{out}");
}

#[test]
fn the_title_is_the_page_s_own() {
    let (u, _) = serve(site);
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["v", "zz"]);
    let (_, out, _) = run(d.path(), &["-u", &format!("{u}/TALLY"), "-w", "w.txt", "--match", "title ~ \"8\\.2\\.7\""]);
    assert!(out.contains("\"Shop 8.2.7\""), "{out}");
}

#[test]
fn nothing_from_the_site_reaches_the_terminal_raw() {
    let (u, _) = serve(|p, _, _| match p {
        "/" => page("<title>s</title><a href=\"/logout.\u{1b}[2Jx\">o</a>"),
        "/a1" => page("<title>x\u{202e}gnp.exe</title>ok"),
        _ => Some((404, HTML, "<title>\u{1b}]0;PWNED\u{7}gone</title>".into())),
    });
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["a1", "zz"]);
    let (_, out, err) = run(d.path(), &["-u", &format!("{u}/TALLY"), "-w", "w.txt", "--explain", "--crawl"]);
    let all = out + &err;
    assert!(all.contains("PWNED") && all.contains("did not request"), "{all}");
    assert!(!all.contains(['\u{1b}', '\u{7}', '\u{202e}']), "{all:?}");
}

#[test]
fn csv_and_markdown_hold_text_only() {
    let r = Record {
        method: "GET".into(),
        url: "http://h/a".into(),
        status: 200,
        content_type: "=hyperlink(\"http://evil\")".into(),
        title: Some("a\\|b ![x](http://evil/p.png) <img src=x> \u{1b}[2J\u{202e}".into()),
        title_pattern: None,
        found_params: vec![("@sum".into(), "reflected".into())],
        ..Record::default()
    };
    let csv = render(Format::Csv, &Summary::default(), std::slice::from_ref(&r));
    assert!(csv.contains("\"'=hyperlink") && csv.contains(",'@sum,") && !csv.contains('\u{1b}'), "{csv:?}");
    let md = render(Format::Md, &Summary::default(), &[r]);
    assert!(md.contains(r"a\\\|b") && !md.contains("![x](") && !md.contains("<img") && !md.contains(['\u{1b}', '\u{202e}']), "{md:?}");
    assert!(md.contains("not fully confirmed"), "{md}");
}

#[test]
fn an_unfinished_baseline_says_so() {
    let (u, _) = serve(site);
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["a1", "zz"]);
    let url = format!("{u}/TALLY");
    run(d.path(), &["-u", &url, "-w", "w.txt", "--fc", "200", "-o", "base.json"]);
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", "w.txt", "--compare", "base.json"]);
    assert_eq!(code, 3);
    assert!(err.contains("may have been there then"), "{err}");
}

#[test]
fn odd_values_are_refused_or_work() {
    let (u, seen) = serve(site);
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["a1", "zz"]);
    let url = format!("{u}/TALLY");
    let go = |extra: &[&str]| run(d.path(), &[&["-u", &url, "-w", "w.txt"], extra].concat());
    assert_eq!(go(&["--rate", "1e-30"]).0, 1);
    assert_eq!(go(&["--format", "csv"]).0, 1, "--format without -o");
    assert_eq!(go(&["--recursion-status", "403"]).0, 1);
    assert_eq!(go(&["-o", "w.txt"]).0, 1, "-o over the wordlist");
    assert_eq!(go(&["-o", "nodir/x.json"]).0, 1);
    assert_eq!(seen.lock().unwrap().len(), 0, "nothing is sent");
    assert_eq!(std::fs::read_to_string(d.path().join("w.txt")).unwrap(), "a1\nzz");
    assert_eq!(go(&["--max-time", "18446744073709551615"]).0, 0);
}

#[test]
fn a_dry_run_shows_raw_paths_as_they_are_sent() {
    let d = tempdir().unwrap();
    put(d.path(), "w.txt", &["../x", "a#b"]);
    let (_, out, _) = run(d.path(), &["-u", "http://h.test/f/TALLY", "-w", "w.txt", "--raw-path", "--dry-run"]);
    assert!(out.contains("GET http://h.test/f/../x") && out.contains("GET http://h.test/f/a#b"), "{out}");
}

#[test]
fn tags_and_descriptions() {
    let read = |kind: &str, body: &str| insight::read("https://h.test/x", 200, kind, &Meta::default(), body);
    assert_eq!(read(HTML, "<title>PHP 8.2.7 - phpinfo()</title>").tags, ["phpinfo"]);
    let f = read(HTML, r#"<form><input data-type="password" data-name="q1" type="text" name="user"></form>"#);
    assert!(f.tags.is_empty() && f.forms[0].inputs == ["user"], "{f:?}");
    let api = r#"{"openapi":"3.0.0","info":{"title":"hi \ud83d\ude00"},"paths":{"/users":{"get":{}}}}"#;
    assert_eq!(api_endpoints(api).len(), 1);
    // each line stands for ten of the line before; nine such lines need gigabytes
    let mut y = "openapi: 3.0.0\na0: &a0 [x, x]\n".to_string();
    for i in 1..4 {
        y.push_str(&format!("a{i}: &a{i} [{}]\n", vec![format!("*a{}", i - 1); 10].join(", ")));
    }
    assert!(api_endpoints(&(y + "paths:\n  /a:\n    get: {}\n")).is_empty(), "aliases are not expanded");
    let both = "openapi: \"3 \\ud83d\\ude00\"\nx: &a [1]\ny: [*a]\npaths:\n  /a:\n    get: {}\n";
    assert!(api_endpoints(both).is_empty(), "an emoji does not hide an alias");
}

fn mcp(args: &[&str], lines: &[Vec<u8>], replies: usize) -> Vec<Value> {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    for l in lines {
        let _ = input.write_all(&[l, &b"\n"[..]].concat());
    }
    let out = BufReader::new(c.stdout.take().unwrap()).lines().take(replies).map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    drop(input);
    c.wait().unwrap();
    out
}
fn call(id: u32, args: Value) -> Vec<u8> {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"scan","arguments":args}}).to_string().into_bytes()
}
const PING: &[u8] = br#"{"jsonrpc":"2.0","id":99,"method":"ping"}"#;

#[test]
fn mcp_no_word_can_become_the_host_header() {
    let (u, seen) = serve(site);
    let r = mcp(&["--allow", &u], &[call(1, json!({"url": format!("{u}/"), "words": ["Host", "x"], "headers": ["TALLY: evil.test"]}))], 1);
    assert!(!seen.lock().unwrap().iter().any(|r| r.contains("host: evil.test")), "the agent reached another host");
    assert_eq!(r[0]["result"]["isError"], true);
}

#[test]
fn mcp_survives_bytes_that_are_not_text() {
    let r = mcp(&["--allow", "http://h.test"], &[b"\xff{".to_vec(), PING.to_vec()], 2);
    assert_eq!(r.len(), 2, "the server went away");
    assert_eq!(r[0]["error"]["code"], -32700);
}

#[test]
fn mcp_a_cancellation_right_after_the_call_counts() {
    let (u, seen) = serve(site);
    let words = many(&[], 200, &[]);
    let cancel = br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#.to_vec();
    let mut c = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .args(["mcp", "--allow", &u])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    let text = [call(1, json!({"url": format!("{u}/TALLY"), "words": words, "rate": 20})), cancel].join(&b"\n"[..]);
    input.write_all(&[text, b"\n".to_vec()].concat()).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let n = seen.lock().unwrap().len();
    drop(input);
    c.wait().unwrap();
    assert!(n <= 5, "{n} requests after the cancellation");
}

#[test]
fn mcp_limits_and_lists() {
    let (u, _) = serve(site);
    let d = tempdir().unwrap();
    std::fs::write(d.path().join("l.txt"), "\u{feff}a1\nzz\n").unwrap();
    let url = format!("{u}/TALLY");
    let args = ["--allow", &u, "--wordlists", d.path().to_str().unwrap()];
    let r = mcp(&args, &[call(1, json!({"url": url, "words": many(&[], 20_001, &[]), "wordlist": "@api", "max_time": "1s"}))], 1);
    assert!(r[0].to_string().contains("at most 20000 words"), "{:.300}", r[0].to_string());
    let r = mcp(&args, &[call(1, json!({"url": url, "words": ["a2"], "wordlist": "l.txt"}))], 1);
    assert_eq!(r[0]["result"]["structuredContent"]["counts"]["found"], 2, "{}", r[0]);
}
