//! What appears while a scan runs: the status line and the hits announced early.

use super::text::{plain, size, thousands};
use fuzztally::engine::{Hit, Progress, WordResult};
use fuzztally::run::FolderReport;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The status line on standard error while a scan runs: words done, speed, hits, errors
/// and time left in the current job. Drawn only on a terminal; every other line printed
/// during the scan clears it first, so it never ends up in the middle of the output.
pub struct StatusLine {
    progress: Arc<Progress>,
    /// Characters on screen now (0: nothing shown).
    shown: Mutex<usize>,
    done: AtomicBool,
}

impl StatusLine {
    pub fn new(progress: Arc<Progress>) -> Arc<Self> {
        Arc::new(StatusLine { progress, shown: Mutex::new(0), done: AtomicBool::new(false) })
    }

    /// Ends the redrawing thread and takes the line off the screen.
    pub fn finish(&self, ticker: std::thread::JoinHandle<()>) {
        self.done.store(true, Ordering::Relaxed);
        let _ = ticker.join();
    }

    pub fn clear(&self) {
        let mut shown = self.shown.lock().unwrap();
        if *shown > 0 {
            let mut e = std::io::stderr().lock();
            let _ = write!(e, "\r{}\r", " ".repeat(*shown));
            let _ = e.flush();
            *shown = 0;
        }
    }

    fn draw(&self, text: &str) {
        let mut shown = self.shown.lock().unwrap();
        let mut e = std::io::stderr().lock();
        let pad = shown.saturating_sub(text.chars().count());
        let _ = write!(e, "\r{text}{}", " ".repeat(pad));
        let _ = e.flush();
        *shown = text.chars().count();
    }

    /// Redraws four times a second until the scan is over.
    pub fn start(self: &Arc<Self>) -> std::thread::JoinHandle<()> {
        let me = self.clone();
        std::thread::spawn(move || {
            let p = &me.progress;
            let mut last = (Instant::now(), 0u64, 0usize);
            let (mut req_rate, mut word_rate) = (0.0f64, 0.0f64);
            while !me.done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                let now = Instant::now();
                let (requests, done) = (p.requests.load(Ordering::Relaxed), p.job_done.load(Ordering::Relaxed));
                let dt = now.duration_since(last.0).as_secs_f64().max(0.001);
                // smoothed over about two seconds; a new job starts its word count again
                let smooth = |old: f64, new: f64| if old == 0.0 { new } else { old * 0.85 + new * 0.15 };
                req_rate = smooth(req_rate, requests.saturating_sub(last.1) as f64 / dt);
                word_rate = smooth(word_rate, done.saturating_sub(last.2.min(done)) as f64 / dt);
                last = (now, requests, done);
                let words = p.job_words.load(Ordering::Relaxed);
                let mut text = format!("{}/{} words", thousands(done as u64), thousands(words as u64));
                let (jobs_done, jobs_known) = (p.jobs_done.load(Ordering::Relaxed), p.jobs_known.load(Ordering::Relaxed));
                if jobs_known > 1 {
                    text.push_str(&format!(" | job {}/{jobs_known}", (jobs_done + 1).min(jobs_known)));
                }
                text.push_str(&format!(" | {req_rate:.0} req/s | {} hits", p.hits.load(Ordering::Relaxed)));
                let errors = p.errors.load(Ordering::Relaxed);
                if errors > 0 {
                    text.push_str(&format!(" | {errors} to retry"));
                }
                if word_rate > 0.5 && done < words {
                    let left = ((words - done) as f64 / word_rate) as u64;
                    text.push_str(&format!(" | {}:{:02} left", left / 60, left % 60));
                }
                if !me.done.load(Ordering::Relaxed) {
                    me.draw(&text);
                }
            }
            me.clear();
        })
    }
}

/// One line for a hit announced during the scan.
fn live_line(url: &str, h: &Hit) -> String {
    let mut line = format!("hit  {:<3}  {}  {}", h.status, url, size(h.raw_len));
    if let Some(to) = &h.redirect {
        line.push_str(&format!("  -> {}", plain(to)));
    }
    if let Some(t) = &h.title {
        line.push_str(&format!("  \"{}\"", plain(t)));
    }
    line
}

/// Hits printed while a folder was still being scanned.
#[derive(Default)]
pub struct Live {
    /// Told apart by the words, not the URL: with the word in the body or a header every
    /// request has the same URL.
    pub announced: Mutex<Vec<(Vec<String>, String)>>,
    /// Every marker is in the URL, so the URL says which words it was.
    pub url_has_marker: bool,
}

/// Where a hit is: its URL, and the words unless the URL itself carries the marker (a word that
/// merely appears inside a URL says nothing about which request it was).
fn where_of(r: &WordResult, url_has_marker: bool) -> String {
    let url = plain(&r.request.url);
    if url_has_marker { url } else { format!("{url}  [{}]", plain(&r.words.join(" "))) }
}

impl Live {
    pub fn announce(&self, status: &StatusLine, r: &WordResult, h: &Hit) {
        self.announced.lock().unwrap().push((r.words.clone(), where_of(r, self.url_has_marker)));
        status.clear();
        eprintln!("{}", live_line(&where_of(r, self.url_has_marker), h));
    }

    /// The folder is done and its table printed: says so for every announced hit that
    /// is not in it (a page learned later explained it, or it was asked again and differed).
    pub fn settle(&self, f: &FolderReport) {
        let announced = std::mem::take(&mut *self.announced.lock().unwrap());
        let kept: std::collections::HashSet<&Vec<String>> = f.shown_hits().map(|(r, _)| &r.words).collect();
        for (_, place) in announced.iter().filter(|(words, _)| !kept.contains(words)) {
            eprintln!("withdrawn  {place}  (not a hit after all)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuzztally::engine::test_result;
    use fuzztally::request::Request;

    fn result(url: &str, words: &[&str]) -> fuzztally::engine::WordResult {
        let mut r = test_result(Request { method: "POST".into(), url: url.into(), headers: vec![], body: Some("a=x".into()) });
        r.words = words.iter().map(|w| w.to_string()).collect();
        r
    }

    #[test]
    fn a_hit_is_told_apart_by_its_word_when_the_url_is_the_same() {
        let a = where_of(&result("http://h.test/login", &["admin"]), false);
        let b = where_of(&result("http://h.test/login", &["root"]), false);
        assert_ne!(a, b);
        assert!(a.ends_with("[admin]") && b.ends_with("[root]"), "{a} / {b}");
    }

    #[test]
    fn a_word_that_only_happens_to_be_inside_the_url_is_still_shown() {
        // the word is in the body; "login" and "test" are both parts of the URL
        let a = where_of(&result("http://h.test/login", &["login"]), false);
        let b = where_of(&result("http://h.test/login", &["test"]), false);
        assert_ne!(a, b, "{a}");
    }

    #[test]
    fn a_word_that_is_in_the_url_template_is_not_repeated() {
        assert_eq!(where_of(&result("http://h.test/admin", &["admin"]), true), "http://h.test/admin");
    }
}
