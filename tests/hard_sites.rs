//! Sites whose not-found answers show or treat the word in their own way.
use clap::Parser;
use fuzztally::cli::Args;
use fuzztally::engine::{Options, Report, scan_blocking};
use fuzztally::prepare::prepare;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

type Answer = Option<(u16, Vec<(&'static str, String)>, String)>;

/// A server that answers GET paths with `f`; `None` drops the connection.
fn serve(f: impl Fn(&str) -> Answer + Send + Sync + 'static) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let f = Arc::new(f);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (Ok(mut s), f) = (s, f.clone()) else { continue };
            std::thread::spawn(move || {
                let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                let Some((status, headers, body)) = f(&path) else { return };
                let mut out =
                    format!("HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                let _ = s.write_all(format!("{out}\r\n{body}").as_bytes());
            });
        }
    });
    base
}

fn page(status: u16, body: impl Into<String>) -> Answer {
    Some((status, vec![], body.into()))
}

fn to(location: String) -> Answer {
    Some((302, vec![("Location", location)], String::new()))
}

const WORDS: &[&str] =
    &["admin", "login", "backup", "config", "test", "old", "images", "Users", "panel", "docs", "api/users", "readme.txt"];

fn scan(url: &str, words: &[&str], opts: Options) -> Report {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    let args = Args::parse_from(["fuzztally", "-u", url, "-w", p.to_str().unwrap()]);
    scan_blocking(prepare(&args).unwrap(), Options { recovery_wait: Duration::from_secs(1), ..opts }, None).unwrap()
}

/// Every word answered, and only `real` found.
fn exact(url: &str, words: &[&str], real: &[&str]) {
    let r = scan(url, words, Options::default());
    let found: Vec<&str> = r.found().map(|(w, _)| w.words[0].as_str()).collect();
    assert_eq!((found, r.pending().len(), r.stopped.clone()), (real.to_vec(), 0, None), "{:?}", r.tally());
}

#[test]
fn a_sign_in_redirect_that_encodes_the_path() {
    // Flask-Login: /login?next=%2Fadmin
    let base =
        serve(|p| if p == "/panel" { page(200, "<title>Panel</title>") } else { to(format!("/login?next={}", p.replace('/', "%2F"))) });
    exact(&format!("{base}/TALLY"), WORDS, &["panel"]);
}

#[test]
fn a_sign_in_redirect_that_encodes_in_lower_case() {
    // ASP.NET forms authentication: ReturnUrl=%2fapp%2fadmin, also for words that are not ASCII
    let base = serve(|p| {
        if p == "/app/panel" {
            page(200, "<title>Panel</title>")
        } else {
            to(format!("/login.aspx?ReturnUrl={}", p.to_lowercase().replace('/', "%2f")))
        }
    });
    exact(&format!("{base}/app/TALLY"), &["admin", "über", "login", "panel", "api/users", "a b"], &["panel"]);
}

#[test]
fn a_not_found_page_that_shows_the_word_in_capitals() {
    let base = serve(|p| {
        if p == "/panel" {
            page(200, "<title>Panel</title>")
        } else {
            page(200, format!("<title>No page {}</title>", p[1..].to_uppercase()))
        }
    });
    exact(&format!("{base}/TALLY"), WORDS, &["panel"]);
}

#[test]
fn a_not_found_page_that_shows_the_word_in_lower_case() {
    let base = serve(|p| {
        if p == "/panel" {
            page(200, "<title>Panel</title>")
        } else {
            page(200, format!("<title>No page {}</title>", p[1..].to_lowercase()))
        }
    });
    exact(&format!("{base}/TALLY"), WORDS, &["panel"]);
}

#[test]
fn one_long_word_with_its_own_answer_does_not_spoil_the_batch() {
    // Apache: "File name too long" is a 403, every other missing name a 404
    let base = serve(|p| match p {
        "/panel" => page(200, "<title>Panel</title>"),
        p if p.len() > 255 => page(403, "<title>403 Forbidden</title>"),
        _ => page(404, "<title>404 Not Found</title>"),
    });
    let long = "a".repeat(300);
    let mut words = WORDS.to_vec();
    words.push(&long);
    exact(&format!("{base}/TALLY"), &words, &["panel"]);
}

#[test]
fn an_extension_refused_for_every_name_is_not_a_find() {
    let base = serve(|p| match p {
        "/panel" => page(200, "<title>Panel</title>"),
        p if [".config", ".sqlite", ".backup", ".properties"].iter().any(|e| p.ends_with(e)) => page(403, "<title>403 Forbidden</title>"),
        _ => page(404, "<title>404 Not Found</title>"),
    });
    exact(&format!("{base}/TALLY"), &["web.config", "db.sqlite", "app.properties", "site.backup", "panel", "x"], &["panel"]);
}

#[test]
fn a_page_seen_once_before_the_stop_is_not_a_find() {
    // word 3 gets a passing block page; both questions that would check it are refused, and
    // the scan stops
    let n = std::sync::atomic::AtomicU32::new(0);
    let base = serve(move |_| match n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
        0..=4 => page(404, "<title>404 Not Found</title>"),
        5 => page(200, "<title>Access denied</title><p>slow down</p>"),
        _ => page(429, "no"),
    });
    let r = scan(&format!("{base}/TALLY"), &["a1", "b2", "c3", "d4"], Options { concurrency: 1, max_refused: 1, ..Options::default() });
    assert!(r.stopped.is_some());
    assert_eq!(r.tally().found, 0, "{:?}", r.results[2].outcome);
    assert_eq!(r.pending(), vec![2, 3]);
}

fn run(dir: &std::path::Path, args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// Scans until a 429 on /x-stop..., then resumes with the site well again.
fn stop_and_resume(links: &'static str, url: &str, lists: &[(&str, &str)]) {
    let down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sick = down.clone();
    let base = serve(move |p| match p {
        "/" => page(200, links),
        "/robots.txt" | "/sitemap.xml" => page(404, "no"),
        p if p.contains("sick") && sick.load(std::sync::atomic::Ordering::SeqCst) => None,
        _ => page(404, "<title>404 Not Found</title>"),
    });
    let d = tempfile::tempdir().unwrap();
    let url = format!("{base}{url}");
    let mut args = vec!["-u".to_string(), url, "--target-words".into(), "--retries".into(), "0".into()];
    for (name, words) in lists {
        std::fs::write(d.path().join(format!("{name}.txt")), words).unwrap();
        args.extend(["-w".into(), format!("{name}.txt:{name}")]);
    }
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, out) = run(d.path(), &args);
    assert_eq!(code, 2, "{out}");
    down.store(false, std::sync::atomic::Ordering::SeqCst);
    args.extend(["--resume", "fuzztally.resume"]);
    let (code, out) = run(d.path(), &args);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn target_words_with_two_lists_can_be_resumed() {
    stop_and_resume("<a href=\"/team\">t</a>", "/DIR/NAME", &[("DIR", "a\nsick\n"), ("NAME", "x\ny\n")]);
}

#[test]
fn target_words_that_cannot_be_sent_do_not_break_the_resume() {
    stop_and_resume("<a href=\"/team\">t</a><a href=\"/old\\site\">o</a>", "/DIR", &[("DIR", "a\nsick\n")]);
}

#[test]
fn folders_behind_a_relative_or_encoded_redirect_are_entered() {
    // Go's http.FileServer sends `Location: docs/`; others percent-encode the name
    let base = serve(|p| match p {
        "/docs" => to("docs/".into()),
        "/Old%20Site" => to("/Old%20Site/".into()),
        "/docs/inner" | "/Old%20Site/inner" => page(200, "<title>Inner</title>"),
        _ => page(404, "<title>404 Not Found</title>"),
    });
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "docs\nOld Site\ninner\nx\n").unwrap();
    let (code, out) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--recursion", "--silent"]);
    assert_eq!(code, 0, "{out}");
    let inner = out.lines().filter(|l| l.ends_with("/inner")).count();
    assert_eq!(inner, 2, "{out}");
}

#[test]
fn the_time_limit_covers_params() {
    let base = serve(|p| {
        if p.starts_with("/panel") {
            if p.contains('?') {
                std::thread::sleep(Duration::from_millis(400));
            }
            return page(200, "<title>Panel</title><p>the panel</p>");
        }
        page(404, "<title>404 Not Found</title>")
    });
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "panel\nx\n").unwrap();
    let start = Instant::now();
    let (code, out) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--params", "-t", "1", "--max-time", "3"]);
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}\n{out}", start.elapsed());
    assert_eq!(code, 2, "{out}");
}

#[test]
fn numbers_out_of_range_are_errors_not_crashes() {
    let base = serve(|_| page(404, "no"));
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "a\n").unwrap();
    for extra in [
        ["--rate", "1e-300"],
        ["--max-time", "18446744073709551615"],
        ["--timeout", "18446744073709551615"],
        ["--threads", "18446744073709551615"],
        ["--threads", "0"],
    ] {
        let (code, out) = run(d.path(), &[&["-u", &format!("{base}/TALLY"), "-w", "w.txt"][..], &extra[..]].concat());
        assert!(!out.contains("panicked"), "{extra:?}: {code} {out}");
    }
}

/// A not-found page that names the word the way `show` writes it.
fn naming(show: fn(&str) -> String) -> String {
    serve(move |p| match p {
        "/panel" => page(200, "<title>Panel</title>"),
        "/shop.php" => page(200, "<title>Shop</title><p>things to buy</p>"),
        p => page(200, format!("<title>No page {}</title>", show(&p[1..]))),
    })
}

fn decoded(p: &str) -> String {
    let (mut out, b, mut i) = (vec![], p.as_bytes(), 0);
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&p[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn a_not_found_page_that_leaves_out_the_last_slash() {
    let base = naming(|w| w.trim_end_matches('/').to_string());
    exact(&format!("{base}/TALLY"), &["admin/", "backup/", "test", "panel"], &["panel"]);
}

#[test]
fn a_not_found_page_that_leaves_out_the_extension() {
    let base = naming(|w| w.rsplit_once('.').map_or(w, |(s, _)| s).to_string());
    exact(&format!("{base}/TALLY"), &["index.php", "config.php", "test", "panel"], &["panel"]);
}

#[test]
fn old_copy_names_shown_decoded_are_not_finds() {
    let base = naming(decoded);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "shop.php\nx\n").unwrap();
    let (code, out) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--backups", "--silent"]);
    let hits: Vec<&str> = out.lines().filter(|l| l.starts_with("http")).collect();
    assert_eq!((code, hits), (0, vec![format!("{base}/shop.php").as_str()]), "{out}");
}

#[test]
fn names_the_site_never_answers_do_not_stop_the_others() {
    // a server that drops every request for .sql names, and the list starts with one
    let base = serve(|p| match p {
        "/panel" => page(200, "<title>Panel</title>"),
        p if p.ends_with(".sql") => None,
        _ => page(404, "<title>404 Not Found</title>"),
    });
    let r = scan(&format!("{base}/TALLY"), &["dump.sql", "admin", "panel", "x"], Options { retries: 1, ..Options::default() });
    assert_eq!((r.pending(), r.tally().found, r.stopped.clone()), (vec![0], 1, None), "{:?}", r.tally());
}

#[test]
fn a_stopped_scan_does_not_sit_out_the_delay() {
    let base = serve(|_| page(404, "no"));
    let start = Instant::now();
    let opts = Options {
        delay: Some((Duration::from_secs(20), Duration::from_secs(20))),
        deadline: Some(start + Duration::from_secs(1)),
        ..Options::default()
    };
    let r = scan(&format!("{base}/TALLY"), &["a", "b"], opts);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(r.pending().len(), 2);
}

#[test]
fn names_already_sent_are_not_saved_for_the_resume() {
    use fuzztally::run::{Follow, Job, JobKind, Start, run};
    let base = serve(|p| match p {
        "/panel" => page(200, "<title>Panel</title>"),
        "/sick" => page(429, "wait"),
        _ => page(404, "no"),
    });
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("w.txt");
    std::fs::write(&p, "panel\nx\nsick\n").unwrap();
    let url = format!("{base}/TALLY");
    let plan = prepare(&Args::parse_from(["fuzztally", "-u", &url, "-w", p.to_str().unwrap()])).unwrap();
    // the wordlist sends /panel, then the scan stops; a page had named /panel and /other
    let job = Job { kind: JobKind::Crawl, url: url.clone(), depth: 1, words: Some(vec!["panel".into(), "other".into()]), only: None };
    let start = Start { jobs: vec![Job::folder(url, 0), job], done: vec![], asked: vec![] };
    let opts = Options { concurrency: 1, max_refused: 1, ..Options::default() };
    let r = run(&plan, &opts, &Default::default(), None, false, &Follow::default(), start, &mut |_| {}).unwrap();
    assert_eq!(r.not_scanned.len(), 1);
    assert_eq!(r.not_scanned[0].words.as_deref(), Some(&["other".to_string()][..]), "asked again after --resume");
}

#[test]
fn two_kinds_of_not_found_page_that_take_turns() {
    for round in 0..15 {
        let n = std::sync::atomic::AtomicU64::new(round);
        let base = serve(move |p| {
            // two servers behind one address, picked at random
            let k = n
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                .wrapping_mul(0x9e3779b97f4a7c15)
                .rotate_left(23)
                .wrapping_mul(0xbf58476d1ce4e5b9)
                >> 63;
            if p == "/panel" {
                page(200, "<title>Panel</title>")
            } else if k == 0 {
                page(404, "<title>404 Not Found</title><hr>nginx")
            } else {
                page(404, "<title>Error</title><p>this page does not exist, sorry about that</p>")
            }
        });
        exact(&format!("{base}/TALLY"), WORDS, &["panel"]);
    }
}

#[test]
fn a_block_page_that_passes_soon_after_the_start_hides_nothing() {
    // requests 1 to 3 learn the 404 page; 4 to 10 get a passing block page: the lessons for
    // .php names, and the first four words
    let n = std::sync::atomic::AtomicU32::new(0);
    let base = serve(move |p| match (n.fetch_add(1, std::sync::atomic::Ordering::SeqCst), p) {
        (3..=9, _) => page(200, "<title>Access denied</title>"),
        (_, "/panel") => page(200, "<title>Panel</title>"),
        _ => page(404, "<title>404 Not Found</title>"),
    });
    let r = scan(&format!("{base}/TALLY"), &["a", "b.php", "panel", "c", "d", "e"], Options { concurrency: 1, ..Options::default() });
    let panel = &r.results[2];
    assert!(r.found().any(|(w, _)| w.words == ["panel"]) || r.pending().contains(&2), "{:?} {:?}", panel.outcome, r.tally());
}

/// One layout with a long menu around every page, always with the same title and status 200.
fn layout(inner: &str) -> Answer {
    let menu: String = (0..900).map(|i| format!("<li><a href=\"/shop/item-{}\">Things to buy</a></li>\n", i % 7)).collect();
    page(200, format!("<title>The shop</title>\n<ul>{menu}</ul>\n<main>{inner}</main>"))
}

#[test]
fn a_small_page_in_a_large_layout_is_found() {
    let base = serve(|p| match p {
        "/admin" => layout(&"Orders waiting for a parcel. ".repeat(5)),
        "/old" => layout(&"Prices of the last season, kept for the books. ".repeat(12)),
        "/panel" => layout("Three parcels."),
        _ => layout("Sorry, there is no such page."),
    });
    exact(&format!("{base}/TALLY"), WORDS, &["admin", "old", "panel"]);
}

#[test]
fn a_remark_on_a_404_page_is_not_a_find() {
    // on a site that answers 200 for everything this could be a page of its own; a 404 settles it
    let base = serve(|p| {
        let remark = if p == "/login" { " Did you mean <a href=\"/log\">log</a>?" } else { "" };
        layout(&format!("Sorry, there is no such page.{remark}")).map(|(_, h, b)| (404, h, b))
    });
    exact(&format!("{base}/TALLY"), WORDS, &[]);
}

#[test]
fn a_large_not_found_page_that_varies_is_not_a_find() {
    // another customer's letter each time, now and then one of the same length
    let n = std::sync::atomic::AtomicUsize::new(0);
    let base = serve(move |p| {
        let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if p == "/panel" {
            return page(200, "<title>Panel</title>");
        }
        layout(&format!("Sorry, there is no such page. {}", "They sent it the same day. ".repeat([3, 7, 1, 9, 5, 3, 12][k % 7])))
    });
    exact(&format!("{base}/TALLY"), WORDS, &["panel"]);
}

/// A site whose requests `from` to `until` get a page that says "blocked".
fn blocked(from: usize, until: usize, ends_after: Duration) -> String {
    let n = std::sync::atomic::AtomicUsize::new(0);
    let since = std::sync::Mutex::new(None);
    serve(move |p| {
        let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if (from..until).contains(&k) {
            let start = *since.lock().unwrap().get_or_insert_with(std::time::Instant::now);
            if start.elapsed() < ends_after {
                return page(200, "<title>Access denied</title>Your request was blocked.");
            }
        }
        if p == "/admin" || p == "/old" { page(200, format!("<title>{p}</title>The page {p} itself.")) } else { page(404, "Not here.") }
    })
}

const LONG: Duration = Duration::from_secs(600);

#[test]
fn a_block_page_up_during_learning_and_then_gone_hides_nothing() {
    // the first replies are blocked, by count
    exact(&format!("{}/TALLY", blocked(0, 5, LONG)), WORDS, &["admin", "old"]);
}

#[test]
fn a_block_page_that_starts_during_learning_and_ends_later_hides_nothing() {
    // every word meets the block page, which the learning has met too
    exact(&format!("{}/TALLY", blocked(4, usize::MAX, Duration::from_millis(600))), WORDS, &["admin", "old"]);
}

#[test]
fn a_block_page_that_starts_during_learning_and_stays_is_named() {
    let r = scan(&format!("{}/TALLY", blocked(4, usize::MAX, LONG)), WORDS, Options::default());
    assert_eq!(r.found().count(), 0);
    assert!(r.warnings.iter().any(|w| w.contains("real pages are missing")), "{:?}", r.warnings);
}

#[test]
fn a_hit_whose_comparison_got_no_answer_is_checked_again() {
    // "found" is also a word of the not-found page, which only a random word's reply can show
    let left = std::sync::atomic::AtomicUsize::new(usize::MAX);
    let base = serve(move |p| {
        use std::sync::atomic::Ordering::SeqCst;
        if p == "/found" {
            let _ = left.compare_exchange(usize::MAX, 2, SeqCst, SeqCst);
        } else if (1..=2).contains(&left.load(SeqCst)) {
            left.fetch_sub(1, SeqCst);
            return None;
        }
        page(404, "<title>Not Found</title>The page was not found.")
    });
    let r = scan(&format!("{base}/TALLY"), &["found"], Options { retries: 1, ..Options::default() });
    assert_eq!((r.found().count(), r.pending().len()), (0, 0), "{:?}", r.tally());
}

#[test]
fn a_hit_never_compared_with_a_random_word_is_not_called_confirmed() {
    // the random word for a short word has 10 letters, and those never get an answer here
    let base = serve(|p| match p {
        "/admin" => page(200, "<title>Admin</title>"),
        _ if p.len() == 11 => None,
        _ => page(404, "Not here."),
    });
    let r = scan(&format!("{base}/TALLY"), &["admin", "login"], Options { retries: 1, ..Options::default() });
    let hits: Vec<_> = r.found().collect();
    assert_eq!((hits.len(), r.pending().len()), (1, 0), "{:?}", r.tally());
    assert!(!hits[0].1.confirmed);
}
