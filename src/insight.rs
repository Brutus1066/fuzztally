//! What a found page says about itself: technology, forms, parameters, tags worth a
//! look, the links it names and the endpoints an API description lists. It only reads the
//! reply already received, so it costs no requests. Secrets are reported by kind, never
//! by value.

use crate::harvest::{html_links, resolve};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::{Yaml, YamlLoader};

/// Reply headers that say something about the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub server: Option<String>,
    pub powered_by: Option<String>,
    pub generator: Option<String>,
    pub www_authenticate: Option<String>,
    /// Names only, never values.
    pub cookies: Vec<String>,
    pub allow: Option<String>,
    /// Every reply header, names in lower case, for `header.NAME` filters. Not written
    /// to any output.
    pub all: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    pub method: String,
    pub action: String,
    pub inputs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Endpoint {
    /// Upper case, as in the description.
    pub method: String,
    /// The path on this site, with `{name}` placeholders kept.
    pub path: String,
    pub params: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub tags: Vec<&'static str>,
    pub tech: Vec<String>,
    pub forms: Vec<Form>,
    /// Parameter names seen in links on the page.
    pub params: Vec<String>,
    /// Same-site URLs the page names, without query or fragment.
    pub links: Vec<String>,
    /// URLs of the files a leftover file names (see `leftover`).
    pub leftover: Vec<String>,
    /// Endpoints of an OpenAPI or Swagger description.
    pub api: Vec<Endpoint>,
    /// Methods an OPTIONS request listed (only with --options).
    pub allow: Vec<String>,
}

const MAX_LINKS: usize = 1000;
const MAX_FORMS: usize = 10;
const MAX_NAMES: usize = 40;
const MAX_ENDPOINTS: usize = 500;
const MAX_PATH: usize = 500;
const MAX_TEXT: usize = 120;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("a valid pattern")
}

static FORM: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<form\b([^>]*)>(.*?)(?:</form\s*>|$)"));
static FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<(?:input|select|textarea)\b([^>]*)>"));
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)([^\s"'<>/=]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#));
static GENERATOR: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)<meta\b[^>]*\bname\s*=\s*["']generator["'][^>]*>"#));
static STRINGS: LazyLock<Regex> = LazyLock::new(|| re(r#""((?:[^"\\\r\n]|\\.)*)"|'((?:[^'\\\r\n]|\\.)*)'|`((?:[^`\\]|\\.)*)`"#));
static TEMPLATE_PART: LazyLock<Regex> = LazyLock::new(|| re(r"\$\{[^}]*\}|\{[^{}/]*\}"));
static PATHISH: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:/|\./|api/|v[0-9]+/)[A-Za-z0-9_.~%@!$&()+,;=:\-/]+(?:\?[^\s]*)?$"));
static SOURCE_MAP: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*//[#@]\s*sourceMappingURL=(\S+)\s*$"));
static COMPOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s+(?:image|build):"));
static URL_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"<url-pattern>\s*(/[^<*\s]+)\s*</url-pattern>"));
static ENV_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(?:export )?[A-Z][A-Z0-9_]{2,}=.*$"));
static ENV_SECRET: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^(?:export )?[A-Z0-9_]*(?:KEY|SECRET|PASS|TOKEN|DATABASE_URL|DB_)[A-Z0-9_]*=.+$"));

/// Names a planted web shell gives itself on its own page. Finding one on your own site
/// means someone else is already using it. Compared with the lower-cased body.
const WEBSHELL_MARKS: &[&str] = &["c99shell", "r57shell", "b374k", "p0wny@shell", "wso shell", "indoxploit", "webshell by "];

static NODE_SERVER_MODULE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\brequire\(\s*['"](?:child_process|fs|express|mongoose|mysql2?|pg|http|https|net|crypto)['"]\s*\)"#));

/// How many different signs of server-side Node code a body shows. Client bundles rarely
/// have two of these; a server file served by mistake has several.
fn node_signs(body: &str) -> usize {
    [NODE_SERVER_MODULE.is_match(body), body.contains("app.listen("), body.contains("process.env."), body.contains("express()")]
        .iter()
        .filter(|b| **b)
        .count()
}

/// (tag, pattern) for secrets. The match itself is never kept.
static SECRETS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("private-key", re(r"-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP |ENCRYPTED )?PRIVATE KEY(?: BLOCK)?-----")),
        ("aws-key", re(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
        ("google-api-key", re(r"\bAIza[0-9A-Za-z_\-]{35}")),
        ("github-token", re(r"\bgh[pousr]_[A-Za-z0-9]{36}")),
        ("stripe-secret-key", re(r"\bsk_live_[A-Za-z0-9]{20,}")),
        ("anthropic-key", re(r"\bsk-ant-[A-Za-z0-9_\-]{24,}")),
        ("openai-key", re(r"\bsk-(?:proj|svcacct)-[A-Za-z0-9_\-]{24,}")),
        ("gitlab-token", re(r"\bglpat-[A-Za-z0-9_\-]{20,}")),
        ("npm-token", re(r"\bnpm_[A-Za-z0-9]{36}")),
        ("password-hashes", re(r"(?m)^[^\s:<>]{1,64}:(?:\$apr1\$|\$2[aby]\$|\$[156]\$|\{SHA\})[A-Za-z0-9./+=$]{10,}")),
        ("password-hashes", re(r"(?m)^# -FrontPage-\s*$")),
        ("slack-token", re(r"\bxox[abprs]-[A-Za-z0-9-]{10,}")),
        ("jwt", re(r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}")),
    ]
});

static PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)(?:db_password|passwd|password|secret_key)['"]?\s*(?:=|=>|:)\s*['"]([^'"\s<>{}]{4,})['"]"#));
/// What stands behind `password:` in translations, form rules and type descriptions.
const NOT_A_PASSWORD: &[&str] =
    &["password", "passwd", "passwort", "required", "string", "text", "null", "undefined", "current-password", "new-password", "confirm"];

/// Whether a password is written out in the page.
fn has_password(body: &str) -> bool {
    PASSWORD
        .captures_iter(body)
        .any(|c| !NOT_A_PASSWORD.contains(&c[1].trim_end_matches([':', '*', '.', '?', '!']).to_lowercase().as_str()))
}

/// (tag, text that shows it). Lower case is compared with the lower-cased body.
const MARKS: &[(&str, &str)] = &[
    ("directory-listing", "<title>index of /"),
    ("directory-listing", "<title>directory listing for "),
    ("stack-trace", "traceback (most recent call last)"),
    ("stack-trace", "<b>fatal error</b>:"),
    ("stack-trace", "<b>warning</b>:  "),
    ("stack-trace", "werkzeug debugger"),
    ("stack-trace", "server error in '/' application"),
    ("stack-trace", "whoops, looks like something went wrong"),
    ("stack-trace", "\tat java."),
    ("stack-trace", "\tat org."),
    ("debug-page", "you're seeing this error because you have <code>debug = true</code>"),
    ("phpinfo", "<title>phpinfo()</title>"),
    // since PHP 7.3: <title>PHP 8.2.7 - phpinfo()</title>
    ("phpinfo", " - phpinfo()</title>"),
    ("server-status", "<title>apache status</title>"),
    ("default-page", "<title>welcome to nginx!</title>"),
    ("default-page", "apache2 ubuntu default page"),
    ("default-page", "<title>iis windows server</title>"),
    ("database-dump", "-- mysql dump"),
    ("database-dump", "-- postgresql database dump"),
    ("database-dump", "-- mariadb dump"),
    ("debug-page", "<h1>application trace</h1>"),
    ("debug-page", "error log for <span id=\"applicationname\""),
    ("directory-listing", "<h1>directory listing for "),
    ("frontpage", "vti_encoding:sr|"),
    ("api-docs", "swagger-ui"),
    ("api-docs", "<redoc "),
    ("graphql", "graphiql"),
    ("graphql", "graphql playground"),
    ("graphql", "must provide query string"),
];

const HIGH: &[&str] = &[
    "private-key",
    "aws-key",
    "google-api-key",
    "github-token",
    "stripe-secret-key",
    "slack-token",
    "anthropic-key",
    "openai-key",
    "gitlab-token",
    "npm-token",
    "password-hashes",
    "terraform-state",
    "svn-repository",
    "cvs-repository",
    "password-in-page",
    "env-file",
    "git-repository",
    "database-dump",
    "database-file",
    "phpinfo",
    "directory-listing",
    "php-source",
    "possible-webshell",
];
const MEDIUM: &[&str] = &[
    "jwt",
    "ds-store",
    "agent-config",
    "compose-file",
    "actuator",
    "stack-trace",
    "debug-page",
    "server-status",
    "api-description",
    "api-docs",
    "graphql",
    "login-form",
    "upload-form",
    "auth-required",
    "archive",
    "source-map",
    "node-source",
];

/// 3 high, 2 medium, 1 low. From the tags, and from the status when no tag says more.
pub fn priority(status: u16, facts: &Facts) -> u8 {
    if facts.tags.iter().any(|t| HIGH.contains(t)) {
        3
    } else if facts.tags.iter().any(|t| MEDIUM.contains(t)) || matches!(status, 401 | 403 | 500..=599) {
        2
    } else {
        1
    }
}

pub fn priority_name(p: u8) -> &'static str {
    match p {
        3 => "high",
        2 => "medium",
        _ => "low",
    }
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

/// The named attributes of a tag's inside.
fn attributes(inside: &str) -> Vec<(String, String)> {
    ATTRIBUTE
        .captures_iter(inside)
        .filter_map(|c| {
            let value = c.get(2).or(c.get(3)).or(c.get(4))?;
            Some((c[1].to_ascii_lowercase(), value.as_str().replace("&amp;", "&")))
        })
        .collect()
}

fn attr<'a>(list: &'a [(String, String)], name: &str) -> Option<&'a str> {
    list.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// Forms, and whether any has a password or a file field (fields outside forms count too).
fn forms(body: &str) -> (Vec<Form>, bool, bool) {
    let out = FORM
        .captures_iter(body)
        .take(MAX_FORMS)
        .map(|c| {
            let a = attributes(&c[1]);
            let mut inputs = Vec::new();
            for f in FIELD.captures_iter(&c[2]) {
                if let Some(n) = attr(&attributes(&f[1]), "name")
                    && inputs.len() < MAX_NAMES
                {
                    inputs.push(clip(n));
                }
            }
            Form {
                method: clip(&attr(&a, "method").unwrap_or("get").to_ascii_uppercase()),
                action: clip(attr(&a, "action").unwrap_or("")),
                inputs,
            }
        })
        .collect();
    let kinds: Vec<String> =
        FIELD.captures_iter(body).filter_map(|f| attr(&attributes(&f[1]), "type").map(str::to_ascii_lowercase)).collect();
    (out, kinds.iter().any(|k| k == "password"), kinds.iter().any(|k| k == "file"))
}

/// Strings in a script or JSON that look like paths on a site.
fn path_strings(text: &str) -> impl Iterator<Item = String> {
    STRINGS.captures_iter(text).filter_map(|c| {
        let s = c.get(1).or(c.get(2)).or(c.get(3))?.as_str().replace("\\/", "/");
        if s.len() < 2 || s.len() > 200 || s.starts_with("//") {
            return None;
        }
        let s = TEMPLATE_PART.replace_all(&s, "1").into_owned();
        (s.starts_with("http://") || s.starts_with("https://") || PATHISH.is_match(&s)).then_some(s)
    })
}

/// A path with its `{name}` parts filled in, so that it can be asked for.
pub fn filled(path: &str) -> String {
    TEMPLATE_PART.replace_all(path, "1").into_owned()
}

/// Query parameter names in a link.
fn query_names(link: &str) -> impl Iterator<Item = &str> {
    let q = link.split_once('?').map_or("", |(_, q)| q);
    let q = q.split('#').next().unwrap_or("");
    q.split('&')
        .filter_map(|kv| kv.split('=').next())
        .filter(|k| !k.is_empty() && k.len() <= 40 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-[].".contains(&b)))
}

fn yaml_str<'a>(y: &'a Yaml, key: &str) -> Option<&'a str> {
    y[key].as_str()
}

/// The endpoints of an OpenAPI 3 or Swagger 2 description, in JSON or YAML. JSON is read
/// as YAML, which it is a subset of. Paths are given on this site: the base path of the
/// description is put in front, whatever host it names.
pub fn api_endpoints(body: &str) -> Vec<Endpoint> {
    api_endpoints_up_to(body, MAX_ENDPOINTS)
}

/// The first document of a YAML file, read event by event. The library's own loader calls
/// itself for every level, so a page of nested lists would end the program; and an alias
/// is a copy, so a few lines of them can fill the memory. Both make it no document.
fn first_document(body: &str) -> Option<Yaml> {
    const MAX_DEPTH: usize = 100;
    let mut parser = Parser::new_from_str(body);
    let mut loader = YamlLoader::default();
    let mut depth = 0usize;
    loop {
        let (event, mark) = parser.next_token().ok()?;
        match event {
            Event::SequenceStart(..) | Event::MappingStart(..) => depth += 1,
            Event::SequenceEnd | Event::MappingEnd => depth -= 1,
            Event::Alias(_) => return None,
            _ => {}
        }
        let last = matches!(event, Event::DocumentEnd | Event::StreamEnd);
        if depth > MAX_DEPTH {
            return None;
        }
        loader.on_event(event, mark);
        if last {
            return loader.documents().first().cloned();
        }
    }
}

/// The same with a limit of the caller's: all of them for a file the user gives.
pub fn api_endpoints_up_to(body: &str, max: usize) -> Vec<Endpoint> {
    // cheap test first
    let head: String = body.chars().take(4000).collect();
    if !(head.contains("openapi") || head.contains("swagger")) || !body.contains("paths") {
        return vec![];
    }
    // JSON writes a character outside the first 65,536 as two escapes, which YAML refuses
    let body = SURROGATE.replace_all(body, r"\u003f");
    let Some(doc) = &first_document(&body) else { return vec![] };
    if doc["openapi"].is_badvalue() && doc["swagger"].is_badvalue() {
        return vec![];
    }
    let base = yaml_str(doc, "basePath")
        .or_else(|| doc["servers"].as_vec().and_then(|v| v.first()).and_then(|s| yaml_str(s, "url")))
        .unwrap_or("");
    let base = match base.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None => base,
    };
    let base = base.trim_matches('/');
    let Some(paths) = doc["paths"].as_hash() else { return vec![] };
    let mut out = Vec::new();
    for (path, ops) in paths {
        let (Some(path), Some(ops)) = (path.as_str(), ops.as_hash()) else { continue };
        let full = if base.is_empty() {
            format!("/{}", path.trim_start_matches('/'))
        } else {
            format!("/{base}/{}", path.trim_start_matches('/'))
        };
        for (method, op) in ops {
            let Some(method) = method.as_str() else { continue };
            if !["get", "post", "put", "patch", "delete", "head", "options"].contains(&method) {
                continue;
            }
            let params = op["parameters"]
                .as_vec()
                .map(|v| v.iter().filter_map(|p| yaml_str(p, "name")).map(clip).take(MAX_NAMES).collect())
                .unwrap_or_default();
            // a path is given whole or not at all: a piece of it is another address
            if out.len() < max && full.len() <= MAX_PATH && !full.contains(char::is_control) {
                out.push(Endpoint { method: method.to_ascii_uppercase(), path: full.clone(), params });
            }
        }
    }
    out
}

static SURROGATE: LazyLock<Regex> = LazyLock::new(|| re(r"\\u[dD][89a-fA-F][0-9a-fA-F]{2}"));

/// What the page at `url` names: same-site URLs without query or fragment.
fn links(url: &str, kind: &str, body: &str, api: &[Endpoint]) -> (Vec<String>, BTreeSet<String>) {
    let mut raw: Vec<String> = Vec::new();
    if kind.contains("html") {
        raw.extend(html_links(body));
        raw.extend(path_strings(body));
    } else if kind.contains("xml") {
        raw.extend(crate::harvest::sitemap_locs(body));
        // a Java application's web.xml lists its addresses, from the folder above WEB-INF
        if let Some(app) = url.strip_suffix("WEB-INF/web.xml") {
            raw.extend(URL_PATTERN.captures_iter(body).map(|c| format!("{app}{}", c[1].trim_start_matches('/'))));
        }
    } else if kind.contains("javascript") || kind.contains("json") || kind.starts_with("text/") || kind.is_empty() {
        raw.extend(path_strings(body));
    }
    if url.ends_with(".js") || url.ends_with(".mjs") {
        match SOURCE_MAP.captures(body) {
            Some(c) if !c[1].starts_with("data:") => raw.push(c[1].to_string()),
            _ => raw.push(format!("{}.map", url.rsplit('/').next().unwrap_or(""))),
        }
    }
    if url.ends_with(".map")
        && let Ok(map) = serde_json::from_str::<serde_json::Value>(body)
    {
        for source in map["sourcesContent"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            raw.extend(path_strings(source));
        }
    }
    // an API description: only what can be read with GET is worth asking for
    for e in api.iter().filter(|e| e.method == "GET") {
        raw.push(filled(&e.path));
    }
    let mut params = BTreeSet::new();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for l in &raw {
        let Some(abs) = resolve(url, l) else { continue };
        for n in query_names(l) {
            if params.len() < MAX_NAMES {
                params.insert(n.to_string());
            }
        }
        if out.len() < MAX_LINKS && abs.len() <= 500 && seen.insert(abs.clone()) {
            out.push(abs);
        }
    }
    (out, params)
}

fn tech(meta: &Meta, body: &str) -> Vec<String> {
    let mut t = BTreeSet::new();
    for v in [&meta.server, &meta.powered_by, &meta.generator].into_iter().flatten() {
        t.insert(clip(v));
    }
    if let Some(m) = GENERATOR.find(body)
        && let Some(c) = attr(&attributes(m.as_str()), "content")
    {
        t.insert(clip(c));
    }
    for c in &meta.cookies {
        let guess = match c.to_ascii_lowercase().as_str() {
            "phpsessid" => "PHP",
            "jsessionid" => "Java",
            "asp.net_sessionid" | ".aspnetcore.session" => "ASP.NET",
            "laravel_session" => "Laravel",
            "csrftoken" => "Django",
            "connect.sid" => "Express",
            "_rails_session" => "Rails",
            x if x.starts_with("wordpress_") || x.starts_with("wp-") => "WordPress",
            _ => continue,
        };
        t.insert(guess.to_string());
    }
    t.into_iter().filter(|s| !s.is_empty()).collect()
}

/// Everything the reply to `url` says. `body` is the whole body read (up to the limit).
pub fn read(url: &str, status: u16, content_type: &str, meta: &Meta, body: &str) -> Facts {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let kind = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let lower = body.to_lowercase();
    let mut tags = BTreeSet::new();

    for (tag, mark) in MARKS {
        if lower.contains(mark) {
            tags.insert(*tag);
        }
    }
    for (tag, pattern) in SECRETS.iter() {
        if pattern.is_match(body) {
            tags.insert(*tag);
        }
    }
    if has_password(body) {
        tags.insert("password-in-page");
    }
    if body.starts_with("ref: refs/") || (body.starts_with("[core]") && body.contains("repositoryformatversion")) {
        tags.insert("git-repository");
    }
    if !kind.contains("html") && ENV_LINE.find_iter(body).take(2).count() == 2 && ENV_SECRET.is_match(body) {
        tags.insert("env-file");
    }
    if body.contains("\"terraform_version\"") && body.contains("\"lineage\"") {
        tags.insert("terraform-state");
    }
    if body.contains("\"mcpServers\"") {
        tags.insert("agent-config");
    }
    if !kind.contains("html") && COMPOSE.is_match(body) && body.lines().any(|l| l.trim_end() == "services:") {
        tags.insert("compose-file");
    }
    if kind.contains("json") && body.contains("\"_links\"") && body.contains("/actuator") {
        tags.insert("actuator");
    }
    if body.starts_with("SQLite format 3") || body.starts_with("\0\u{1}\0\0Standard Jet DB") {
        tags.insert("database-file");
    }
    if body.starts_with("PK\u{3}\u{4}") || kind == "application/zip" || kind == "application/gzip" || kind == "application/x-tar" {
        tags.insert("archive");
    }
    // Server code that came back as text instead of running: the site's own source.
    if lower.contains("<?php") {
        tags.insert("php-source");
    }
    if node_signs(body) >= 2 {
        tags.insert("node-source");
    }
    // a page that only writes about one has the name too, but nothing to send commands with
    if lower.contains("<form") && WEBSHELL_MARKS.iter().any(|m| lower.contains(m)) {
        tags.insert("possible-webshell");
    }
    if url.ends_with(".map") && body.contains("\"sources\"") && body.contains("\"mappings\"") {
        tags.insert("source-map");
    }
    if status == 401 || meta.www_authenticate.is_some() {
        tags.insert("auth-required");
    }

    let api = api_endpoints(body);
    if !api.is_empty() {
        tags.insert("api-description");
    }
    let (forms, password, upload) = if kind.contains("html") { forms(body) } else { Default::default() };
    if password {
        tags.insert("login-form");
    }
    if upload {
        tags.insert("upload-form");
    }
    let (links, params) = links(url, &kind, body, &api);

    Facts {
        tags: tags.into_iter().collect(),
        tech: tech(meta, body),
        forms,
        params: params.into_iter().collect(),
        links,
        leftover: vec![],
        api,
        allow: vec![],
    }
}

/// The methods in an `Allow` header.
pub fn allow_list(header: &str) -> Vec<String> {
    header
        .split(',')
        .map(|m| m.trim().to_ascii_uppercase())
        .filter(|m| !m.is_empty() && m.len() <= 20 && m.bytes().all(|b| b.is_ascii_uppercase() || b == b'-'))
        .take(20)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(url: &str, body: &str) -> Facts {
        read(url, 200, "text/plain", &Meta::default(), body)
    }

    #[test]
    fn php_source_served_as_text_is_high_priority() {
        let f = text("https://h.test/config.php", "<?php\n$db = 'x';\n");
        assert_eq!(f.tags, vec!["php-source"]);
        assert_eq!(priority(200, &f), 3);
        // escaped in a page that only talks about PHP: not source
        assert!(html("<pre>&lt;?php echo 1; ?&gt;</pre>").tags.is_empty());
    }

    #[test]
    fn files_of_agents_clouds_and_old_servers() {
        for (url, body, tag, level) in [
            ("https://h.test/.mcp.json", r#"{"mcpServers":{"db":{"command":"x"}}}"#, "agent-config", 2),
            ("https://h.test/terraform.tfstate", r#"{"version":4,"terraform_version":"1.9.0","lineage":"a"}"#, "terraform-state", 3),
            ("https://h.test/compose.yml", "services:\n  web:\n    image: nginx\n", "compose-file", 2),
            ("https://h.test/.htpasswd", "admin:$apr1$abcdefgh$0123456789abcdefABCDEF\n", "password-hashes", 3),
            ("https://h.test/_vti_pvt/service.pwd", "# -FrontPage-\nweb:x\n", "password-hashes", 3),
            ("https://h.test/db.mdb", "\0\u{1}\0\0Standard Jet DB\0", "database-file", 3),
            ("https://h.test/a.js", "key='sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAA'", "anthropic-key", 3),
        ] {
            let f = text(url, body);
            assert_eq!(f.tags, vec![tag], "{url}");
            assert_eq!(priority(200, &f), level, "{url}");
        }
        assert!(text("https://h.test/a.txt", "services:\nour image: none\n").tags.is_empty());
    }

    #[test]
    fn a_java_descriptor_names_its_addresses() {
        let xml = "<web-app><servlet-mapping><url-pattern>/admin/report</url-pattern></servlet-mapping><servlet-mapping><url-pattern>*.do</url-pattern></servlet-mapping></web-app>";
        let f = read("https://h.test/shop/WEB-INF/web.xml", 200, "application/xml", &Meta::default(), xml);
        assert_eq!(f.links, vec!["https://h.test/shop/admin/report"]);
    }

    #[test]
    fn node_source_needs_two_signs() {
        let one = text("https://h.test/a.js", "const fs = require('fs');\nfs.readFileSync('x');");
        assert!(one.tags.is_empty(), "one sign is not enough: a bundle may have it");
        let two = text("https://h.test/server.js", "const express = require('express');\nconst app = express();\napp.listen(3000);\n");
        assert_eq!(two.tags, vec!["node-source"]);
        assert_eq!(priority(200, &two), 2);
    }

    #[test]
    fn a_known_web_shell_page_is_tagged() {
        let f = html("<title>c99shell v2</title><form><input name=cmd></form>");
        assert_eq!(f.tags, vec!["possible-webshell"]);
        assert_eq!(priority(200, &f), 3);
        assert!(html("<title>News</title><p>How c99shell got onto a server</p>").tags.is_empty());
    }

    #[test]
    fn a_label_is_not_a_password() {
        for harmless in [r#"{"password":"Password"}"#, r#"rules = {password: "required"}"#, r#"{"password": "Password:"}"#] {
            assert!(html(harmless).tags.is_empty(), "{harmless}");
        }
        assert_eq!(html(r#"{"password":"Password"} db_password = 'hunter22'"#).tags, vec!["password-in-page"]);
    }

    fn html(body: &str) -> Facts {
        read("https://h.test/a/page", 200, "text/html; charset=utf-8", &Meta::default(), body)
    }

    #[test]
    fn login_and_upload_forms() {
        let f = html(
            r#"<form action="/do" method=post><input name="user"><input type="password" name='pass'><input type=file name=doc></form>"#,
        );
        assert_eq!(f.tags, vec!["login-form", "upload-form"]);
        assert_eq!(
            f.forms,
            vec![Form { method: "POST".into(), action: "/do".into(), inputs: vec!["user".into(), "pass".into(), "doc".into()] }]
        );
    }

    #[test]
    fn links_and_parameters_stay_on_the_site() {
        let f = html(r#"<a href="/x?id=1&sort=up">a</a><a href="https://other.test/y">b</a><script>fetch("/api/users/${id}")</script>"#);
        assert_eq!(f.links, vec!["https://h.test/x", "https://h.test/api/users/1"]);
        assert_eq!(f.params, vec!["id", "sort"]);
    }

    #[test]
    fn scripts_give_endpoints_and_a_source_map() {
        let f = read(
            "https://h.test/s/app.js",
            200,
            "application/javascript",
            &Meta::default(),
            "a('/api/a');b(\"text/html\")\n//# sourceMappingURL=app.abc.js.map\n",
        );
        assert_eq!(f.links, vec!["https://h.test/api/a", "https://h.test/s/app.abc.js.map"]);
        let f = read("https://h.test/s/app.js", 200, "application/javascript", &Meta::default(), "x()");
        assert_eq!(f.links, vec!["https://h.test/s/app.js.map"]);
        let map = r#"{"version":3,"sources":["a.ts"],"mappings":"","sourcesContent":["get('/internal/report')"]}"#;
        let f = read("https://h.test/s/app.js.map", 200, "application/json", &Meta::default(), map);
        assert_eq!(f.tags, vec!["source-map"]);
        assert!(f.links.contains(&"https://h.test/internal/report".to_string()), "{:?}", f.links);
    }

    #[test]
    fn secrets_are_named_by_kind_only() {
        let body = "<?php $db_password = 'hunter2hunter2';\nAKIAABCDEFGHIJKLMNOP\n";
        let f = read("https://h.test/c.bak", 200, "text/plain", &Meta::default(), body);
        assert_eq!(f.tags, vec!["aws-key", "password-in-page", "php-source"]);
        assert!(!format!("{f:?}").contains("hunter2"));
        assert_eq!(priority(200, &f), 3);
    }

    #[test]
    fn env_git_and_listing() {
        let t = |ct: &str, body: &str| read("https://h.test/x", 200, ct, &Meta::default(), body).tags;
        assert_eq!(t("text/plain", "APP_ENV=prod\nAPI_KEY=abc\n"), vec!["env-file"]);
        assert_eq!(t("text/html", "APP_ENV=prod\nAPI_KEY=abc\n"), Vec::<&str>::new());
        assert_eq!(t("text/plain", "ref: refs/heads/main\n"), vec!["git-repository"]);
        assert_eq!(t("text/html", "<title>Index of /backup</title>"), vec!["directory-listing"]);
        assert_eq!(t("text/html", "<p>the index of / is here</p>"), Vec::<&str>::new());
    }

    #[test]
    fn openapi_json_and_swagger_yaml() {
        let json = r#"{"openapi":"3.0.0","servers":[{"url":"https://prod.test/api/v2"}],
            "paths":{"/users/{id}":{"get":{"parameters":[{"name":"id","in":"path"}]},"delete":{}}}}"#;
        let e = api_endpoints(json);
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].method.as_str(), e[0].path.as_str()), ("GET", "/api/v2/users/{id}"));
        assert_eq!(e[0].params, vec!["id"]);
        let yaml = "swagger: '2.0'\nbasePath: /v1\npaths:\n  /ping:\n    get: {}\n  /jobs:\n    post: {}\n";
        let f = read("https://h.test/swagger.yaml", 200, "text/yaml", &Meta::default(), yaml);
        assert_eq!(f.tags, vec!["api-description"]);
        // only GET paths are asked for
        assert_eq!(f.links, vec!["https://h.test/v1/ping"]);
        assert!(api_endpoints("openapi: 3\npaths: [broken").is_empty());
        assert!(api_endpoints("openapi: 3.0.0\nx: &a [1]\ny: *a\npaths:\n  /a:\n    get: {}\n").is_empty());
    }

    #[test]
    fn technology_and_allow() {
        let meta = Meta { server: Some("nginx/1.2".into()), cookies: vec!["PHPSESSID".into()], ..Meta::default() };
        let f = read("https://h.test/", 200, "text/html", &meta, r#"<meta name="generator" content="Hugo 1">"#);
        assert_eq!(f.tech, vec!["Hugo 1", "PHP", "nginx/1.2"]);
        assert_eq!(allow_list("get, POST , options,<bad>"), vec!["GET", "POST", "OPTIONS"]);
    }
}
