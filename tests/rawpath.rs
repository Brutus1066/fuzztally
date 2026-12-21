//! `--raw-path`: words the URL parser would change reach the server as written. The server
//! here records every request line, so the test sees what really went over the wire.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use tempfile::tempdir;

/// Answers 200 only for the exact request lines in `real`; 404 for everything else.
fn server(real: &'static [&'static str]) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let log = log.clone();
            thread::spawn(move || {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or("").to_string();
                let target = line.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(target.clone());
                let (status, body) = if real.contains(&target.as_str()) {
                    ("200 OK", "the real page: it holds secret things for the admin.")
                } else {
                    ("404 Not Found", "nothing here")
                };
                let _ = write!(
                    c,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (port, seen)
}

fn run(args: &[&str], dir: &std::path::Path) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

const WORDS: &str = "../secret\n%2e%2e/secret\nplain\nnope\nelsewhere\nconfig\nlogin\nbackup\nold\ndev\n";

#[test]
fn without_the_flag_such_words_are_not_sent_and_say_so() {
    let (port, seen) = server(&["/files/../secret", "/files/%2e%2e/secret"]);
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), WORDS).unwrap();
    let url = format!("http://127.0.0.1:{port}/files/TALLY");
    let (_, out, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--jsonl"], dir.path());
    assert!(!out.contains("secret"), "{out}");
    assert!(err.contains("not sent"), "{err}");
    assert!(!seen.lock().unwrap().iter().any(|t| t.contains("..")), "{:?}", seen.lock().unwrap());
}

#[test]
fn with_the_flag_they_arrive_as_written_and_are_found() {
    let (port, seen) = server(&["/files/../secret", "/files/%2e%2e/secret"]);
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), WORDS).unwrap();
    let url = format!("http://127.0.0.1:{port}/files/TALLY");
    let (code, out, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--jsonl", "--raw-path"], dir.path());
    assert!(err.contains("--raw-path") && err.contains("sent exactly as written"), "{err}");
    assert!(out.contains("/files/../secret"), "{out}");
    assert!(out.contains("/files/%2e%2e/secret"), "{out}");
    assert!(!out.contains("plain"), "{out}");
    assert_ne!(code, 1, "{err}");
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|t| t == "/files/../secret"), "{seen:?}");
    assert!(seen.iter().any(|t| t == "/files/%2e%2e/secret"), "{seen:?}");
    // nothing was rewritten on the way
    assert!(!seen.iter().any(|t| t == "/secret"), "{seen:?}");
}

#[test]
fn a_proxy_cannot_be_combined_with_it() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), "a\n").unwrap();
    let (code, _, err) = run(&["-u", "http://127.0.0.1:9/TALLY", "-w", "w.txt", "--raw-path", "-x", "http://127.0.0.1:8"], dir.path());
    assert_ne!(code, 0);
    assert!(err.contains("--raw-path"), "{err}");
}

/// The same over HTTPS with a certificate nobody trusts, so `--insecure` is needed and the
/// TLS path of the sender is the one under test.
#[test]
fn it_works_over_tls_too() {
    let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let cert = ck.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    );
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hit = Arc::new(AtomicBool::new(false));
    let flag = hit.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut tcp) = conn else { continue };
            let cfg = cfg.clone();
            let flag = flag.clone();
            thread::spawn(move || {
                let Ok(mut sc) = rustls::ServerConnection::new(cfg) else { return };
                let mut tls = rustls::Stream::new(&mut sc, &mut tcp);
                let mut buf = vec![0u8; 8192];
                let n = tls.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let ok = text.starts_with("GET /files/../secret HTTP/1.1");
                if ok {
                    flag.store(true, Ordering::SeqCst);
                }
                let body = if ok { "the real page: secret admin things." } else { "nothing here" };
                let status = if ok { "200 OK" } else { "404 Not Found" };
                let _ = write!(
                    tls,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.flush();
                sc.send_close_notify();
                let _ = sc.complete_io(&mut tcp);
            });
        }
    });
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("w.txt"), WORDS).unwrap();
    let url = format!("https://127.0.0.1:{port}/files/TALLY");
    let (_, out, err) = run(&["-u", &url, "-w", "w.txt", "-q", "--jsonl", "--raw-path", "-k"], dir.path());
    assert!(hit.load(Ordering::SeqCst), "{out}\n{err}");
    assert!(out.contains("/files/../secret"), "{out}\n{err}");
    // and without -k the certificate is refused, never silently accepted
    let (_, out2, _) = run(&["-u", &url, "-w", "w.txt", "-q", "--jsonl", "--raw-path"], dir.path());
    assert!(!out2.contains("secret"), "{out2}");
}
