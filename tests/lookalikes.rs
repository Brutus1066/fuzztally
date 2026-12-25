//! Sites whose not-found answer is easy to mistake for a page, or a page for it. Each test
//! runs the real binary against a small server of its own with a known truth.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Status, body, extra header lines (each ending in \r\n).
type Answer = (u16, String, String);

/// `site` gets the request target and the number of the request, counted from 1.
fn serve(site: impl Fn(&str, usize) -> Answer + Send + Sync + 'static) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (site, count) = (Arc::new(site), Arc::new(AtomicUsize::new(0)));
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (site, count) = (site.clone(), count.clone());
            thread::spawn(move || {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let target = text.split(' ').nth(1).unwrap_or("/");
                let (status, body, extra) = site(target, count.fetch_add(1, Ordering::SeqCst) + 1);
                let _ = write!(
                    s,
                    "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    port
}

/// The words found (what follows the last fixed `/` of the URL), the exit code and what was
/// written to standard error.
fn scan(port: u16, path: &str, words: &[&str], args: &[&str]) -> (Vec<String>, i32, String) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), words.join("\n")).unwrap();
    let base = format!("http://127.0.0.1:{port}{path}");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(d.path())
        .args(["-u", &format!("{base}TALLY"), "-w", "w.txt", "--silent"])
        .args(args)
        .output()
        .unwrap();
    let mut found: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.replacen(&base, "", 1)).collect();
    found.sort();
    (found, out.status.code().unwrap(), String::from_utf8_lossy(&out.stderr).into_owned())
}

const WORDS: &[&str] = &["about", "admin", "Admin", "old-site", "README", "my%20file.txt", "api/users", "real", "the", "page"];

fn missing() -> Answer {
    (404, "<title>Not Found</title>nothing here".into(), String::new())
}

#[test]
fn a_real_page_under_a_large_menu_is_not_taken_for_the_not_found_page() {
    let menu: String = (0..150).map(|i| format!("<a href=/c/{i}>category {}</a>\n", (b'a' + (i % 26) as u8) as char)).collect();
    let port = serve(move |t, _| {
        let text = if t == "/real" { "Opening hours and how to find us" } else { "Sorry, this does not exist" };
        (200, format!("<title>My shop</title>{menu}<main>{text}</main>"), String::new())
    });
    assert_eq!(scan(port, "/", WORDS, &[]).0, ["real"]);
}

#[test]
fn a_login_redirect_with_the_path_encoded_is_learned() {
    let port = serve(|t, _| match t {
        "/real" => (200, "<title>Real</title>".into(), String::new()),
        t => (302, String::new(), format!("Location: /login?ReturnUrl={}\r\n", t.replace('/', "%2F"))),
    });
    let (found, code, err) = scan(port, "/", WORDS, &[]);
    assert_eq!((found, code), (vec!["real".to_string()], 0), "{err}");
}

#[test]
fn a_page_that_shows_the_word_in_another_way_is_still_the_not_found_page() {
    let decode = |t: &str| t[1..].replace("%20", " ");
    let ways: [fn(&str) -> String; 4] = [str::to_uppercase, str::to_lowercase, str::to_string, |w| w.replace(['-', '.', '/'], " ")];
    for (i, way) in ways.into_iter().enumerate() {
        let port = serve(move |t, _| match t {
            "/real" => (200, "<title>Real</title>".into(), String::new()),
            t => (200, format!("<title>{} is missing</title>", way(&decode(t))), String::new()),
        });
        let (found, code, err) = scan(port, "/", WORDS, &[]);
        assert_eq!((found, code), (vec!["real".to_string()], 0), "way {i}: {err}");
    }
}

#[test]
fn an_unknown_number_is_compared_with_unknown_numbers() {
    let port = serve(|t, _| match t.rsplit('/').next().unwrap().parse::<u32>() {
        Ok(7) => (200, "<title>Ann</title>".into(), String::new()),
        Ok(_) => (404, "no such user".into(), String::new()),
        Err(_) => (400, "the id must be a number".into(), String::new()),
    });
    let words: Vec<String> = (1..40).map(|n| n.to_string()).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    assert_eq!(scan(port, "/user/", &words, &[]).0, ["7"]);
}

#[test]
fn encoded_words_are_compared_with_encoded_random_words() {
    let port = serve(|t, _| {
        let hex = &t[1..];
        if hex.len() % 2 == 1 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return (400, "not hex".into(), String::new());
        }
        if hex == "7265616c" { (200, "<title>Real</title>".into(), String::new()) } else { missing() }
    });
    assert_eq!(scan(port, "/", WORDS, &["--encode", "hex"]).0, ["7265616c"]);
}

#[test]
fn long_extensions_and_queries_belong_to_the_shape_of_a_word() {
    let port = serve(|t, _| match t.split('?').next().unwrap() {
        "/web.xml" => (200, "<title>Real</title>".into(), String::new()),
        p if p.ends_with(".config") || p.ends_with(".sqlite") => (403, "this type is not served".into(), String::new()),
        p if p.ends_with(".php") => (404, "File not found.".into(), String::new()),
        _ => missing(),
    });
    let words = ["about", "web.xml", "web.config", "data.sqlite", "index.php?id=1"];
    assert_eq!(scan(port, "/", &words, &[]).0, ["web.xml"]);
}

#[test]
fn a_site_that_only_moves_every_address_is_named() {
    let port = serve(|t, _| (301, String::new(), format!("Location: https://site.test{t}\r\n")));
    let (found, _, err) = scan(port, "/", WORDS, &[]);
    assert!(found.is_empty() && err.contains("scan https://site.test instead"), "{err}");
    let port = serve(|t, _| match t {
        t if !t.ends_with('/') => (308, String::new(), format!("Location: {t}/\r\n")),
        "/real/" => (200, "<title>Real</title>".into(), String::new()),
        _ => missing(),
    });
    let (found, _, err) = scan(port, "/", &["real", "about"], &[]);
    assert!(found.is_empty() && err.contains("--follow-redirects"), "{err}");
    assert_eq!(scan(port, "/", &["real", "about"], &["-r"]).0, ["real"]);
}

/// `debug` makes the page fail; `n` is how many names a request may have.
fn params(site: impl Fn(&str, usize) -> Answer + Send + Sync + 'static, word: &str) -> String {
    let port = serve(site);
    let d = tempfile::tempdir().unwrap();
    let names: String = (0..40).map(|i| format!("name{i}\n")).chain(["debug\n".into()]).collect();
    std::fs::write(d.path().join("n.txt"), names).unwrap();
    std::fs::write(d.path().join("w.txt"), format!("{word}\nabout")).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .current_dir(d.path())
        .args(["-u", &format!("http://127.0.0.1:{port}/TALLY"), "-w", "w.txt", "--jsonl", "--params", "n.txt", "-o", "o.json"])
        .output()
        .unwrap();
    let report = std::fs::read_to_string(d.path().join("o.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&report).unwrap();
    let found = doc["results"][0]["found_params"][0]["name"].as_str().unwrap_or("nothing").to_string();
    if found == "debug" { found } else { format!("{found}: {}", String::from_utf8_lossy(&out.stderr)) }
}

fn item(t: &str, most: usize, strict: bool) -> Answer {
    let query = t.split_once('?').map_or("", |(_, q)| q);
    let names: Vec<&str> = query.split('&').filter(|p| !p.is_empty()).map(|p| p.split('=').next().unwrap()).collect();
    if names.len() > most || (strict && names.iter().any(|n| *n != "debug")) {
        return (400, "bad request".into(), String::new());
    }
    if names.contains(&"debug") { (500, "trace".into(), String::new()) } else { (200, "<title>Item</title>an item".into(), String::new()) }
}

#[test]
fn parameters_of_a_page_that_refuses_many_or_unknown_names() {
    let site = |most, strict| move |t: &str, _| if t.starts_with("/item") { item(t, most, strict) } else { missing() };
    assert_eq!(params(site(10, false), "item"), "debug");
    assert_eq!(params(site(100, true), "item"), "debug");
}

#[test]
fn parameters_of_a_page_that_needs_its_query() {
    let found = params(|t, _| if t.starts_with("/item?id=5") { item(t, 100, false) } else { missing() }, "item?id=5");
    assert_eq!(found, "debug");
}
