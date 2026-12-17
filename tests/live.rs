//! Hits are announced while the scan runs, as soon as their batch has been re-checked,
//! not only when the whole folder is done.
mod support;
use clap::Parser;
use fuzztally::cli::Args;
use fuzztally::engine::{LiveHit, Options, scan_blocking};
use fuzztally::prepare::prepare;
use std::sync::{Arc, Mutex};
use support::*;

#[test]
fn a_hit_is_announced_before_the_scan_is_over() {
    let s = Server::start(Config::default());
    let dir = tempfile::tempdir().unwrap();
    // the real pages are at the start, 400 decoys after them
    let mut words = vec!["known1".to_string(), "known2".to_string()];
    words.extend((0..400).map(|i| format!("decoy{i}")));
    let list = dir.path().join("w.txt");
    std::fs::write(&list, words.join("\n")).unwrap();
    let url = s.url("/plain/TALLY");
    let args = Args::parse_from(["fuzztally", "-u", &url, "-w", list.to_str().unwrap()]);
    let plan = prepare(&args).unwrap();

    let announced: Arc<Mutex<Vec<(String, u64)>>> = Arc::default();
    let seen = announced.clone();
    let counter = s.counter();
    let opts = Options {
        concurrency: 4,
        batch: 20,
        on_hit: Some(LiveHit::new(move |r| {
            seen.lock().unwrap().push((r.request.url.clone(), counter()));
        })),
        ..Options::default()
    };
    let report = scan_blocking(plan, opts, None).unwrap();
    let total = s.requests_seen();

    let announced = announced.lock().unwrap();
    let mut urls: Vec<&str> = announced.iter().map(|(u, _)| u.rsplit('/').next().unwrap()).collect();
    urls.sort();
    assert_eq!(urls, ["known1", "known2"]);
    assert_eq!(announced.len(), 2, "{announced:?}");
    assert_eq!(report.found().count(), 2);
    for (u, at) in announced.iter() {
        assert!(*at < total / 2, "{u} was announced after {at} of {total} requests: not while the scan ran");
    }
}
