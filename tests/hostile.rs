//! Pages made to do harm, and names that must not go missing without a word, through the
//! real binary.
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

/// Answers each path in `pages` with its bytes, everything else with a 404. The paths asked
/// for are kept.
fn serve(pages: Vec<(&'static str, &'static str, Vec<u8>)>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let (pages, seen) = (std::sync::Arc::new(pages), asked.clone());
    std::thread::spawn(move || {
        for c in l.incoming() {
            let (pages, seen) = (pages.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut c = c.unwrap();
                let mut b = [0; 4096];
                let n = c.read(&mut b).unwrap_or(0);
                let head = String::from_utf8_lossy(&b[..n]).into_owned();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                let page = pages.iter().find(|(p, ..)| *p == path);
                let (status, kind, body) = page.map_or(("404 Not Found", "text/plain", &b"no such page"[..]), |(_, k, b)| ("200 OK", k, b));
                seen.lock().unwrap().push(path);
                let _ =
                    write!(c, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = c.write_all(body);
            });
        }
    });
    (base, asked)
}

fn run(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
}

/// One page of nested lists must not end the program and take every other hit with it.
#[test]
fn a_page_of_nested_lists() {
    let bomb = format!("openapi: 3.0.0\npaths:\n  {}x\n", "- ".repeat(400_000)).into_bytes();
    let (base, _) = serve(vec![("/bomb", "text/plain", bomb), ("/admin", "text/plain", b"the real page".to_vec())]);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "admin\nbomb\nother\n").unwrap();
    let (code, text) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("/admin") && text.contains("/bomb"), "{text}");
}

/// Only 4 MB of a file are read. The names behind that are not known, and that is said.
#[test]
fn a_leftover_file_that_is_too_large_is_said_to_be() {
    let mut b = b"DIRC\0\0\0\x02".to_vec();
    b.extend(60_000u32.to_be_bytes());
    for i in 0..60_000 {
        b.extend([0; 61]);
        b.push(8);
        b.extend(format!("f{i:05}.x\0\0").bytes());
    }
    let (base, _) = serve(vec![("/.git/index", "application/octet-stream", b)]);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "other\n").unwrap();
    let (_, text) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--leftovers", "--crawl-max", "20"]);
    assert!(text.contains(".git/index is larger than 4 MB"), "{text}");
}

#[test]
fn lines_of_a_url_list_that_are_no_address_are_counted() {
    let (base, _) = serve(vec![]);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "other\n").unwrap();
    std::fs::write(d.path().join("urls.txt"), "/a\nhttps://h.test:99999/b\nhttp://[::1/c\n").unwrap();
    let (_, text) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--url-list", "urls.txt"]);
    assert!(text.contains("--url-list: 2 lines are no web address and left out"), "{text}");
}

/// Older lists are not UTF-8. Such a word is not sent as written, and that is said.
#[test]
fn words_that_are_not_utf_8_are_named() {
    let (base, asked) = serve(vec![]);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), b"caf\xe9\ncaf\xe8\nother\n").unwrap();
    let (_, text) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt"]);
    println!("asked: {:?}", asked.lock().unwrap().iter().filter(|p| p.contains("caf")).collect::<Vec<_>>());
    assert!(text.contains("not UTF-8"), "{text}");
}

/// The URL parser cuts a space off the end, so `admin ` was asked for as `admin`.
#[test]
fn a_word_that_ends_with_a_space_is_sent_as_written() {
    let (base, asked) = serve(vec![("/admin", "text/plain", b"the real page".to_vec())]);
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "admin \nother\n").unwrap();
    let (_, text) = run(d.path(), &["-u", &format!("{base}/TALLY"), "-w", "w.txt", "--raw-path"]);
    let asked = asked.lock().unwrap();
    assert!(asked.iter().any(|p| p == "/admin%20") && !asked.iter().any(|p| p == "/admin"), "{asked:?} {text}");
}
