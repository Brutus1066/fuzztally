//! The 0.6 features, run through the real binary against the test server: --crawl, the
//! facts on each hit, --brief, --options, header filters and the MCP server.
mod support;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use support::*;
use tempfile::tempdir;

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn wordlist(dir: &Path, words: &[&str]) -> String {
    let p = dir.join("w.txt");
    std::fs::write(&p, words.join("\n")).unwrap();
    p.to_string_lossy().into_owned()
}

fn path_of(url: &str) -> String {
    let after = url.split_once("://").unwrap().1;
    after[after.find('/').unwrap()..].to_string()
}

fn results(dir: &Path, file: &str) -> Vec<serde_json::Value> {
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
    doc["results"].as_array().unwrap().clone()
}

/// The hits under /cr/.
fn cr_hits(results: &[serde_json::Value]) -> BTreeSet<String> {
    results.iter().map(|r| path_of(r["url"].as_str().unwrap())).filter(|p| p.starts_with("/cr/")).collect()
}

fn hit<'a>(results: &'a [serde_json::Value], path: &str) -> &'a serde_json::Value {
    results.iter().find(|r| path_of(r["url"].as_str().unwrap()) == path).unwrap_or_else(|| panic!("no hit {path}"))
}

/// Every real page under /cr/ that something names, and `.env` from the wordlist.
const CR: &[&str] = &[
    "/cr/",
    "/cr/.env",
    "/cr/account",
    "/cr/evil",
    "/cr/internal/debug",
    "/cr/internal/users",
    "/cr/openapi.json",
    "/cr/static/app.js",
    "/cr/static/app.js.map",
    "/cr/v2/orders/1",
    "/cr/v2/status",
];

fn expected() -> BTreeSet<String> {
    CR.iter().map(|s| s.to_string()).collect()
}

#[test]
fn crawl_finds_what_pages_scripts_maps_and_api_descriptions_name() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &[".env", "nothing", "admin"]);
    let url = s.url("/cr/TALLY");
    let (code, out, err) = run(d.path(), &["-u", &url, "-w", &w, "--crawl", "--crawl-depth", "5", "-o", "r.json"]);
    assert_eq!(code, 0, "{out}{err}");
    let r = results(d.path(), "r.json");
    assert_eq!(cr_hits(&r), expected(), "{out}{err}");
    // sign-out links are never asked for, and nothing that changes anything is sent
    assert_eq!(s.logouts(), 0);
    assert_eq!(s.unsafe_methods(), 0);
    assert!(err.contains("did not request 1 path that may sign out or delete"), "{err}");

    let tags = |p: &str| hit(&r, p)["tags"].clone();
    assert_eq!(tags("/cr/.env"), serde_json::json!(["env-file"]));
    assert_eq!(hit(&r, "/cr/.env")["priority"], "high");
    assert_eq!(tags("/cr/account"), serde_json::json!(["login-form"]));
    assert_eq!(hit(&r, "/cr/account")["tech"], serde_json::json!(["PHP", "PHP/8.3"]));
    assert_eq!(hit(&r, "/cr/account")["forms"][0]["inputs"], serde_json::json!(["email", "password"]));
    assert_eq!(tags("/cr/internal/debug"), serde_json::json!(["stack-trace"]));
    assert_eq!(tags("/cr/openapi.json"), serde_json::json!(["api-description"]));
    assert_eq!(hit(&r, "/cr/openapi.json")["api"].as_array().unwrap().len(), 4);
    assert_eq!(hit(&r, "/cr/v2/status")["found_by"], "crawl");
    assert_eq!(hit(&r, "/cr/.env")["found_by"], "wordlist");
    // secrets are named, never copied; a title cannot send escape codes to the terminal
    let file = std::fs::read_to_string(d.path().join("r.json")).unwrap();
    assert!(!file.contains("s3cretvalue") && !out.contains("s3cretvalue"));
    assert!(!out.contains('\u{1b}'), "{out:?}");
}

#[test]
fn without_crawl_only_the_wordlist_is_asked() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &[".env", "nothing"]);
    let (code, _, _) = run(d.path(), &["-u", &s.url("/cr/TALLY"), "-w", &w, "-o", "r.json"]);
    assert_eq!(code, 0);
    assert_eq!(cr_hits(&results(d.path(), "r.json")), BTreeSet::from(["/cr/.env".to_string()]));
}

#[test]
fn crawl_refuses_to_post() {
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["a"]);
    for extra in [["-X", "POST"], ["-d", "x=1"]] {
        let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:1/TALLY", "-w", &w, "--crawl", extra[0], extra[1]]);
        assert_eq!(code, 1);
        assert!(err.contains("--crawl only reads"), "{err}");
    }
}

#[test]
fn a_stopped_crawl_is_finished_by_resume() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &[".env", "nothing"]);
    let url = s.url("/cr/TALLY");
    let base = ["-u", url.as_str(), "-w", w.as_str(), "--crawl", "--crawl-depth", "5"];
    let mut first: Vec<&str> = base.to_vec();
    first.extend(["--rate", "20", "--max-time", "2s", "--jsonl"]);
    let (code, out1, err1) = run(d.path(), &first);
    assert_eq!(code, 2, "{out1}{err1}");
    let mut second: Vec<&str> = base.to_vec();
    second.extend(["--resume", "fuzztally.resume", "--jsonl"]);
    let (code, out2, err2) = run(d.path(), &second);
    assert_eq!(code, 0, "{out2}{err2}");
    let found: BTreeSet<String> = out1
        .lines()
        .chain(out2.lines())
        .map(|l| path_of(serde_json::from_str::<serde_json::Value>(l).unwrap()["url"].as_str().unwrap()))
        .filter(|p| p.starts_with("/cr/"))
        .collect();
    assert_eq!(found, expected(), "{err1}{err2}");
}

#[test]
fn brief_report_is_ranked_and_complete() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &[".env", "account", "nothing"]);
    let (code, out, err) = run(d.path(), &["-u", &s.url("/cr/TALLY"), "-w", &w, "--brief", "--options"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.lines().count(), 1, "one line of JSON and nothing else: {out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["schema"], "fuzztally.brief/1");
    assert_eq!(v["complete"], true);
    assert_eq!(v["counts"]["words"], 3);
    assert_eq!(v["findings"][0]["priority"], "high");
    assert_eq!(v["findings"][1]["tags"], serde_json::json!(["login-form"]));
    assert_eq!(v["findings"][1]["allow"], serde_json::json!(["GET", "HEAD", "OPTIONS"]));
    assert!(!out.contains("s3cretvalue"));
}

#[test]
fn header_filters() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &[".env", "account", "nothing"]);
    let url = s.url("/cr/TALLY");
    let (_, out, _) = run(d.path(), &["-u", &url, "-w", &w, "--silent", "--match", "header.x-powered-by ~ PHP"]);
    assert_eq!(out.lines().map(path_of).collect::<Vec<_>>(), vec!["/cr/account"]);
    // a header that is not there is empty
    let (_, out, _) = run(d.path(), &["-u", &url, "-w", &w, "--silent", "--match", "header.x-powered-by = \"\""]);
    assert_eq!(out.lines().map(path_of).collect::<Vec<_>>(), vec!["/cr/.env"]);
}

/// Sends each message to `fuzztally mcp` and reads one reply for each that has an id.
fn mcp(args: &[&str], messages: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fuzztally"))
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut replies = Vec::new();
    for m in messages {
        writeln!(input, "{m}").unwrap();
        if m.get("id").is_some() {
            replies.push(serde_json::from_str(&output.next().unwrap().unwrap()).unwrap());
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    replies
}

#[test]
fn mcp_scans_allowed_sites_only() {
    let s = Server::start(Config::default());
    let other = Server::start(Config::default());
    let url = s.url("/cr/TALLY");
    let call = |id: u32, args: serde_json::Value| {
        serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"scan","arguments":args}})
    };
    let meta = |v: &str| serde_json::json!({"io.modelcontextprotocol/protocolVersion":v,"io.modelcontextprotocol/clientCapabilities":{}});
    let r = mcp(
        &["--allow", &s.url("")],
        &[
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta("2026-07-28")}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}),
            call(4, serde_json::json!({"url":url,"words":[".env","nothing"]})),
            call(5, serde_json::json!({"url":other.url("/cr/TALLY"),"words":["a"]})),
            call(6, serde_json::json!({"url":url,"words":["a"],"headers":["Host: evil.test"]})),
            call(7, serde_json::json!({"url":url,"wordlist":"../secret.txt"})),
            serde_json::json!({"jsonrpc":"2.0","id":8,"method":"tools/list","params":{"_meta":meta("1900-01-01")}}),
            serde_json::json!({"jsonrpc":"2.0","id":9,"method":"nope"}),
            serde_json::json!({"jsonrpc":"2.0","id":10,"method":"ping"}),
        ],
    );
    assert_eq!(r[0]["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(r[0]["result"]["resultType"], "complete");
    assert_eq!(r[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r[2]["result"]["tools"][0]["name"], "scan");
    let ok = &r[3]["result"];
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["findings"][0]["tags"], serde_json::json!(["env-file"]));
    assert_eq!(ok["content"][0]["type"], "text");
    for (i, why) in [(4, "not on an allowed site"), (5, "Host header"), (6, "no wordlist folder")] {
        assert_eq!(r[i]["result"]["isError"], true, "{}", r[i]);
        assert!(r[i]["result"]["content"][0]["text"].as_str().unwrap().contains(why), "{}", r[i]);
    }
    assert_eq!(r[7]["error"]["code"], -32022);
    assert_eq!(r[8]["error"]["code"], -32601);
    assert!(r[9]["result"].is_object());
    assert_eq!(other.requests_seen(), 0, "a site that is not allowed gets nothing");
}

#[test]
fn a_ratelimit_reset_header_is_waited_out() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let w = wordlist(d.path(), &["slow"]);
    let started = std::time::Instant::now();
    let (code, out, err) = run(d.path(), &["-u", &s.url("/rl/TALLY"), "-w", &w, "--silent"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.lines().map(path_of).collect::<Vec<_>>(), vec!["/rl/slow"]);
    assert!(started.elapsed().as_secs_f64() > 2.5, "{:?}", started.elapsed());
}

#[test]
fn the_replay_proxy_keeps_to_the_rate() {
    use fuzztally::{engine, request::Request};
    let s = Server::start(Config::default());
    let p = HttpProxy::start();
    let requests: Vec<Request> = ["a", "b", "c"]
        .iter()
        .map(|w| Request { method: "GET".into(), url: s.url(&format!("/plain/{w}")), headers: vec![], body: None })
        .collect();
    let opts = engine::Options { rate: Some(2.0), ..engine::Options::default() };
    let started = std::time::Instant::now();
    let failed = engine::replay_blocking(&requests, &opts, &p.url()).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    // three requests at two a second: the third waits a whole second
    assert!(started.elapsed().as_secs_f64() >= 1.0, "{:?}", started.elapsed());
}
