//! `--vhost` against a local server that knows two hidden names and answers every other
//! name with the same default site.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

/// (TLS server name, Host header) of every request.
type Seen = Arc<Mutex<Vec<(Option<String>, String)>>>;

#[derive(Clone, Copy, PartialEq)]
enum Routes {
    ByHost,
    /// Like a TLS front that picks the site from the server name and ignores Host.
    BySni,
}

struct Server {
    port: u16,
    seen: Seen,
}

fn page(name: &str) -> String {
    match name {
        "admin.site.test" => "<title>Admin panel</title><form>sign in here to manage the whole estate</form>".into(),
        "dev.site.test" => "<title>Development</title><p>build 991, do not share this address with anyone</p>".into(),
        // the default site repeats the name it was asked for
        _ => format!("<title>Welcome</title><p>There is no site called {name} on this server.</p>"),
    }
}

fn answer(mut s: impl Read + Write, sni: Option<String>, routes: Routes, seen: &Seen) {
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
        let text = String::from_utf8_lossy(&head).into_owned();
        let host = text
            .lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.trim()))
            .unwrap_or("");
        let host = host.split(':').next().unwrap().to_string();
        seen.lock().unwrap().push((sni.clone(), host.clone()));
        let body = match routes {
            Routes::ByHost => page(&host),
            Routes::BySni => page(sni.as_deref().unwrap_or("")),
        };
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if s.write_all(reply.as_bytes()).and_then(|()| s.flush()).is_err() {
            return;
        }
    }
}

fn start(tls: bool, routes: Routes) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let config = tls.then(|| {
        let ck = rcgen::generate_simple_self_signed(vec!["*.site.test".to_string()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![ck.cert.der().clone()], key)
            .unwrap();
        Arc::new(config)
    });
    let log = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (log, config) = (log.clone(), config.clone());
            thread::spawn(move || match config {
                None => answer(stream, None, routes, &log),
                Some(config) => {
                    let mut stream = stream;
                    let mut conn = rustls::ServerConnection::new(config).unwrap();
                    while conn.is_handshaking() {
                        if conn.complete_io(&mut stream).is_err() {
                            return;
                        }
                    }
                    let sni = conn.server_name().map(str::to_string);
                    answer(rustls::StreamOwned::new(conn, stream), sni, routes, &log);
                }
            });
        }
    });
    Server { port, seen }
}

const WORDS: &str = "www\nmail\nadmin\nftp\nshop\nDEV\nbeta\nbad word\napi/v2\nadmin\nblog\nold\ncdn\nvpn\nm\n";

fn scan(server: &Server, scheme: &str, extra: &[&str]) -> (i32, Vec<String>, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("names.txt"), WORDS).unwrap();
    let url = format!("{scheme}://127.0.0.1:{}/", server.port);
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(dir.path())
        .args(["-u", &url, "--vhost", "site.test", "-w", "names.txt", "-o", "out.json"])
        .args(extra)
        .output()
        .unwrap();
    let found = std::fs::read_to_string(dir.path().join("out.json")).map_or(vec![], |text| {
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut urls: Vec<String> =
            doc["results"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap().to_string()).collect();
        urls.sort();
        urls
    });
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap(), found, text)
}

fn hidden(scheme: &str, port: u16) -> Vec<String> {
    vec![format!("{scheme}://admin.site.test:{port}/"), format!("{scheme}://dev.site.test:{port}/")]
}

#[test]
fn finds_exactly_the_hidden_names_behind_a_default_site() {
    let s = start(false, Routes::ByHost);
    let (code, found, text) = scan(&s, "http", &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(found, hidden("http", s.port), "{text}");
    assert!(text.contains("2 words cannot be part of a host name"), "{text}");
    // nothing outside the domain was ever asked for
    assert!(s.seen.lock().unwrap().iter().all(|(_, host)| host.ends_with(".site.test")));
}

#[test]
fn over_https_the_name_is_also_the_tls_server_name() {
    let s = start(true, Routes::ByHost);
    let (code, found, text) = scan(&s, "https", &["-k"]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(found, hidden("https", s.port), "{text}");
    let seen = s.seen.lock().unwrap();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|(sni, host)| sni.as_deref() == Some(host.as_str())), "{seen:?}");
}

#[test]
fn finds_sites_chosen_by_the_server_name_alone() {
    let s = start(true, Routes::BySni);
    let (code, found, text) = scan(&s, "https", &["-k"]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(found, hidden("https", s.port), "{text}");
}

#[test]
fn a_certificate_nobody_trusts_is_an_error_not_an_empty_result() {
    let s = start(true, Routes::ByHost);
    let (code, found, text) = scan(&s, "https", &["--retries", "0"]);
    assert_ne!(code, 0, "{text}");
    assert!(found.is_empty());
}

#[test]
fn options_that_would_send_requests_elsewhere_are_refused() {
    let s = start(false, Routes::ByHost);
    // --raw-path does its own DNS lookup and --params builds its own requests: neither would reach
    // the server named by -u under the virtual host's name
    for extra in [["-e", "php"], ["--proxy", "http://127.0.0.1:9"], ["--replay-proxy", "http://127.0.0.1:9"], ["--raw-path", "--raw-path"], ["--params", "--params"]] {
        let (code, _, text) = scan(&s, "http", &extra);
        assert_ne!(code, 0, "{text}");
        assert!(text.contains("cannot be used with"), "{text}");
    }
    let (code, _, text) = scan(&s, "http", &["-H", "Host: other.test"]);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("sets the Host header itself"), "{text}");
    assert!(s.seen.lock().unwrap().is_empty());
}

#[test]
fn a_word_that_is_part_of_the_domain_is_not_a_site() {
    // the default site repeats the host it was asked for, so `test` appears twice in its
    // page for `test.site.test`; cutting the word out of both places must not look like a
    // find. (A word that is also ordinary text of the page, such as `site` in "There is no
    // site called ...", is a separate problem of word stripping, in every kind of scan.)
    let s = start(false, Routes::ByHost);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("names.txt"), "admin\nsite\ntest\nwww\nmail\nshop\nblog\ndev\nold\ncdn\nvpn\napi\nm\nftp\nsite-test\n").unwrap();
    let url = format!("http://127.0.0.1:{}/", s.port);
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(dir.path())
        .args(["-u", &url, "--vhost", "site.test", "-w", "names.txt", "-o", "out.json", "-q"])
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("out.json")).unwrap()).unwrap();
    let mut urls: Vec<String> = doc["results"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap().to_string()).collect();
    urls.sort();
    assert_eq!(urls, hidden("http", s.port), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
