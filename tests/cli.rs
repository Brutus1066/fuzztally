use std::process::Command;

// declared here, at the top of the test crate, so the path is the same on every system
#[path = "support/mod.rs"]
mod support;
use tempfile::tempdir;

fn run(args: &[&str]) -> (i32, String, String) {
    run_in(std::path::Path::new("."), args)
}

fn run_in(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fuzztally")).current_dir(dir).args(args).output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn write(dir: &std::path::Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn default_marker_dry_run() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "admin\nlogin\n");
    let (code, out, _) = run(&["-u", "https://s.test/TALLY", "-w", &w, "--dry-run"]);
    assert_eq!(code, 0);
    assert!(out.contains("2 requests, markers: TALLY"));
    assert!(out.contains("GET https://s.test/admin"));
    assert!(out.contains("GET https://s.test/login"));
}

#[test]
fn fuzz_is_not_special() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "admin\n");
    // FUZZ in the URL is plain text: the default marker TALLY is missing, so it must fail
    let (code, _, err) = run(&["-u", "https://s.test/FUZZ", "-w", &w, "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("'TALLY' appears nowhere"), "{err}");
    // ...but works when the user asks for it
    let (code, out, _) = run(&["-u", "https://s.test/FUZZ", "-w", &w, "--marker", "FUZZ", "--dry-run"]);
    assert_eq!(code, 0);
    assert!(out.contains("GET https://s.test/admin"));
}

#[test]
fn two_lists_clusterbomb() {
    let d = tempdir().unwrap();
    let a = write(d.path(), "a.txt", "index\nadmin\n");
    let b = write(d.path(), "b.txt", "php\nbak\n");
    let (code, out, _) = run(&[
        "-u", "https://s.test/PATH.EXT",
        "-w", &format!("{a}:PATH"),
        "-w", &format!("{b}:EXT"),
        "--dry-run",
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("4 requests"));
    let urls: Vec<&str> = out.lines().filter(|l| l.starts_with("GET")).collect();
    assert_eq!(
        urls,
        vec![
            "GET https://s.test/index.php",
            "GET https://s.test/index.bak",
            "GET https://s.test/admin.php",
            "GET https://s.test/admin.bak",
        ]
    );
}

#[test]
fn marker_in_header_and_body() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "x1\n");
    let (code, out, _) = run(&[
        "-u", "https://s.test/", "-X", "POST",
        "-H", "X-Id: TALLY", "-d", "a=TALLY", "-w", &w, "--dry-run",
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("X-Id: x1"));
    assert!(out.contains("body: a=x1"));
}

#[test]
fn unused_list_name_is_an_error() {
    let d = tempdir().unwrap();
    let a = write(d.path(), "a.txt", "x\n");
    let b = write(d.path(), "b.txt", "y\n");
    let (code, _, err) = run(&["-u", "https://s.test/PATH", "-w", &format!("{a}:PATH"), "-w", &format!("{b}:EXT"), "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("'EXT' appears nowhere"), "{err}");
}

#[test]
fn bad_url_and_missing_list() {
    let (code, _, err) = run(&["-u", "s.test/TALLY", "-w", "nope.txt", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("http://"));
    let (code, _, err) = run(&["-u", "https://s.test/TALLY", "-w", "nope.txt", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("cannot read wordlist"));
}

#[test]
fn unanswered_words_go_to_a_resume_file() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "a1\nb2\n");
    // port 9 on localhost: nothing listens there
    let url = "http://127.0.0.1:9/TALLY";
    let (code, out, err) = run_in(d.path(), &["-u", url, "-w", &w, "--retries", "0", "--timeout", "2"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(out.contains("2 words: 0 found, 0 not found (0 kinds), 2 unanswered"), "{out}");
    let saved = std::fs::read_to_string(d.path().join("fuzztally.resume")).unwrap();
    assert!(saved.starts_with("fuzztally resume 1\n"));
    assert!(saved.contains("pending 0 1"));

    // resuming reads the file and tries the same two words
    let (code, _, err) = run_in(d.path(), &["-u", url, "-w", &w, "--retries", "0", "--timeout", "2", "--resume", "fuzztally.resume"]);
    assert_eq!(code, 2);
    assert!(err.contains("resuming: 2 words left"), "{err}");

    // a different scan cannot use it
    let (code, _, err) = run_in(d.path(), &["-u", "http://127.0.0.1:9/x/TALLY", "-w", &w, "--resume", "fuzztally.resume"]);
    assert_eq!(code, 1);
    assert!(err.contains("different scan"), "{err}");
}

// ---- step 6 ----

mod live {
    use super::*;
    use crate::support;

    fn words(d: &std::path::Path) -> String {
        write(d, "w.txt", "docs\nguide\nalpha\nbravo\ncharlie\ndelta\n")
    }

    #[test]
    fn writes_json_csv_and_markdown() {
        let s = support::Server::start(support::Config::default());
        let d = tempdir().unwrap();
        let w = words(d.path());
        let url = s.url("/rec/TALLY");
        for (file, needle) in [("hits.json", "\"results\""), ("hits.csv", "status,method,url"), ("hits.md", "| Status |")] {
            let (code, out, err) = run_in(d.path(), &["-u", &url, "-w", &w, "-o", file]);
            assert_eq!(code, 0, "{out}{err}");
            let text = std::fs::read_to_string(d.path().join(file)).unwrap();
            assert!(text.contains(needle), "{file}: {text}");
            assert!(text.contains("/rec/docs"), "{file}: {text}");
        }
        let (code, _, _) = run_in(d.path(), &["-u", &url, "-w", &w, "-o", "x.dat", "--format", "csv"]);
        assert_eq!(code, 0);
        assert!(std::fs::read_to_string(d.path().join("x.dat")).unwrap().starts_with("status,"));
    }

    #[test]
    fn recursion_prints_a_header_per_folder_and_a_total() {
        let s = support::Server::start(support::Config::default());
        let d = tempdir().unwrap();
        let w = words(d.path());
        let url = s.url("/rec/TALLY");
        let (code, out, err) = run_in(d.path(), &["-u", &url, "-w", &w, "--recursion"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.contains("/rec/docs/TALLY  (6 words)"), "{out}");
        assert!(out.contains("/rec/docs/guide"), "{out}");
        assert!(out.contains("-> /rec/docs/"), "{out}");
        assert!(out.contains("2 folders"), "{out}");
    }

    #[test]
    fn filters_report_how_many_hits_they_hid() {
        let s = support::Server::start(support::Config::default());
        let d = tempdir().unwrap();
        let w = words(d.path());
        let url = s.url("/rec/TALLY");
        let (code, out, _) = run_in(d.path(), &["-u", &url, "-w", &w, "--fc", "301"]);
        assert_eq!(code, 0);
        assert!(out.contains("1 hidden by your filters"), "{out}");
        assert!(!out.contains("/rec/docs"), "{out}");
        let (_, out, _) = run_in(d.path(), &["-u", &url, "-w", &w, "--match", "status = 301 and redirect ~ \"docs/$\""]);
        assert!(out.contains("/rec/docs"), "{out}");
    }

    #[test]
    fn explain_lists_the_learned_kinds() {
        let s = support::Server::start(support::Config::default());
        let d = tempdir().unwrap();
        let w = words(d.path());
        let url = s.url("/rec/TALLY");
        let (_, _, err) = run_in(d.path(), &["-u", &url, "-w", &w, "--explain"]);
        assert!(err.contains("not-found kinds learned in"), "{err}");
        assert!(err.contains("HTTP 404"), "{err}");
        assert!(err.contains("from calibration, trusted"), "{err}");
    }
}

#[test]
fn bad_expressions_and_flags_are_rejected_before_scanning() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "a1\n");
    let base = ["-u", "http://127.0.0.1:9/TALLY", "-w", w.as_str()];
    let try_with = |extra: &[&str]| {
        let mut v: Vec<&str> = base.to_vec();
        v.extend_from_slice(extra);
        run(&v)
    };
    let (code, _, err) = try_with(&["--match", "stat = 200"]);
    assert_eq!(code, 1);
    assert!(err.contains("--match: unknown field 'stat' at position 0"), "{err}");
    let (code, _, err) = try_with(&["--fc", "200 or 1=1"]);
    assert_eq!(code, 1);
    assert!(err.contains("--fc"), "{err}");
    let (code, _, err) = try_with(&["--fr", "("]);
    assert_eq!(code, 1);
    assert!(err.contains("--fr: bad regular expression"), "{err}");
    let (code, _, err) = try_with(&["--recursion", "--recursion-status", "abc"]);
    assert_eq!(code, 1);
    assert!(err.contains("--recursion-status"), "{err}");
}

#[test]
fn recursion_needs_the_marker_at_the_end_and_one_list() {
    let d = tempdir().unwrap();
    let w = write(d.path(), "w.txt", "a1\n");
    let (code, _, err) = run(&["-u", "http://127.0.0.1:9/TALLY/x", "-w", &w, "--recursion", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("very end of the URL"), "{err}");
    let (code, _, err) = run(&["-u", "http://127.0.0.1:9/TALLY?a=1", "-w", &w, "--recursion", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("query string"), "{err}");
    let w2 = write(d.path(), "w2.txt", "b1\n");
    let (code, _, err) = run(&["-u", "http://127.0.0.1:9/PATH.EXT", "-w", &format!("{w}:PATH"), "-w", &format!("{w2}:EXT"), "--recursion", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("one wordlist"), "{err}");
    let (code, _, err) = run(&["-u", "http://127.0.0.1:9/TALLY", "-w", &w, "--recursion", "--resume", "x", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("--resume cannot be combined"), "{err}");
}

#[test]
fn usage_errors_exit_1_and_help_exits_0() {
    let (code, _, err) = run(&["--bogus"]);
    assert_eq!(code, 1, "{err}");
    let (code, _, _) = run(&[]);
    assert_eq!(code, 1);
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--wordlist"));
    let (code, out, _) = run(&["--version"]);
    assert_eq!(code, 0);
    assert!(out.contains("fuzztally"));
}
