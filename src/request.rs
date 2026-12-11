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
            headers: self
                .headers
                .iter()
                .map(|(k, v)| (substitute(k, assignment), substitute(v, assignment)))
                .collect(),
            body: self.body.as_deref().map(|b| substitute(b, assignment)),
        }
    }
}

/// Parses `Name: value`. The name must be non-empty with no spaces.
pub fn parse_header(raw: &str) -> Result<(String, String), String> {
    let (name, value) = raw
        .split_once(':')
        .ok_or_else(|| format!("header '{raw}' needs the form 'Name: value'"))?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(format!("header '{raw}' has an empty or invalid name"));
    }
    Ok((name.to_string(), value.trim().to_string()))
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
}
