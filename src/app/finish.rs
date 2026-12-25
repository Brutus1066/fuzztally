//! What happens after the last word: parameters, the proxy replay, the result files, the
//! resume file and the exit code.

use super::report::{Out, Totals, place, print_params, say};
use super::scan::Scan;
use super::text::{plain, plural, thousands};
use fuzztally::brief;
use fuzztally::compare::{self, Key, Now};
use fuzztally::engine::{self, Outcome};
use fuzztally::output::{self, Format};
use fuzztally::resume::{self, Saved, SavedJob, State};
use fuzztally::run::{JobKind, Run};
use serde_json::json;
use std::io::Write;
use std::process::ExitCode;

/// `--params`: asks every page found which parameter names it reacts to. True when some
/// names are left without an answer.
fn params(scan: &Scan, totals: &mut Totals, list: &str) -> bool {
    let records = &mut totals.records;
    let (pages, over) = fuzztally::params::endpoints(records, list, scan.args.params_max);
    if pages.is_empty() {
        eprintln!("params: no page was found that can be asked for parameters (GET, status 200 to 399)");
    } else {
        if over > 0 {
            eprintln!("note: --params looks at {} of the pages; {over} more were left out (--params-max)", pages.len());
        }
        let cfg = fuzztally::params::Config {
            place: scan.args.params_in,
            chunk: scan.args.params_chunk,
            concurrency: scan.args.threads.clamp(1, 16),
            headers: scan.plan.template.headers.clone(),
            thorough: scan.args.params_thorough,
        };
        let mut shown = |d: &fuzztally::params::Discovery| print_params(d, scan.out);
        match fuzztally::params::discover_blocking(scan.opts.clone(), pages, &cfg, &mut shown) {
            Ok(sum) => {
                let (mut found, mut asked, mut left) = (0, 0, 0);
                for d in &sum.pages {
                    found += d.found.len();
                    asked += d.tried;
                    left += d.unanswered.len() + d.not_tried;
                    if let Some(rec) =
                        records.iter_mut().find(|r| r.method == "GET" && r.url.split(['?', '#']).next() == Some(d.url.as_str()))
                    {
                        rec.found_params = d.found.iter().map(|f| (f.name.clone(), f.how.clone())).collect();
                    }
                }
                totals.summary.requests += sum.requests;
                totals.summary.params_left = left;
                totals.summary.params = Some(json!({
                    "pages": sum.pages.len(),
                    "names": asked,
                    "found": found,
                    "left": left,
                    "unanswered": sum.pages.iter().flat_map(|d| d.unanswered.iter().map(|(n, why)| json!({ "url": d.url, "name": n, "why": why }))).take(100).collect::<Vec<_>>(),
                    "unstable": sum.pages.iter().flat_map(|d| d.unstable.iter().map(|n| json!({ "url": d.url, "name": n }))).take(100).collect::<Vec<_>>(),
                    "stopped": sum.stopped,
                }));
                let line = format!(
                    "params: {} pages, {} names asked: {} found, {} without an answer  ({} requests)",
                    sum.pages.len(),
                    thousands(asked as u64),
                    found,
                    left,
                    thousands(sum.requests)
                );
                say(scan.out, &line);
                for n in &sum.notes {
                    eprintln!("note: {n}");
                }
                let empty = sum.pages.iter().filter(|d| d.found.is_empty() && d.not_tried < d.tried).count();
                if empty > 0 && scan.args.params_chunk > 1 && !scan.args.params_thorough {
                    eprintln!(
                        "note: names were asked {} at a time. A page that reads fewer names per request than that hides the rest, and on the {} page(s) where nothing was found there was no name that reacts to check it with; --params-thorough asks those pages again with fewer names per request",
                        scan.args.params_chunk, empty
                    );
                }
                if let Some(why) = &sum.stopped {
                    eprintln!("stopped: {why}");
                }
                return left > 0;
            }
            Err(e) => {
                eprintln!("params: {e}");
                return true;
            }
        }
    }
    false
}

/// How this scan ended for a hit of the earlier one that it did not report.
fn fate(scan: &Scan, run: &Run, key: &Key) -> Now {
    let mut fate = Now::NotAsked;
    for r in run.folders.iter().flat_map(|f| &f.report.results) {
        if r.request.url != key.url || r.request.method != key.method || (!scan.url_shows_words && r.words != key.input) {
            continue;
        }
        match &r.outcome {
            // one request can be part of several jobs; a definite answer wins
            Outcome::NotFound { .. } => return Now::NotFound,
            Outcome::Found(_) => fate = Now::Hidden,
            Outcome::Unanswered(why) => fate = Now::Unanswered(format!("unanswered: {why}")),
            Outcome::Unstable => fate = Now::Unanswered("unstable".into()),
            Outcome::NotTried => fate = Now::Unanswered("not tried: the scan stopped first".into()),
        }
    }
    fate
}

/// `--compare`: prints the difference and adds it to the report. True when something is
/// new, changed or gone.
fn compare_with(scan: &Scan, run: &Run, totals: &mut Totals) -> bool {
    let (Some(base), Some(path)) = (&scan.baseline, &scan.args.compare) else { return false };
    if !base.target.is_empty() && base.target != totals.summary.target {
        eprintln!("note: {path} is a scan of {}, not of this target", plain(&base.target));
    }
    if base.incomplete > 0 {
        eprintln!(
            "note: {path} has {} it could not settle or hid by filters; a page listed as new may have been there then",
            plural(base.incomplete, "word", "words")
        );
    }
    let diff = compare::diff(base, &totals.records, |key| fate(scan, run, key));
    say(scan.out, diff.text(path, plain).trim_end());
    totals.summary.compare = Some(diff.json(path));
    diff.is_changed()
}

/// `--replay-proxy`: each hit shown, sent once through the proxy.
fn replay(scan: &Scan, run: &Run) {
    if let Some(rp) = &scan.args.replay_proxy {
        let hits: Vec<_> = run.folders.iter().flat_map(|f| f.shown_hits().map(|(r, _)| r.request.clone())).collect();
        if hits.is_empty() {
            eprintln!("replay: no hits to send to {rp}");
        } else {
            match engine::replay_blocking(&hits, &scan.opts, rp) {
                Ok(failed) => {
                    eprintln!("replay: sent {} of {} to {rp}", hits.len() - failed.len(), plural(hits.len(), "hit", "hits"));
                    for (url, why) in &failed {
                        eprintln!("replay failed: {url} ({why})");
                    }
                }
                Err(e) => eprintln!("replay: {e}"),
            }
        }
    }
}

/// `--brief`: the one ranked report, on standard output.
fn print_brief(scan: &Scan, run: &Run, totals: &Totals) {
    let unfinished: Vec<String> = run
        .folders
        .iter()
        .flat_map(|f| &f.report.results)
        .filter(|r| matches!(r.outcome, Outcome::Unanswered(_) | Outcome::Unstable | Outcome::NotTried))
        .map(|r| place(r, scan.url_shows_words))
        .chain(run.not_scanned.iter().map(|j| j.url.clone()))
        .collect();
    let mut notes = run.notes.clone();
    notes.extend(scan.plan.warnings.iter().cloned());
    notes.extend(run.folders.iter().flat_map(|f| f.report.warnings.iter().cloned()));
    notes.dedup();
    print!("{}", brief::render(&totals.summary, &totals.records, &unfinished, &notes));
    let _ = std::io::stdout().flush();
}

/// Where a resumed scan writes its hits: a report that is there already holds the hits of
/// the first part, so it is kept and this part gets a
/// number. Only a file is kept: `/dev/stdout` is written to as asked.
fn part_path(path: &str) -> String {
    let p = std::path::Path::new(path);
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let stem = path.strip_suffix(ext.as_str()).unwrap_or(path);
    std::iter::once(path.to_string())
        .chain((2..).map(|n| format!("{stem}-{n}{ext}")))
        .find(|p| !std::path::Path::new(p).is_file())
        .expect("the numbers do not run out")
}

/// Two names for one file, such as `base.json` and `./base.json`.
pub fn same_file(a: &str, b: &str) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// `-o`: writes the hits to a file. False when it could not be written.
fn write_output(scan: &Scan, totals: &Totals) -> bool {
    let Some(path) = &scan.args.output else { return true };
    // An unfinished scan would drop hits from the report it was compared with.
    let sum = &totals.summary;
    if scan.args.compare.as_deref().is_some_and(|c| same_file(c, path))
        && (sum.stopped.is_some() || sum.unanswered + sum.unstable + sum.not_tried > 0)
    {
        eprintln!("note: {path} was left as it is: this scan is unfinished, and writing it would lose earlier hits");
        return true;
    }
    let format = scan.args.format.or_else(|| Format::from_path(path)).unwrap_or(Format::Json);
    let given = path;
    let path = &if scan.args.resume.is_some() { part_path(path) } else { path.clone() };
    if path != given {
        eprintln!("note: {given} holds the hits of the earlier part, so it was not overwritten");
    }
    match std::fs::write(path, output::render(format, &totals.summary, &totals.records)) {
        Ok(()) => {
            eprintln!("wrote {} hits to {path}", totals.records.len());
            true
        }
        Err(e) => {
            eprintln!("error: could not write {path}: {e}");
            false
        }
    }
}

/// Saves what is left to do (or removes the resume file that is now used up) and gives
/// the exit code: 1 a file could not be written, 2 something is unfinished, else 0.
fn save_rest(scan: &Scan, run: &Run, params_left: bool, write_failed: bool, changed: bool) -> ExitCode {
    // Every job, in the order a resume needs: the URL given first.
    let mut jobs: Vec<SavedJob> = scan.carried.clone();
    for f in &run.folders {
        let pending = f.report.pending();
        let state = if pending.is_empty() { State::Done } else { State::Part(pending) };
        jobs.push(SavedJob { kind: f.kind, depth: f.depth, url: f.url.clone(), state, words: f.words.clone() });
    }
    for j in &run.not_scanned {
        let state = j.only.clone().map_or(State::Todo, State::Part);
        jobs.push(SavedJob { kind: j.kind, depth: j.depth, url: j.url.clone(), state, words: j.words.clone() });
    }
    jobs.sort_by_key(|j| !(j.kind == JobKind::Folder && j.depth == 0 && j.url == scan.plan.template.url));

    let unfinished = jobs.iter().any(|j| j.state != State::Done);
    if !unfinished {
        if !write_failed && scan.args.resume.is_some() && std::fs::remove_file(&scan.resume_path).is_ok() {
            eprintln!("every word has an answer now; removed {}", scan.resume_path);
        }
        return match (write_failed, params_left, changed) {
            (true, ..) => ExitCode::from(1),
            (_, true, _) => ExitCode::from(2),
            (_, _, true) => ExitCode::from(3),
            _ => ExitCode::SUCCESS,
        };
    }
    for f in &run.folders {
        for r in &f.report.results {
            match &r.outcome {
                Outcome::Unanswered(why) => {
                    eprintln!("unanswered: {} ({})", plain(&place(r, scan.url_shows_words)), plain(why))
                }
                Outcome::Unstable => {
                    eprintln!("unstable: {} (answered differently each time it was asked)", plain(&place(r, scan.url_shows_words)))
                }
                _ => {}
            }
        }
    }
    let left: usize = jobs.iter().map(|j| j.left(scan.plan.total)).sum();
    let saved = Saved { added: scan.added.clone(), jobs };
    // never write over what another scan left over
    let resume_path = match &scan.args.resume {
        Some(path) => path.clone(),
        None => resume::free_path(&scan.resume_path, &scan.plan_id),
    };
    if resume_path != scan.resume_path {
        eprintln!("note: {} holds what is left of another scan, so it was not overwritten", scan.resume_path);
    }
    match resume::write(&resume_path, &scan.plan_id, scan.plan.total, &saved) {
        Ok(()) => eprintln!(
            "{} still to do, saved to {1}; run the same command with --resume {1} to finish them",
            plural(left, "word", "words"),
            resume_path
        ),
        Err(e) => {
            eprintln!("error: could not write {resume_path}: {e}");
            return ExitCode::from(1);
        }
    }
    if write_failed { ExitCode::from(1) } else { ExitCode::from(2) }
}

pub fn finish(scan: &Scan, run: &Run, totals: &mut Totals, params_names: Option<&str>) -> ExitCode {
    let params_left = params_names.is_some_and(|list| params(scan, totals, list));
    let changed = compare_with(scan, run, totals);
    replay(scan, run);
    if scan.out == Out::Brief {
        print_brief(scan, run, totals);
    }
    let write_failed = !write_output(scan, totals);
    save_rest(scan, run, params_left, write_failed, changed)
}
