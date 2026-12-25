//! The title of a page is shown as the page sent it, also when it holds the word that was
//! tried or a number, and still counts as the same title when only those differ.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Two folders with a listing whose title holds the path and a clock, an application with
/// its version in the title, and a not-found page that shows the path.
fn serve() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        static CLOCK: AtomicU64 = AtomicU64::new(100);
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = [0u8; 4096];
            let mut head = String::new();
            while !head.contains("\r\n\r\n") {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.push_str(&String::from_utf8_lossy(&buf[..n])),
                }
            }
            let path = head.split(' ').nth(1).unwrap_or("/").to_string();
            let (status, title, text) = match path.as_str() {
                "/w" => (200, format!("Index of {path} at {}", CLOCK.fetch_add(1, Ordering::Relaxed)), "listing of three files"),
                "/title" => (200, "The title page".into(), "about titles, nothing else"),
                "/pma" => (200, "phpMyAdmin 5.2.1".into(), "please sign in to the database"),
                _ => (404, format!("No {path}"), "there is nothing here"),
            };
            let body = format!("<html><title>{title}</title><p>{text}</p></html>");
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

#[test]
fn titles_are_shown_as_sent() {
    let base = serve();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "w\ntitle\npma\nnone\nother\n").unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
            .current_dir(d.path())
            .args(["-u", &format!("{base}/TALLY"), "-w", "w.txt"])
            .args(args)
            .output()
            .unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    };
    let (code, text) = run(&["-o", "a.json", "--explain"]);
    assert_eq!(code, Some(0), "{text}");
    for want in ["\"Index of /w at 1", "\"The title page\"", "\"phpMyAdmin 5.2.1\"", "title \"No [word]\""] {
        assert!(text.contains(want), "{want} not in {text}");
    }
    assert!(!text.contains('\0'), "{text}");
    // the clock in the title has moved on: still the same page
    let (code, text) = run(&["--compare", "a.json"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("0 new, 0 changed, 0 gone, 0 unknown"), "{text}");
    // filters see the real title
    let (_, text) = run(&["--match", "title = 'phpMyAdmin 5.2.1' or title ~ '^Index of /w at'", "-o", "f.json"]);
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("f.json")).unwrap()).unwrap();
    assert_eq!(doc["results"].as_array().unwrap().len(), 2, "{text}");
}
