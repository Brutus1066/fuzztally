//! The request template (method, URL, headers, body) and building a request from words.

use crate::marker::{contains, substitute};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl Template {
    /// True if `name` appears in the method, URL, any header name or value, or the body.
    pub fn uses(&self, name: &str) -> bool {
        contains(&self.method, name)
            || contains(&self.url, name)
            || self.headers.iter().any(|(k, v)| contains(k, name) || contains(v, name))
            || self.body.as_deref().is_some_and(|b| contains(b, name))
    }

    pub fn build(&self, assignment: &[(&str, &str)]) -> Request {
        Request {
            method: substitute(&self.method, assignment),
            url: substitute(&self.url, assignment),
            headers: self.headers.iter().map(|(k, v)| (substitute(k, assignment), substitute(v, assignment))).collect(),
            body: self.body.as_deref().map(|b| substitute(b, assignment)),
        }
    }
}

/// Parses `Name: value`. The name must be non-empty with no spaces.
pub fn parse_header(raw: &str) -> Result<(String, String), String> {
    let (name, value) = raw.split_once(':').ok_or_else(|| format!("header '{raw}' needs the form 'Name: value'"))?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(format!("header '{raw}' has an empty or invalid name"));
    }
    Ok((name.to_string(), value.trim().to_string()))
}

/// Headers in a saved request that are not sent as written: the client sets them itself
/// (the length changes when a word is put in, and replies must not come compressed, as
/// they are compared as text).
const SET_BY_CLIENT: &[&str] =
    &["content-length", "connection", "keep-alive", "proxy-connection", "transfer-encoding", "accept-encoding", "upgrade", "te"];

/// A raw HTTP request, as Burp, ZAP or a browser's "copy as raw" saves it, read into a
/// template. Returns the template and the names of the headers left out.
///
/// The URL is the request target when that is absolute, else `scheme://Host` plus the
/// target. Line endings may be `\r\n` or `\n`; the body is everything after the first
/// blank line, as it is.
pub fn parse_raw(text: &str, scheme: &str) -> Result<(Template, Vec<String>), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (head, body) = match (text.find("\r\n\r\n"), text.find("\n\n")) {
        (Some(a), Some(b)) if b < a => (&text[..b], &text[b + 2..]),
        (Some(a), _) => (&text[..a], &text[a + 4..]),
        (None, Some(b)) => (&text[..b], &text[b + 2..]),
        (None, None) => (text, ""),
    };
    let mut lines = head.lines().map(|l| l.trim_end_matches('\r'));
    let first = lines.find(|l| !l.trim().is_empty()).ok_or("the request file is empty")?;
    // the target is all between the method and the version: some tools save it with spaces
    let line = first.trim();
    let line = line.rsplit_once(char::is_whitespace).filter(|(_, v)| v.starts_with("HTTP/")).map_or(line, |(l, _)| l.trim_end());
    let Some((method, target)) = line.split_once(char::is_whitespace).map(|(m, t)| (m, t.trim_start())) else {
        return Err(format!("the first line '{first}' is not a request line like 'GET /path HTTP/1.1'"));
    };
    let mut headers = Vec::new();
    let mut host = None;
    let mut dropped = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (k, v) = parse_header(line).map_err(|e| format!("in the request file: {e}"))?;
        let lower = k.to_ascii_lowercase();
        if lower == "host" {
            host = Some(v);
        } else if SET_BY_CLIENT.contains(&lower.as_str()) {
            dropped.push(k);
        } else {
            headers.push((k, v));
        }
    }
    let url = if target.starts_with("http://") || target.starts_with("https://") {
        target.to_string()
    } else {
        let host = host.ok_or("the request file has no Host header and a path without a host; put the full URL in the first line")?;
        if !target.starts_with('/') {
            return Err(format!("the request target '{target}' must start with / or be a full URL"));
        }
        format!("{scheme}://{host}{target}")
    };
    let body = (!body.is_empty()).then(|| body.to_string());
    Ok((Template { method: method.to_string(), url, headers, body }, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl() -> Template {
        Template {
            method: "POST".into(),
            url: "https://x.test/PATH".into(),
            headers: vec![("X-Tok".into(), "TOKEN".into())],
            body: Some("user=NAME".into()),
        }
    }

    #[test]
    fn uses_finds_each_place() {
        let t = tpl();
        assert!(t.uses("PATH"));
        assert!(t.uses("TOKEN"));
        assert!(t.uses("NAME"));
        assert!(!t.uses("OTHER"));
        let m = Template { method: "METHOD".into(), url: "u".into(), headers: vec![], body: None };
        assert!(m.uses("METHOD"));
        let hk = Template { method: "GET".into(), url: "u".into(), headers: vec![("HKEY".into(), "v".into())], body: None };
        assert!(hk.uses("HKEY"));
    }

    #[test]
    fn builds_in_every_place() {
        let r = tpl().build(&[("PATH", "admin"), ("TOKEN", "t1"), ("NAME", "bob")]);
        assert_eq!(r.url, "https://x.test/admin");
        assert_eq!(r.headers[0].1, "t1");
        assert_eq!(r.body.as_deref(), Some("user=bob"));
    }

    #[test]
    fn header_parsing() {
        assert_eq!(parse_header("A: b: c").unwrap(), ("A".into(), "b: c".into()));
        assert!(parse_header("nocolon").is_err());
        assert!(parse_header(": v").is_err());
        assert!(parse_header("Bad Name: v").is_err());
    }

    #[test]
    fn raw_requests_from_burp() {
        let raw = "POST /api/login?x=TALLY HTTP/1.1\r\nHost: shop.test:8443\r\nContent-Length: 27\r\nAccept-Encoding: gzip, br\r\nCookie: s=1\r\nContent-Type: application/json\r\n\r\n{\"user\":\"TALLY\",\"p\":\"x\"}";
        let (t, dropped) = parse_raw(raw, "https").unwrap();
        assert_eq!(t.method, "POST");
        assert_eq!(t.url, "https://shop.test:8443/api/login?x=TALLY");
        assert_eq!(t.headers, vec![("Cookie".into(), "s=1".into()), ("Content-Type".into(), "application/json".into())]);
        assert_eq!(t.body.as_deref(), Some("{\"user\":\"TALLY\",\"p\":\"x\"}"));
        assert_eq!(dropped, vec!["Content-Length", "Accept-Encoding"]);
        // \n line endings, no body, an absolute target, http
        let (t, _) = parse_raw("GET http://h.test/TALLY HTTP/1.1\nHost: other\n\n", "https").unwrap();
        assert_eq!((t.url.as_str(), t.body), ("http://h.test/TALLY", None));
        let (t, _) = parse_raw("GET /TALLY HTTP/2\nHost: h.test\n", "http").unwrap();
        assert_eq!(t.url, "http://h.test/TALLY");
        // the body keeps its own blank lines
        let (t, _) = parse_raw("POST / HTTP/1.1\nHost: h\n\na\n\nb", "https").unwrap();
        assert_eq!(t.body.as_deref(), Some("a\n\nb"));
    }

    #[test]
    fn bad_raw_requests() {
        assert!(parse_raw("", "https").unwrap_err().contains("empty"));
        assert!(parse_raw("GET\n", "https").unwrap_err().contains("not a request line"));
        assert!(parse_raw("GET /x HTTP/1.1\nAccept: */*\n", "https").unwrap_err().contains("no Host header"));
        assert!(parse_raw("GET x HTTP/1.1\nHost: h\n", "https").unwrap_err().contains("must start with /"));
        assert!(parse_raw("GET /x HTTP/1.1\nnot a header\n", "https").unwrap_err().contains("in the request file"));
    }

    #[test]
    fn a_space_in_the_request_target() {
        let (t, _) = parse_raw("GET /old site/TALLY?q=a b HTTP/1.1\r\nHost: h.test\r\n\r\n", "http").unwrap();
        assert_eq!(t.url, "http://h.test/old site/TALLY?q=a b");
    }
}
