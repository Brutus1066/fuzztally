//! A not-found page that shows the word back, where the word is also ordinary text of
//! that page ("There is no page called X on this server."), must not turn that word into
//! a hit.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

fn start(page: fn(&str) -> Option<String>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut s = stream;
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                loop {
                    head.clear();
                    while !head.ends_with(b"\r\n\r\n") {
                        if s.read(&mut byte).map_or(true, |n| n == 0) {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
                    let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                    let body = page(&path).unwrap_or_else(|| format!("<title>Welcome</title><p>There is no page called {path} on this server.</p>"));
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    if s.write_all(reply.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

fn found(port: u16, words: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), words).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(dir.path())
        .args(["-u", &format!("http://127.0.0.1:{port}/TALLY"), "-w", "w.txt", "-o", "out.json", "-q"])
        .output()
        .unwrap();
    let text = std::fs::read_to_string(dir.path().join("out.json"))
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut hits: Vec<String> = doc["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string())
        .collect();
    hits.sort();
    hits
}

const WORDS: &str = "admin\nwww\nmail\nshop\nblog\npage\nserver\ncalled\ntitle\nthis\nis\nno\nwelcome\nthere\non\np\n";

#[test]
fn words_that_are_also_page_text_are_not_hits() {
    let port = start(|p| (p == "admin").then(|| "<title>Admin panel</title><form>sign in to manage the estate</form>".into()));
    assert_eq!(found(port, WORDS), vec!["admin"]);
}

#[test]
fn a_real_page_that_also_shows_the_word_is_still_found() {
    // the real page uses the same words as the not-found page, and shows its own name
    let port = start(|p| {
        (p == "server").then(|| "<title>Welcome</title><p>The server page: status of this server, all green.</p>".into())
    });
    assert_eq!(found(port, WORDS), vec!["server"]);
}

#[test]
fn a_page_that_shows_the_word_in_capitals() {
    let port = start(|p| {
        if p == "admin" {
            return Some("<title>Admin panel</title><form>sign in to manage the estate</form>".into());
        }
        Some(format!("<title>Welcome</title><p>THERE IS NO PAGE CALLED {} ON THIS SERVER.</p>", p.to_uppercase()))
    });
    assert_eq!(found(port, WORDS), vec!["admin"]);
}
