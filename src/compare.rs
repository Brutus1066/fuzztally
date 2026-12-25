//! `--compare`: what is different from an earlier scan's JSON report.
//!
//! A page is only called gone when this scan asked for it and got the site's not-found
//! answer. One that could not be asked, was not asked or is hidden by a filter is listed
//! as unknown, so a timeout never reads as a page that was taken down.

use crate::normalize::readable;
use crate::output::Record;
use serde_json::{Value, json};
use std::collections::HashMap;

/// What tells one hit from another: the method, the URL, and the words where the URL does
/// not show them (a marker in the body or a header).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub method: String,
    pub url: String,
    pub input: Vec<String>,
}

impl Key {
    pub fn of(r: &Record) -> Key {
        Key { method: r.method.clone(), url: r.url.clone(), input: r.input.clone() }
    }

    /// The URL, with the words in square brackets when it cannot show them.
    pub fn place(&self) -> String {
        let method = if self.method == "GET" { String::new() } else { format!("{} ", self.method) };
        let input = if self.input.is_empty() { String::new() } else { format!("  [{}]", self.input.join(" ")) };
        format!("{method}{}{input}", self.url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Old {
    key: Key,
    status: u16,
    size: usize,
    title: Option<String>,
    title_pattern: Option<String>,
    redirect: Option<String>,
    tags: Vec<String>,
}

/// The hits of an earlier scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub target: String,
    /// Words the earlier scan has no answer for, or found and hid by its filters.
    pub incomplete: usize,
    hits: Vec<Old>,
}

/// Reads the JSON report of an earlier scan (`-o report.json`). `needs_input` says that
/// this scan's hits are told apart by their words, which the report must then have.
pub fn parse(text: &str, needs_input: bool) -> Result<Baseline, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("not a JSON report ({e})"))?;
    let ours = doc["tool"].as_str().is_some_and(|t| t.starts_with("fuzztally "));
    let Some(results) = doc["results"].as_array().filter(|_| ours) else {
        return Err("not a report written by fuzztally with -o (--brief and --jsonl output cannot be compared)".into());
    };
    let mut hits = Vec::new();
    for r in results {
        let text = |name: &str| r[name].as_str().map(str::to_string);
        let strings = |name: &str| -> Vec<String> {
            r[name].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let (Some(method), Some(url), Some(status)) = (text("method"), text("url"), r["status"].as_u64()) else {
            return Err("a result in the report has no method, url or status".into());
        };
        let input = strings("input");
        if needs_input && input.is_empty() {
            return Err("the report does not say which word gave each hit, so its hits cannot be matched to this scan \
                 (the marker is not in the URL; reports made before 0.9.0 do not have the words). Scan once with -o to make a new one"
                .into());
        }
        hits.push(Old {
            key: Key { method, url, input },
            status: status as u16,
            size: r["size"].as_u64().unwrap_or(0) as usize,
            title: text("title").map(|t| readable(&t)),
            // written only when it is not the title itself; before 1.1.0 the title was the pattern
            title_pattern: if r.get("title_pattern").is_some() { text("title_pattern") } else { text("title") },
            redirect: text("redirect"),
            tags: strings("tags"),
        });
    }
    let count = |name: &str| doc["summary"][name].as_u64().unwrap_or(0) as usize;
    let incomplete = count("unanswered") + count("unstable") + count("not_tried") + count("hidden_by_filters");
    Ok(Baseline { incomplete, target: doc["target"].as_str().unwrap_or("").to_string(), hits })
}

/// How this scan ended for something the earlier one found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Now {
    /// Asked, and answered as not found.
    NotFound,
    /// Asked, with no usable answer.
    Unanswered(String),
    /// Found, but left out by this scan's filters.
    Hidden,
    /// No request of this scan was for it.
    NotAsked,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub new: Vec<(Key, u16)>,
    /// With what differs, like `status 403 -> 200`.
    pub changed: Vec<(Key, String)>,
    pub gone: Vec<Key>,
    /// Found before, and this scan cannot say whether it is still there; with why.
    pub unknown: Vec<(Key, String)>,
}

/// Sizes of the same page vary a little (timestamps, tokens), so only a difference of more
/// than 32 bytes and more than a twentieth counts.
fn size_differs(a: usize, b: usize) -> bool {
    let d = a.abs_diff(b);
    d > 32 && d * 20 > a.max(b)
}

fn differences(old: &Old, new: &Record) -> Vec<String> {
    let mut out = Vec::new();
    if old.status != new.status {
        out.push(format!("status {} -> {}", old.status, new.status));
    }
    if old.redirect != new.redirect {
        let show = |r: &Option<String>| r.clone().unwrap_or_else(|| "none".into());
        out.push(format!("redirect {} -> {}", show(&old.redirect), show(&new.redirect)));
    }
    if old.title_pattern != new.title_pattern {
        let show = |t: &Option<String>| t.as_ref().map_or("none".into(), |t| format!("\"{t}\""));
        out.push(format!("title {} -> {}", show(&old.title), show(&new.title)));
    }
    if size_differs(old.size, new.size) {
        out.push(format!("size {} -> {} B", old.size, new.size));
    }
    let added: Vec<&str> = new.tags.iter().copied().filter(|t| !old.tags.iter().any(|o| o == t)).collect();
    if !added.is_empty() {
        out.push(format!("now tagged {}", added.join(", ")));
    }
    let removed: Vec<&str> = old.tags.iter().map(String::as_str).filter(|t| !new.tags.contains(t)).collect();
    if !removed.is_empty() {
        out.push(format!("no longer tagged {}", removed.join(", ")));
    }
    out
}

/// Compares this scan's hits with the earlier ones. `fate` says how this scan ended for
/// an earlier hit that is not among them.
pub fn diff(base: &Baseline, records: &[Record], fate: impl Fn(&Key) -> Now) -> Diff {
    let before: HashMap<&Key, &Old> = base.hits.iter().map(|h| (&h.key, h)).collect();
    let mut out = Diff::default();
    let mut found = std::collections::HashSet::new();
    for r in records {
        let key = Key::of(r);
        match before.get(&key) {
            None => out.new.push((key.clone(), r.status)),
            Some(old) => {
                let what = differences(old, r);
                if !what.is_empty() {
                    out.changed.push((key.clone(), what.join(", ")));
                }
            }
        }
        found.insert(key);
    }
    for old in base.hits.iter().filter(|h| !found.contains(&h.key)) {
        let key = old.key.clone();
        match fate(&key) {
            Now::NotFound => out.gone.push(key),
            Now::Unanswered(why) => out.unknown.push((key, why)),
            Now::Hidden => out.unknown.push((key, "hidden by your filters".into())),
            Now::NotAsked => out.unknown.push((key, "not asked in this scan".into())),
        }
    }
    out
}

impl Diff {
    /// Something is new, different or gone.
    pub fn is_changed(&self) -> bool {
        !(self.new.is_empty() && self.changed.is_empty() && self.gone.is_empty())
    }

    /// The report printed under the summary; `clean` removes control characters from
    /// text that came from the site.
    pub fn text(&self, path: &str, clean: impl Fn(&str) -> String) -> String {
        let mut out = format!(
            "compared with {path}: {} new, {} changed, {} gone, {} unknown\n",
            self.new.len(),
            self.changed.len(),
            self.gone.len(),
            self.unknown.len()
        );
        for (k, status) in &self.new {
            out.push_str(&clean(&format!("  new      {status}  {}", k.place())));
            out.push('\n');
        }
        for (k, what) in &self.changed {
            out.push_str(&clean(&format!("  changed  {}  ({what})", k.place())));
            out.push('\n');
        }
        for k in &self.gone {
            out.push_str(&clean(&format!("  gone     {}  (now answered as not found)", k.place())));
            out.push('\n');
        }
        for (k, why) in &self.unknown {
            out.push_str(&clean(&format!("  unknown  {}  ({why})", k.place())));
            out.push('\n');
        }
        out
    }

    pub fn json(&self, path: &str) -> Value {
        let key = |k: &Key| {
            let mut m = json!({ "method": k.method, "url": k.url });
            if !k.input.is_empty() {
                m["input"] = json!(k.input);
            }
            m
        };
        let with = |k: &Key, name: &str, v: Value| {
            let mut m = key(k);
            m[name] = v;
            m
        };
        json!({
            "with": path,
            "new": self.new.iter().map(|(k, s)| with(k, "status", json!(s))).collect::<Vec<_>>(),
            "changed": self.changed.iter().map(|(k, w)| with(k, "what", json!(w))).collect::<Vec<_>>(),
            "gone": self.gone.iter().map(key).collect::<Vec<_>>(),
            "unknown": self.unknown.iter().map(|(k, w)| with(k, "why", json!(w))).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(url: &str, status: u16, size: usize) -> Record {
        Record { method: "GET".into(), url: url.into(), status, size, ..Record::default() }
    }

    fn base(records: &[Record]) -> Baseline {
        let doc = crate::output::render(crate::output::Format::Json, &Default::default(), records);
        parse(&doc, false).expect("our own report reads back")
    }

    #[test]
    fn new_changed_and_gone() {
        let before = base(&[rec("/a", 200, 100), rec("/b", 403, 10), rec("/c", 200, 5)]);
        let d = diff(&before, &[rec("/a", 200, 100), rec("/b", 200, 10), rec("/d", 200, 1)], |_| Now::NotFound);
        assert_eq!(d.new.len(), 1);
        assert_eq!(d.new[0].0.url, "/d");
        assert_eq!(d.changed, vec![(Key::of(&rec("/b", 0, 0)), "status 403 -> 200".to_string())]);
        assert_eq!(d.gone, vec![Key::of(&rec("/c", 0, 0))]);
        assert!(d.unknown.is_empty() && d.is_changed());
    }

    #[test]
    fn a_title_changes_only_when_more_than_the_word_or_a_number_does() {
        let page =
            |title: &str, pattern: &str| Record { title: Some(title.into()), title_pattern: Some(pattern.into()), ..rec("/w", 200, 10) };
        let new = [page("Index of /w at 12:31", "Index of \0w at 0:0")];
        assert!(!diff(&base(&[page("Index of /w at 09:02", "Index of \0w at 0:0")]), &new, |_| Now::NotFound).is_changed());
        // a report of 1.0.0 holds only the pattern, as the title
        let old =
            Record { title: Some("Index of \0w at 0:0".into()), title_pattern: Some("Index of \0w at 0:0".into()), ..rec("/w", 200, 10) };
        assert!(!diff(&base(&[old]), &new, |_| Now::NotFound).is_changed());
        let d = diff(&base(&[page("Welcome", "Welcome")]), &new, |_| Now::NotFound);
        assert_eq!(d.changed[0].1, "title \"Welcome\" -> \"Index of /w at 12:31\"");
        // the word was `title` itself: no pattern, but a title
        let odd = Record { title_pattern: None, ..page("Titles", "") };
        assert!(!diff(&base(std::slice::from_ref(&odd)), std::slice::from_ref(&odd), |_| Now::NotFound).is_changed());
    }

    #[test]
    fn a_page_without_an_answer_is_not_gone() {
        let before = base(&[rec("/a", 200, 100)]);
        for fate in [Now::Unanswered("timed out".into()), Now::Hidden, Now::NotAsked] {
            let d = diff(&before, &[], |_| fate.clone());
            assert!(d.gone.is_empty() && d.unknown.len() == 1 && !d.is_changed(), "{fate:?}");
        }
    }

    #[test]
    fn small_size_differences_are_not_changes() {
        let before = base(&[rec("/a", 200, 1000), rec("/b", 200, 1000), rec("/c", 200, 20)]);
        let d = diff(&before, &[rec("/a", 200, 1040), rec("/b", 200, 1100), rec("/c", 200, 40)], |_| Now::NotFound);
        assert_eq!(d.changed.len(), 1, "{:?}", d.changed);
        assert_eq!(d.changed[0].0.url, "/b");
    }

    #[test]
    fn hits_with_the_same_url_are_told_apart_by_their_words() {
        let hit = |w: &str| Record { input: vec![w.into()], ..rec("/login", 200, 10) };
        let doc = crate::output::render(crate::output::Format::Json, &Default::default(), &[hit("admin")]);
        let before = parse(&doc, true).unwrap();
        let d = diff(&before, &[hit("root")], |_| Now::NotFound);
        assert_eq!((d.new.len(), d.gone.len()), (1, 1));
    }

    #[test]
    fn only_a_fuzztally_report_is_read() {
        for bad in ["", "[]", "{\"results\": []}", "{\"tool\": \"other 1.0\", \"results\": []}", "{\"tool\": \"fuzztally 0.8.0\"}"] {
            assert!(parse(bad, false).is_err(), "{bad:?}");
        }
        let old = "{\"tool\": \"fuzztally 0.8.0\", \"results\": [{\"method\": \"POST\", \"url\": \"/l\", \"status\": 200}]}";
        assert!(parse(old, false).is_ok());
        assert!(parse(old, true).unwrap_err().contains("0.9.0"));
    }
}
