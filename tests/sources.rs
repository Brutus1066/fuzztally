//! Names from outside the wordlist, through the real binary: leftover files, a web archive,
//! a list of URLs, old copies of pages only a link names, and what a site gives away about
//! its extensions. The server answers 200 for names that are gone, so each test also shows
//! that a name in a file is not taken for a page.
mod support;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use support::*;
use tempfile::tempdir;

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// Runs a scan of `url` for `words` and gives (path, found_by, tags) of every hit.
fn scan(dir: &Path, url: &str, words: &[&str], extra: &[&str]) -> (Vec<(String, String, String)>, String) {
    std::fs::write(dir.join("w.txt"), words.join("\n")).unwrap();
    let mut args = vec!["-u", url, "-w", "w.txt", "-o", "r.json"];
    args.extend(extra);
    let (code, out, err) = run(dir, &args);
    assert_eq!(code, 0, "{out}{err}");
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("r.json")).unwrap()).unwrap();
    let hits = doc["results"].as_array().unwrap().iter().map(|r| {
        let after = r["url"].as_str().unwrap().split_once("://").unwrap().1;
        (after[after.find('/').unwrap()..].to_string(), r["found_by"].as_str().unwrap().to_string(), r["tags"].to_string())
    });
    (hits.collect(), out + &err)
}

fn paths(hits: &[(String, String, String)]) -> BTreeSet<&str> {
    hits.iter().map(|h| h.0.as_str()).collect()
}

#[test]
fn leftover_files_lead_to_the_pages_they_name() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (hits, text) = scan(d.path(), &s.url("/left/TALLY"), &["nothing", "admin"], &["--leftovers"]);
    // 124 names in the .DS_Store and 7 in the index; only what is still there is reported
    let want = BTreeSet::from([
        "/left/",
        "/left/.DS_Store",
        "/left/backup-2019",
        "/left/backup-2019/",
        "/left/backup-2019/.git/index",
        "/left/backup-2019/app/config/secret-keys.php",
        "/left/backup-2019/public/old/report%201.txt",
        "/left/Old%20Site",
        "/left/Old%20Site/",
        "/left/Old%20Site/CVS/Entries",
        "/left/Old%20Site/legacy.asp",
    ]);
    assert_eq!(paths(&hits), want, "{text}");
    assert!(hits.iter().all(|h| h.1 == "leftover"), "{hits:?}");
    let tags = |p: &str| hits.iter().find(|h| h.0 == p).unwrap().2.clone();
    assert_eq!(tags("/left/.DS_Store"), r#"["ds-store"]"#);
    assert_eq!(tags("/left/backup-2019/.git/index"), r#"["git-repository"]"#);
    assert_eq!(tags("/left/Old%20Site/CVS/Entries"), r#"["cvs-repository"]"#);
}

#[test]
fn a_leftover_file_is_only_followed_when_asked_to() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (hits, _) = scan(d.path(), &s.url("/left/TALLY"), &[".DS_Store", "nothing"], &[]);
    assert_eq!(paths(&hits), BTreeSet::from(["/left/.DS_Store"]));
}

#[test]
fn archived_pages_are_asked_for_and_checked() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let archive = s.url("/");
    // the server refuses the question if it comes with the scan's cookie
    let extra = ["--archive", "--archive-server", &archive, "-b", "session=secret"];
    let (hits, text) = scan(d.path(), &s.url("/arch/TALLY"), &["nothing"], &extra);
    assert!(text.contains("the archive has seen 2 paths on this host"), "{text}");
    assert!(hits.contains(&("/arch/2009/promo.asp".into(), "archive".into(), "[]".into())), "{hits:?}");
    assert!(!paths(&hits).contains("/arch/gone"), "{hits:?}");
}

#[test]
fn a_private_host_name_is_not_sent_to_the_archive() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (_, text) = scan(d.path(), &s.url("/arch/TALLY"), &["nothing"], &["--archive"]);
    assert!(text.contains("not a public host name, so it was not sent"), "{text}");
}

#[test]
fn a_list_of_urls_is_sorted_into_real_and_gone() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    std::fs::write(d.path().join("urls.txt"), "https://127.0.0.1/arch/2009/promo.asp?x=1\n/arch/gone\n/arch/lost\nhttps://other.test/a\n")
        .unwrap();
    let (hits, text) = scan(d.path(), &s.url("/arch/TALLY"), &["nothing"], &["--url-list", "urls.txt"]);
    assert!(hits.contains(&("/arch/2009/promo.asp".into(), "url-list".into(), "[]".into())), "{hits:?}");
    assert!(!hits.iter().any(|h| h.0.contains("gone") || h.0.contains("lost")), "{hits:?}");
    assert!(text.contains("1 URL on other hosts left out"), "{text}");
}

/// Up to 0.10 a folder had one old-copy check, so a file found there later had none.
#[test]
fn files_that_only_a_link_names_get_old_copy_checks_too() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (hits, text) = scan(d.path(), &s.url("/bc/TALLY"), &["index.html", "nothing"], &["--crawl", "--backups"]);
    let want = ["/bc/index.html", "/bc/index.html.bak", "/bc/app.php", "/bc/app_old.php", "/bc/docs/", "/bc/docs.zip"];
    for p in want {
        assert!(paths(&hits).contains(p), "{p} is missing: {text}");
    }
}

/// Copies named after the host go in the folder scanned, and nowhere if there is none.
#[test]
fn site_copies_need_a_folder_to_be_in() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let named = |path: &str| s.url(path).replace("127.0.0.1", "localhost");
    let (_, text) = scan(d.path(), &named("/plain/TALLY"), &["nothing"], &["--backups"]);
    assert!(text.contains("3 of the words were old-copy names"), "{text}");
    let (_, text) = scan(d.path(), &named("/TALLY/x"), &["nothing"], &["--backups"]);
    assert!(!text.contains("old-copy names"), "{text}");
}

#[test]
fn auto_extensions_come_from_what_the_site_gives_away() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (hits, text) = scan(d.path(), &s.url("/auto/TALLY"), &["login", "nothing", "a.txt"], &["-e", "auto"]);
    assert_eq!(paths(&hits), BTreeSet::from(["/auto/login.php"]), "{text}");
    assert!(text.contains("the site uses php; 2 words added"), "{text}");
    let (_, text) = scan(d.path(), &s.url("/plain/TALLY"), &["known1"], &["-e", "auto"]);
    assert!(text.contains("gives no extension away"), "{text}");
}

#[test]
fn not_found_pages_that_cut_long_words_short() {
    let s = Server::start(Config::default());
    let long: Vec<String> = ["administration", "customer", "performance", "international", "configuration", "documentation"]
        .iter()
        .flat_map(|a| ["dashboard", "management", "reports-archive", "x"].iter().map(move |b| format!("{a}-{b}")))
        .collect();
    let words: Vec<&str> = long.iter().map(String::as_str).chain(["admin", "a"]).collect();
    for folder in ["/cut/", "/cuthard/"] {
        let d = tempdir().unwrap();
        let (hits, text) = scan(d.path(), &s.url(&format!("{folder}TALLY")), &words, &[]);
        assert_eq!(paths(&hits), BTreeSet::from([format!("{folder}performance-dashboard").as_str()]), "{text}");
    }
}

#[test]
fn built_in_lists() {
    let s = Server::start(Config::default());
    let d = tempdir().unwrap();
    let (code, out, _) = run(d.path(), &["-u", &s.url("/cr/TALLY"), "-w", "@leaks,@api", "--silent"]);
    assert_eq!(code, 0);
    assert!(out.contains("/cr/.env\n") && out.contains("/cr/openapi.json\n"), "{out}");
    let (code, _, err) = run(d.path(), &["-u", &s.url("/cr/TALLY"), "-w", "@nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("no built-in list '@nope'"), "{err}");
    let (code, out, _) = run(d.path(), &["lists", "legacy"]);
    assert_eq!(code, 0);
    assert!(out.lines().any(|l| l == "_vti_pvt/service.pwd"));
}

/// Every option the skill file names must exist, or it teaches an agent mistakes.
#[test]
fn the_skill_file_is_true() {
    let d = tempdir().unwrap();
    let (code, skill, _) = run(d.path(), &["skill"]);
    assert_eq!(code, 0);
    assert!(skill.starts_with("---\nname: fuzztally\ndescription: "));
    let help = run(d.path(), &["--help"]).1;
    for word in skill.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '@')) {
        if word.len() > 2 && word.starts_with("--") && word != "---" {
            assert!(help.contains(word), "{word}");
        }
        if word.len() > 1 && word.starts_with('@') {
            assert_eq!(run(d.path(), &["lists", word]).0, 0, "{word}");
        }
    }
}

#[test]
fn names_need_a_marker_at_the_end_and_a_reading_request() {
    let d = tempdir().unwrap();
    std::fs::write(d.path().join("w.txt"), "a").unwrap();
    for option in ["--crawl", "--leftovers", "--archive"] {
        let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:1/TALLY/x", "-w", "w.txt", option]);
        assert_eq!(code, 1);
        assert!(err.contains(&format!("{option} needs one wordlist")), "{err}");
        let (code, _, err) = run(d.path(), &["-u", "http://127.0.0.1:1/TALLY", "-w", "w.txt", option, "-X", "POST"]);
        assert_eq!(code, 1);
        assert!(err.contains(&format!("{option} only reads")), "{err}");
    }
}
