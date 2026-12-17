//! Result files: JSON, CSV or Markdown.

use crate::insight::{Endpoint, Form, priority_name};
use serde_json::json;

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
    pub status: u16,
    pub size: usize,
    pub words: usize,
    pub lines: usize,
    pub content_type: String,
    pub title: Option<String>,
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
    /// `wordlist`, `crawl` or `old-copy`.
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
    /// Every target, when more than one was scanned.
    pub targets: Vec<String>,
}

pub fn render(format: Format, summary: &Summary, records: &[Record]) -> String {
    match format {
        Format::Json => json_doc(summary, records),
        Format::Csv => csv(records),
        Format::Md => markdown(summary, records),
    }
}

fn record_json(r: &Record) -> serde_json::Value {
    json!({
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
    })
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
        },
        "results": results,
    });
    if !s.targets.is_empty() {
        doc["targets"] = json!(s.targets);
    }
    let mut out = serde_json::to_string_pretty(&doc).expect("a json value always serialises");
    out.push('\n');
    out
}

/// A cell that starts with = + - @ or a control character is read as a formula by
/// spreadsheets. Titles and redirects come from the target, so they get a leading quote.
fn defuse(cell: &str) -> String {
    if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{cell}") } else { cell.to_string() }
}

fn csv_cell(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

fn csv(records: &[Record]) -> String {
    let mut out = String::from("status,method,url,size,words,lines,type,title,redirect,confirmed,time_ms,priority,tags,found_params\r\n");
    for r in records {
        let cells = [
            r.status.to_string(),
            r.method.clone(),
            defuse(&r.url),
            r.size.to_string(),
            r.words.to_string(),
            r.lines.to_string(),
            r.content_type.clone(),
            defuse(r.title.as_deref().unwrap_or("")),
            defuse(r.redirect.as_deref().unwrap_or("")),
            r.confirmed.to_string(),
            r.time_ms.to_string(),
            priority_name(r.priority).to_string(),
            r.tags.join(" "),
            r.found_params.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(" "),
        ];
        out.push_str(&cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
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
            md_cell(&r.url),
            r.size,
            md_cell(r.title.as_deref().unwrap_or("")),
            md_cell(r.redirect.as_deref().unwrap_or("")),
            r.tags.join(" ")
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
