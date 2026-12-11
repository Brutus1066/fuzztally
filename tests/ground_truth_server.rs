//! Checks the test server itself behaves as described, so engine tests can trust it.
mod support;
use support::*;

fn server() -> Server {
    Server::start(Config::default())
}

#[test]
fn truth_paths_really_exist_and_others_do_not() {
    let s = server();
    for p in TRUTH {
        // /flaky drops its first requests; try a few times
        let ok = (0..4).any(|_| get(s.addr, p).map(|g| g.status == 200).unwrap_or(false));
        assert!(ok, "{p} should answer 200");
    }
    assert_eq!(get(s.addr, "/nope").unwrap().status, 404);
}

#[test]
fn issue_387_real_page_shares_line_count_with_the_403_page() {
    let s = server();
    let bad = get(s.addr, "/a387/zzz").unwrap();
    let real = get(s.addr, "/a387/panel").unwrap();
    assert_eq!(bad.status, 403);
    assert_eq!(real.status, 200);
    assert_eq!(bad.body.lines().count(), real.body.lines().count());
    assert_ne!(bad.body.len(), real.body.len());
}

#[test]
fn soft_404_has_timestamp_and_reflects_the_word() {
    let s = server();
    let a = get(s.addr, "/soft/missing-one").unwrap();
    assert_eq!(a.status, 200);
    assert!(a.body.contains("missing-one"));
    let b = get(s.addr, "/soft/missing-one").unwrap();
    assert_ne!(a.body, b.body, "token changes every request");
    assert!(get(s.addr, "/soft/admin").unwrap().body.contains("Admin login"));
}

#[test]
fn json_errors_change_every_time() {
    let s = server();
    let a = get(s.addr, "/api/nothing").unwrap();
    let b = get(s.addr, "/api/nothing").unwrap();
    assert_eq!(a.status, 404);
    assert_ne!(a.body, b.body);
    assert_eq!(get(s.addr, "/api/users").unwrap().body, r#"{"users":["a","b"]}"#);
}

#[test]
fn flaky_paths_drop_then_answer() {
    let s = server();
    assert!(get(s.addr, "/flaky/found").is_err());
    assert!(get(s.addr, "/flaky/found").is_err());
    assert_eq!(get(s.addr, "/flaky/found").unwrap().status, 200);
    // a missing path drops too, then says 404
    assert!(get(s.addr, "/flaky/missing").is_err());
    assert!(get(s.addr, "/flaky/missing").is_err());
    assert_eq!(get(s.addr, "/flaky/missing").unwrap().status, 404);
}

#[test]
fn rate_limit_window_appears_then_ends() {
    let s = Server::start(Config { limit_after: 3, limit_for: 2, ..Config::default() });
    let codes: Vec<u16> = (0..7).map(|_| get(s.addr, "/limit/x").unwrap().status).collect();
    assert_eq!(codes, vec![404, 404, 404, 429, 429, 404, 404]);
    let g = get(s.addr, "/limit/hit").unwrap();
    assert_eq!(g.status, 200);
}

#[test]
fn limit_page_sends_retry_after() {
    let s = Server::start(Config { limit_after: 0, limit_for: 1, ..Config::default() });
    let g = get(s.addr, "/limit/x").unwrap();
    assert_eq!(g.status, 429);
    assert!(g.headers.contains("Retry-After: 0"));
}

#[test]
fn block_page_window() {
    let s = Server::start(Config { block_after: 2, block_for: 2, ..Config::default() });
    let got: Vec<(u16, bool)> = (0..5)
        .map(|_| get(s.addr, "/block/x").unwrap())
        .map(|g| (g.status, g.body.contains("Access denied")))
        .collect();
    assert_eq!(got, vec![(404, false), (404, false), (200, true), (200, true), (404, false)]);
}

#[test]
fn case_insensitive_folder() {
    let s = server();
    assert_eq!(get(s.addr, "/ci/Admin").unwrap().status, 200);
    assert_eq!(get(s.addr, "/ci/ADMIN").unwrap().status, 200);
    assert_eq!(get(s.addr, "/ci/other").unwrap().status, 404);
}

#[test]
fn wildcard_folder_answers_everything() {
    let s = server();
    let a = get(s.addr, "/wild/one").unwrap();
    let b = get(s.addr, "/wild/two/three").unwrap();
    assert_eq!((a.status, b.status), (200, 200));
    assert_eq!(a.body, b.body);
}

#[test]
fn request_counter_counts_dropped_requests_too() {
    let s = server();
    let _ = get(s.addr, "/flaky/found");
    let _ = get(s.addr, "/");
    assert_eq!(s.requests_seen(), 2);
}

#[test]
fn folders_redirect_to_their_slash_form() {
    let s = server();
    let g = get(s.addr, "/rec/docs").unwrap();
    assert_eq!(g.status, 301);
    assert!(g.headers.contains("Location: /rec/docs/"));
    assert_eq!(get(s.addr, "/rec/docs/").unwrap().status, 200);
    assert_eq!(get(s.addr, "/rec/docs/deeper").unwrap().status, 301);
    assert_eq!(get(s.addr, "/rec/docs/deeper/secret").unwrap().status, 200);
    assert_eq!(get(s.addr, "/rec/nothing").unwrap().status, 404);
    for f in REC_FOLDERS {
        assert_eq!(get(s.addr, f).unwrap().status, 301, "{f}");
    }
}
