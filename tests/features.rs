//! The 0.2 features, run end to end through the real binary against the test server:
//! words from the target, old copies, method and parameter discovery, resuming a
//! recursive scan, proxies and HTTPS. Each test checks the exact set of hits, so a
//! missed page and a false hit both fail.
mod support;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use support::*;
use tempfile::tempdir;

/// Common words, none of which exist in the folders used here.
const COMMON: &[&str] = &[
    "index", "login", "backup", "config", "test", "old", "images", "css", "js", "static", "uploads",
    "private", "secret", "dev", "staging", "api", "v1", "status", "health", "debug", "tmp", "data",
];

fn run_in(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fuzztally"));
    c.current_dir(dir).args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    run_in(dir, args, &[])
}

fn wordlist(dir: &Path, words: &[&str]) -> String {
    let p = dir.join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    p.to_string_lossy().into_owned()
}

/// The paths of the hits in a JSON result file.
fn hits(dir: &Path, file: &str) -> BTreeSet<String> {
    let text = std::fs::read_to_string(dir.join(file)).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    doc["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let url = r["url"].as_str().unwrap();
            let after = url.split_once("://").unwrap().1;
            after[after.find('/').unwrap()..].to_string()
        })
        .collect()
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

// ---- --target-words ----

#[test]
fn target_words_find_pages_that_no_wordlist_has() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), COMMON);
    let url = s.url("/tw/TALLY");

    // without it, the pages only the site itself names stay hidden
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "plain.json"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(hits(d.path(), "plain.json"), set(&[]));

    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--target-words", "-o", "tw.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(hits(d.path(), "tw.json"), set(TARGET_ONLY));
    // tw, team, assets, app.js, login-portal from the page; hidden-admin, gone and the
    // sitemap's own name from robots.txt; quarterly-report and the second sitemap's name
    // from the sitemap; press from the second sitemap, which the first one lists. The
    // wildcard rule, repeats, and the page on another site add nothing.
    let page = s.url("/tw/");
    assert!(
        err.contains(&format!(
            "--target-words added 11 words: 5 from links on {page}, 3 from robots.txt, 2 from /sitemap.xml, 1 from /sitemap-news.xml"
        )),
        "{err}"
    );
    let total = COMMON.len() + 11;
    assert!(out.contains(&format!("{total} words: 5 found, {} not found", total - 5)), "{out}");
    assert!(out.contains(" 0 unanswered"), "{out}");
}

#[test]
fn target_words_need_the_marker_as_a_whole_path_part_and_send_nothing_on_a_dry_run() {
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["a"]);
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/TALLY.php", "-w", &w, "--target-words"]);
    assert_eq!(code, 1);
    assert!(err.contains("--target-words needs a marker as a whole part of the path"), "{err}");
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", &w, "--target-words", "--dry-run"]);
    assert_eq!(code, 0);
    assert!(err.contains("reads nothing with --dry-run"), "{err}");
}

// ---- --backups ----

#[test]
fn backups_find_old_copies_of_the_files_found() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let mut words = vec!["config.php", "index.html", "notes.txt", "login.php"];
    words.extend_from_slice(COMMON);
    let w = wordlist(d.path(), &words);
    let url = s.url("/bk/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--backups", "-o", "bk.json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        hits(d.path(), "bk.json"),
        set(&["/bk/config.php", "/bk/index.html", "/bk/notes.txt", "/bk/config.php.bak", "/bk/.index.html.swp"])
    );
    // ten names for each of the three files; login.php is the front controller's page
    assert!(out.contains("(old copies of the files found, 30 names)"), "{out}");
    assert!(out.contains("30 of the words were old-copy names"), "{out}");
    assert!(out.contains(" 0 unanswered"), "{out}");
}

#[test]
fn backups_need_one_list_with_the_marker_in_the_path() {
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["a"]);
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/x?f=TALLY", "-w", &w, "--backups"]);
    assert_eq!(code, 1);
    assert!(err.contains("--backups needs the marker in the path"), "{err}");
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/A/B", "-w", &format!("{w}:A"), "-w", &format!("{w}:B"), "--backups"]);
    assert_eq!(code, 1);
    assert!(err.contains("--backups works with one wordlist"), "{err}");
}

// ---- the marker in the method and in the query ----

#[test]
fn methods_are_discovered_with_the_marker_in_the_method() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "PROPFIND", "MKCOL"]);
    let (code, out, err) = run(d.path(), &["-X", "TALLY", "-u", &s.url("/m/thing"), "-w", &w]);
    assert_eq!(code, 0, "{out}{err}");
    let found: BTreeSet<String> = out
        .lines()
        .filter(|l| l.as_bytes().first().is_some_and(u8::is_ascii_digit) && !l.contains(" words: "))
        .map(|l| l.split_whitespace().nth(1).unwrap().to_string())
        .collect();
    assert_eq!(found, set(&["GET", "HEAD", "OPTIONS", "PUT"]), "{out}");
    assert!(out.contains("10 words: 4 found, 6 not found"), "{out}");
}

#[test]
fn parameters_are_discovered_with_the_marker_in_the_query() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["id", "page", "q", "sort", "lang", "debug", "user", "token", "limit", "offset"]);
    let url = s.url("/q/search?TALLY=1");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-o", "q.json"]);
    assert_eq!(code, 0, "{out}{err}");
    let text = std::fs::read_to_string(d.path().join("q.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let urls: BTreeSet<String> = doc["results"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(urls, [s.url("/q/search?debug=1"), s.url("/q/search?q=1")].into_iter().collect());
    assert!(out.contains("10 words: 2 found, 8 not found"), "{out}");
}

// ---- --resume with --recursion ----

#[test]
fn a_recursive_scan_stopped_by_an_outage_is_finished_with_resume() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["docs", "files", "deeper", "guide", "report", "secret", "alpha", "bravo"]);
    let url = s.url("/outage/TALLY");
    let args = ["-u", url.as_str(), "-w", w.as_str(), "--recursion", "--recursion-depth", "3", "--retries", "0", "--timeout", "2"];

    // /outage/docs/ drops every request: the scan stops there, and /outage/files/ is
    // never started
    s.set_outage(true);
    let (code, out, err) = run(d.path(), &args);
    assert_eq!(code, 2, "{out}{err}");
    assert!(out.contains("/outage/docs"), "{out}");
    assert!(err.contains(&format!("folder not scanned (the scan stopped first): {}", s.url("/outage/files/TALLY"))), "{err}");
    let saved = std::fs::read_to_string(d.path().join("fuzztally.resume")).unwrap();
    let jobs: Vec<&str> = saved.lines().filter(|l| l.starts_with("job ")).collect();
    assert_eq!(
        jobs,
        vec![
            format!("job folder 0 done {url}"),
            format!("job folder 1 part {}", s.url("/outage/docs/TALLY")),
            format!("job folder 1 todo {}", s.url("/outage/files/TALLY")),
        ]
    );
    assert!(saved.contains("pending 0 1 2 3 4 5 6 7\n"), "{saved}");

    // the outage is over: the resume does the two unfinished folders, and the folder it
    // finds inside one of them, and nothing that was already done
    s.set_outage(false);
    let before = s.requests_seen();
    let mut resume_args = args.to_vec();
    resume_args.extend_from_slice(&["--resume", "fuzztally.resume", "-o", "rest.json"]);
    let (code, out, err) = run(d.path(), &resume_args);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("resuming from fuzztally.resume: 16 words left in 2 jobs; 1 job finished earlier and not repeated"), "{err}");
    assert_eq!(
        hits(d.path(), "rest.json"),
        set(&["/outage/docs/guide", "/outage/docs/deeper", "/outage/files/report", "/outage/docs/deeper/secret"])
    );
    assert!(!out.contains(&format!("{url}  (")), "the finished folder is not scanned again: {out}");
    assert!(err.contains("every word has an answer now; removed fuzztally.resume"), "{err}");
    assert!(!d.path().join("fuzztally.resume").exists());
    assert!(s.requests_seen() > before);
}

#[test]
fn a_resume_file_from_another_recursion_setting_is_refused() {
    let s = Server::start(Config::default());
    s.set_outage(true);
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["docs", "files", "guide"]);
    let url = s.url("/outage/TALLY");
    let (code, _, _) = run(d.path(), &["-u", &url, "-w", &w, "--recursion", "--retries", "0", "--timeout", "2"]);
    assert_eq!(code, 2);
    let (code, _, err) = run(d.path(), &["-u", &url, "-w", &w, "--recursion", "--recursion-depth", "5", "--resume", "fuzztally.resume"]);
    assert_eq!(code, 1);
    assert!(err.contains("belongs to a different scan"), "{err}");
}

#[test]
fn resume_files_written_by_version_0_1_still_work() {
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["a1", "b2", "c3"]);
    let url = "http://127.0.0.1:9/TALLY";
    let (code, _, _) = run(d.path(), &["-u", url, "-w", &w, "--retries", "0", "--timeout", "2"]);
    assert_eq!(code, 2);
    let saved = std::fs::read_to_string(d.path().join("fuzztally.resume")).unwrap();
    let plan = saved.lines().find(|l| l.starts_with("plan ")).unwrap();
    // the same scan, written the way 0.1 wrote it
    std::fs::write(d.path().join("old.resume"), format!("fuzztally resume 1\n{plan}\ntotal 3\npending 2\n")).unwrap();
    let (code, _, err) = run(d.path(), &["-u", url, "-w", &w, "--retries", "0", "--timeout", "2", "--resume", "old.resume"]);
    assert_eq!(code, 2);
    assert!(err.contains("resuming from old.resume: 1 word left in 1 job"), "{err}");
    assert!(err.contains("unanswered: http://127.0.0.1:9/c3"), "{err}");
}

// ---- proxies ----

#[test]
fn every_request_goes_through_the_proxy() {
    let s = Server::start(Config::default());
    let p = HttpProxy::start();
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["admin", "alpha", "bravo"]);
    let (code, out, err) = run(d.path(), &["-u", &s.url("/soft/TALLY"), "-w", &w, "-x", &p.url()]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("/soft/admin"), "{out}");
    let seen = p.seen();
    assert!(!seen.is_empty());
    assert_eq!(seen.len() as u64, s.requests_seen(), "nothing went around the proxy");
    assert!(seen.iter().all(|r| r.starts_with(&format!("GET {}", s.url("/soft/")))), "{seen:?}");
}

#[test]
fn only_the_hits_go_to_the_replay_proxy() {
    let s = Server::start(Config::default());
    let p = HttpProxy::start();
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["admin", "alpha", "bravo", "charlie"]);
    let (code, out, err) = run(d.path(), &["-u", &s.url("/soft/TALLY"), "-w", &w, "--replay-proxy", &p.url()]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(p.seen(), vec![format!("GET {}", s.url("/soft/admin"))]);
    assert!(err.contains(&format!("replay: sent 1 of 1 hit to {}", p.url())), "{err}");
}

#[test]
fn a_socks5_proxy_carries_every_request() {
    let s = Server::start(Config::default());
    let socks = Socks5::start();
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["admin", "alpha", "bravo"]);
    let proxy = format!("socks5://{}", socks.addr);
    let (code, out, err) = run(d.path(), &["-u", &s.url("/soft/TALLY"), "-w", &w, "-x", &proxy]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("/soft/admin"), "{out}");
    assert!(socks.connections() > 0);
    assert_eq!(socks.connections(), s.requests_seen(), "one connection per request, all through the proxy");
}

#[test]
fn bad_proxies_are_refused_before_anything_is_sent() {
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["a"]);
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", &w, "-x", "ftp://127.0.0.1:21"]);
    assert_eq!(code, 1);
    assert!(err.contains("must start with http://, https://, socks5:// or socks5h://"), "{err}");
    let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", &w, "--replay-proxy", "nonsense"]);
    assert_eq!(code, 1);
    assert!(err.contains("--replay-proxy"), "{err}");
}

#[test]
fn proxy_settings_in_the_environment_are_not_used() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["admin", "alpha"]);
    // a proxy that does not exist: if it were used, every word would go unanswered
    let dead = "http://127.0.0.1:9";
    let env = [("HTTP_PROXY", dead), ("http_proxy", dead), ("ALL_PROXY", dead), ("all_proxy", dead)];
    let (code, out, err) = run_in(d.path(), &["-u", &s.url("/soft/TALLY"), "-w", &w], &env);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("/soft/admin"), "{out}");
}

// ---- HTTPS ----

#[test]
fn https_with_an_untrusted_certificate_needs_insecure() {
    let s = Server::start_tls(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["admin", "alpha", "bravo"]);
    let url = s.url("/soft/TALLY");
    assert!(url.starts_with("https://"));
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--retries", "0"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("did not answer any calibration request"), "{err}");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "-k"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("/soft/admin"), "{out}");
    assert!(out.contains("3 words: 1 found, 2 not found"), "{out}");
}

/// A server that answers 404 to everything and records each request line as it arrived.
fn recording_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut s = stream;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    log.lock().unwrap().push(line.trim_end().to_string());
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 {
                            return;
                        }
                        if h.trim_end().is_empty() {
                            break;
                        }
                    }
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nContent-Type: text/plain\r\n\r\nnot found");
                }
            });
        }
    });
    (url, seen)
}

#[test]
fn words_reach_the_server_as_written_or_are_named_and_not_sent() {
    let d = tempdir().unwrap();
    let w = wordlist(
        d.path(),
        &["/api-docs", "api-docs", "../etc/passwd", "%2e%2e//evil.test", "admin#top", "Program Files", "%20../", "a..b", "x?y=1"],
    );
    let (url, seen) = recording_server();
    let (code, out, err) = run(d.path(), &["-u", &format!("{url}/TALLY"), "-w", &w, "-t", "2"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("3 words are not sent"), "{err}");
    assert!(err.contains("'../etc/passwd'") && err.contains("'%2e%2e//evil.test'") && err.contains("'admin#top'"), "{err}");
    assert!(err.contains("1 word starts with /"), "{err}");
    assert!(out.contains("5 words: 0 found, 5 not found"), "{out}");
    let lines: BTreeSet<String> = seen.lock().unwrap().iter().cloned().collect();
    for want in ["GET /api-docs HTTP/1.1", "GET /Program%20Files HTTP/1.1", "GET /%20../ HTTP/1.1", "GET /a..b HTTP/1.1", "GET /x?y=1 HTTP/1.1"] {
        assert!(lines.contains(want), "{want} not in {lines:?}");
    }
    // nothing outside the folder, nothing with a doubled slash, nothing cut short
    for l in &lines {
        assert!(!l.contains("//") && !l.contains("passwd") && !l.contains("evil") && l != "GET /admin HTTP/1.1", "{l}");
    }
}

#[test]
fn extensions_and_lists_from_the_seclists_folder() {
    let d = tempdir().unwrap();
    let sec = d.path().join("sl");
    std::fs::create_dir_all(sec.join("Discovery/Web-Content")).unwrap();
    std::fs::write(sec.join("Discovery/Web-Content/small.txt"), "index\nadmin/\n").unwrap();
    let (url, seen) = recording_server();
    let (code, out, err) = run_in(
        d.path(),
        &["-u", &format!("{url}/TALLY"), "-w", "Discovery/Web-Content/small.txt", "-e", "php,.bak", "-t", "2"],
        &[("SECLISTS", sec.to_str().unwrap())],
    );
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("read from") && err.contains("small.txt"), "{err}");
    assert!(err.contains("-e: 2 words with 2 extensions became 4"), "{err}");
    assert!(out.contains("4 words: 0 found, 4 not found"), "{out}");
    let lines: BTreeSet<String> = seen.lock().unwrap().iter().cloned().collect();
    for want in ["GET /index HTTP/1.1", "GET /index.php HTTP/1.1", "GET /index.bak HTTP/1.1", "GET /admin/ HTTP/1.1"] {
        assert!(lines.contains(want), "{want} not in {lines:?}");
    }
    assert!(!lines.iter().any(|l| l.contains("admin/.")), "{lines:?}");
    // not found anywhere: the error says where it looked
    let (code, _, err) = run_in(d.path(), &["-u", "http://127.0.0.1:9/TALLY", "-w", "Discovery/none.txt"], &[("SECLISTS", sec.to_str().unwrap())]);
    assert_eq!(code, 1);
    assert!(err.contains("SECLISTS"), "{err}");
}
