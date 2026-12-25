//! Result files: JSON, CSV or Markdown.

use crate::cause::{Causes, Suggestion, suggest};
use crate::engine::{DriftEvents, Evidence};
use crate::insight::{Endpoint, Form, priority_name};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Json,
    Csv,
    Md,
}

impl Format {
    /// The format a file name asks for, if its extension is one of ours.
    pub fn from_path(path: &str) -> Option<Format> {
        match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "json" => Some(Format::Json),
            "csv" => Some(Format::Csv),
            "md" | "markdown" => Some(Format::Md),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    pub method: String,
    pub url: String,
    /// The words sent, when the URL does not show them (a marker in the body or a header).
    pub input: Vec<String>,
    pub status: u16,
    pub size: usize,
    pub words: usize,
    pub lines: usize,
    pub content_type: String,
    pub title: Option<String>,
    /// The title without the word, numbers and ids, for `--compare` and for listing equal pages once.
    pub title_pattern: Option<String>,
    pub redirect: Option<String>,
    pub confirmed: bool,
    /// Milliseconds the first reply took.
    pub time_ms: u64,
    /// 3 high, 2 medium, 1 low.
    pub priority: u8,
    pub tags: Vec<&'static str>,
    pub tech: Vec<String>,
    pub forms: Vec<Form>,
    pub params: Vec<String>,
    pub allow: Vec<String>,
    pub api: Vec<Endpoint>,
    /// See `JobKind::found_by`.
    pub found_by: &'static str,
    /// Parameter names the page reacts to, with what gave them away (`--params`).
    pub found_params: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub target: String,
    pub words: usize,
    pub found: usize,
    pub shown: usize,
    pub hidden_by_filters: usize,
    pub not_found: usize,
    pub unstable: usize,
    pub unanswered: usize,
    pub not_tried: usize,
    /// Replies that were Cloudflare challenge or block pages (never counted as answers).
    pub challenged: u64,
    pub requests: u64,
    pub folders: usize,
    pub stopped: Option<String>,
    /// The `--compare` result, as it goes into the report.
    pub compare: Option<Value>,
    /// Every target, when more than one was scanned.
    pub targets: Vec<String>,
    /// Why the words that are not settled are not.
    pub causes: Causes,
    /// Hits that were taken back, with the evidence.
    pub withdrawn: Vec<WithdrawnRecord>,
    /// How much fuzztally had to adapt to the target.
    pub calibration: Calibration,
    /// What `--params` came to, when it was asked for.
    pub params: Option<Value>,
    /// Parameter names left without an answer.
    pub params_left: usize,
}

/// A hit that was taken back after a second look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithdrawnRecord {
    pub url: String,
    pub words: Vec<String>,
    pub reason: &'static str,
    pub first: Evidence,
    pub later: Option<Evidence>,
}

pub fn evidence_json(e: &Evidence) -> Value {
    json!({ "status": e.status, "size": e.size, "words": e.words, "lines": e.lines, "hash": format!("{:016x}", e.hash) })
}

impl WithdrawnRecord {
    pub fn json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("url".into(), json!(self.url));
        m.insert("words".into(), json!(self.words));
        m.insert("reason".into(), json!(self.reason));
        m.insert("first".into(), evidence_json(&self.first));
        if let Some(l) = &self.later {
            m.insert("later".into(), evidence_json(l));
        }
        Value::Object(m)
    }

    /// One line for --explain: the reason, then the two replies side by side.
    pub fn line(&self) -> String {
        let ev = |e: &Evidence| format!("HTTP {}, {} B, {} words, hash {:016x}", e.status, e.size, e.words, e.hash);
        match &self.later {
            Some(l) => format!("  {}  {}: first {}; second look {}", self.url, self.reason, ev(&self.first), ev(l)),
            None => format!("  {}  {}: first {}; a not-found page learned later matches it", self.url, self.reason, ev(&self.first)),
        }
    }
}

/// How much fuzztally had to adapt: the not-found pages it learned and the times the
/// target changed under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Calibration {
    /// Not-found kinds learned in all.
    pub learned: usize,
    pub from_calibration: usize,
    pub from_confirmation: usize,
    /// Learned, then dropped: it turned out to be a passing page.
    pub retired: usize,
    pub drift: DriftEvents,
}

impl Calibration {
    pub fn is_empty(&self) -> bool {
        self.learned == 0 && self.drift.total() == 0
    }

    /// `calibration: 3 not-found kinds learned (1 from calibration, 2 from confirmation); drift events: 2 (1 block page, 1 rate limit)`
    pub fn line(&self) -> String {
        let kinds = if self.learned == 1 { "1 not-found kind".to_string() } else { format!("{} not-found kinds", self.learned) };
        let mut line = format!("calibration: {kinds} learned");
        let mut from = Vec::new();
        if self.from_calibration > 0 {
            from.push(format!("{} from calibration", self.from_calibration));
        }
        if self.from_confirmation > 0 {
            from.push(format!("{} from confirmation", self.from_confirmation));
        }
        if self.retired > 0 {
            from.push(format!("{} retired as passing pages", self.retired));
        }
        if !from.is_empty() {
            line.push_str(&format!(" ({})", from.join(", ")));
        }
        let d = &self.drift;
        if d.total() == 0 {
            line.push_str("; drift events: none");
        } else {
            let mut parts = Vec::new();
            for (n, what) in [(d.block_page, "block page"), (d.rate_limit, "rate limit"), (d.page_changed, "page changed")] {
                if n > 0 {
                    parts.push(format!("{n} {what}"));
                }
            }
            line.push_str(&format!("; drift events: {} ({})", d.total(), parts.join(", ")));
        }
        line
    }

    pub fn json(&self) -> Value {
        json!({
            "not_found_kinds": self.learned,
            "from_calibration": self.from_calibration,
            "from_confirmation": self.from_confirmation,
            "retired": self.retired,
            "drift_events": {
                "total": self.drift.total(),
                "block_page": self.drift.block_page,
                "rate_limit": self.drift.rate_limit,
                "page_changed": self.drift.page_changed,
            },
        })
    }
}

impl Summary {
    /// What to do next, from the causes, the withdrawn hits and whether the scan stopped.
    pub fn suggestions(&self) -> Vec<Suggestion> {
        suggest(&self.causes, self.withdrawn.len(), self.found, self.stopped.is_some())
    }
}

pub fn suggestions_json(list: &[Suggestion]) -> Value {
    Value::Array(list.iter().map(|s| json!({ "action": s.action, "why": s.why })).collect())
}

pub fn render(format: Format, summary: &Summary, records: &[Record]) -> String {
    match format {
        Format::Json => json_doc(summary, records),
        Format::Csv => csv(records),
        Format::Md => markdown(summary, records),
    }
}

fn record_json(r: &Record) -> serde_json::Value {
    let mut doc = json!({
        "method": r.method,
        "url": r.url,
        "status": r.status,
        "size": r.size,
        "words": r.words,
        "lines": r.lines,
        "content_type": r.content_type,
        "title": r.title,
        "redirect": r.redirect,
        "confirmed": r.confirmed,
        "time_ms": r.time_ms,
        "priority": priority_name(r.priority),
        "tags": r.tags,
        "tech": r.tech,
        "forms": r.forms.iter().map(form_json).collect::<Vec<_>>(),
        "params": r.params,
        "allow": r.allow,
        "api": r.api.iter().map(|e| json!({ "method": e.method, "path": e.path, "params": e.params })).collect::<Vec<_>>(),
        "found_by": r.found_by,
        "found_params": r.found_params.iter().map(|(n, how)| json!({ "name": n, "how": how })).collect::<Vec<_>>(),
    });
    if !r.input.is_empty() {
        doc["input"] = json!(r.input);
    }
    if r.title_pattern != r.title {
        doc["title_pattern"] = json!(r.title_pattern);
    }
    doc
}

pub fn form_json(f: &Form) -> serde_json::Value {
    json!({ "method": f.method, "action": f.action, "inputs": f.inputs })
}

/// One hit as a single line of JSON, for `--jsonl`.
pub fn json_line(r: &Record) -> String {
    serde_json::to_string(&record_json(r)).expect("a json value always serialises")
}

fn json_doc(s: &Summary, records: &[Record]) -> String {
    let results: Vec<_> = records.iter().map(record_json).collect();
    let mut doc = json!({
        "tool": concat!("fuzztally ", env!("CARGO_PKG_VERSION")),
        "target": s.target,
        "summary": {
            "words": s.words,
            "found": s.found,
            "shown": s.shown,
            "hidden_by_filters": s.hidden_by_filters,
            "not_found": s.not_found,
            "unstable": s.unstable,
            "unanswered": s.unanswered,
            "not_tried": s.not_tried,
            "challenged": s.challenged,
            "requests": s.requests,
            "folders": s.folders,
            "stopped": s.stopped,
            "unfinished_causes": s.causes.json(),
            "withdrawn": s.withdrawn.iter().map(WithdrawnRecord::json).collect::<Vec<_>>(),
            "calibration": s.calibration.json(),
            "suggested_next": suggestions_json(&s.suggestions()),
        },
        "results": results,
    });
    if let Some(p) = &s.params {
        doc["summary"]["params"] = p.clone();
    }
    if let Some(c) = &s.compare {
        doc["compare"] = c.clone();
    }
    if !s.targets.is_empty() {
        doc["targets"] = json!(s.targets);
    }
    let mut out = serde_json::to_string_pretty(&doc).expect("a json value always serialises");
    out.push('\n');
    out
}

/// Text from the target, safe to show: no control characters, so a page cannot send escape
/// codes to the terminal, and none that are invisible or change the reading direction.
pub fn plain(s: &str) -> String {
    let hidden = |c: char| matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
    s.chars().map(|c| if c.is_control() || hidden(c) { ' ' } else { c }).collect()
}

/// A cell that starts with = + - @ or a control character is read as a formula by
/// spreadsheets. Titles and redirects come from the target, so they get a leading quote.
fn defuse(cell: &str) -> String {
    let cell = plain(cell);
    if cell.trim_start().starts_with(['=', '+', '-', '@']) { format!("'{cell}") } else { cell }
}

fn csv_cell(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) { format!("\"{}\"", cell.replace('"', "\"\"")) } else { cell.to_string() }
}

fn csv(records: &[Record]) -> String {
    let mut out =
        String::from("status,method,url,size,words,lines,type,title,redirect,confirmed,time_ms,priority,tags,found_params,input\r\n");
    for r in records {
        let cells = [
            r.status.to_string(),
            defuse(&r.method),
            defuse(&r.url),
            r.size.to_string(),
            r.words.to_string(),
            r.lines.to_string(),
            defuse(&r.content_type),
            defuse(r.title.as_deref().unwrap_or("")),
            defuse(r.redirect.as_deref().unwrap_or("")),
            r.confirmed.to_string(),
            r.time_ms.to_string(),
            priority_name(r.priority).to_string(),
            r.tags.join(" "),
            defuse(&r.found_params.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(" ")),
            defuse(&r.input.join(" ")),
        ];
        out.push_str(&cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

/// Text in a table cell. A backslash is escaped too, or `\|` from the site would end the cell.
fn md_cell(s: &str) -> String {
    plain(s).replace('\\', "\\\\").replace('|', "\\|").replace('<', "&lt;")
}

/// Text written by the site: shown as text, never as a link, a picture or HTML.
fn md_text(s: &str) -> String {
    md_cell(s).replace('[', "\\[").replace(']', "\\]").replace('`', "\\`").replace('*', "\\*")
}

fn markdown(s: &Summary, records: &[Record]) -> String {
    let mut out = format!("# fuzztally: {}\n\n", md_cell(&s.target));
    out.push_str(&format!(
        "{} words: {} found ({} shown), {} not found, {} unstable, {} unanswered, {} not tried. {} requests.\n\n",
        s.words, s.found, s.shown, s.not_found, s.unstable, s.unanswered, s.not_tried, s.requests
    ));
    if let Some(why) = &s.stopped {
        out.push_str(&format!("Stopped: {}\n\n", md_cell(why)));
    }
    out.push_str("| Status | URL | Size | Title | Redirect | Tags |\n|---|---|---|---|---|---|\n");
    for r in records {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            r.status,
            md_cell(&if r.input.is_empty() { r.url.clone() } else { format!("{}  [{}]", r.url, r.input.join(" ")) }),
            r.size,
            md_text(r.title.as_deref().unwrap_or("")),
            md_text(r.redirect.as_deref().unwrap_or("")),
            format!("{}{}", r.tags.join(" "), if r.confirmed { "" } else { " (not fully confirmed)" }).trim_start()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(title: &str) -> Record {
        Record {
            method: "GET".into(),
            url: "https://s.test/admin".into(),
            status: 200,
            size: 1234,
            words: 10,
            lines: 3,
            content_type: "text/html".into(),
            title: Some(title.into()),
            title_pattern: Some(title.into()),
            redirect: None,
            confirmed: true,
            time_ms: 42,
            ..Record::default()
        }
    }

    #[test]
    fn format_from_extension() {
        assert_eq!(Format::from_path("out.JSON"), Some(Format::Json));
        assert_eq!(Format::from_path("a/b.csv"), Some(Format::Csv));
        assert_eq!(Format::from_path("r.md"), Some(Format::Md));
        assert_eq!(Format::from_path("r.txt"), None);
        assert_eq!(Format::from_path("noext"), None);
    }

    #[test]
    fn json_is_valid_and_complete() {
        let s = Summary { target: "https://s.test/TALLY".into(), words: 5, found: 1, shown: 1, ..Summary::default() };
        let text = render(Format::Json, &s, &[rec("Admin \"login\"")]);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["summary"]["words"], 5);
        assert_eq!(v["results"][0]["title"], "Admin \"login\"");
        assert_eq!(v["results"][0]["redirect"], serde_json::Value::Null);
        assert!(v["summary"]["stopped"].is_null());
        assert_eq!(v["results"][0]["time_ms"], 42);
        assert!(v.get("targets").is_none(), "only with several targets");
        let line = json_line(&rec("x"));
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&line).unwrap()["url"], "https://s.test/admin");
    }

    #[test]
    fn csv_quotes_and_defuses_formulas() {
        let text = render(Format::Csv, &Summary::default(), &[rec("=HYPERLINK(\"http://evil\")"), rec("a, b")]);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert!(lines[0].starts_with("status,method,url"));
        assert!(lines[1].contains("\"'=HYPERLINK(\"\"http://evil\"\")\""), "{}", lines[1]);
        assert!(lines[2].contains("\"a, b\""), "{}", lines[2]);
    }

    #[test]
    fn markdown_escapes_pipes_and_newlines() {
        let text = render(Format::Md, &Summary::default(), &[rec("a|b\nc")]);
        assert!(text.contains("a\\|b c"), "{text}");
    }
}
