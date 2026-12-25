//! Turns the command line into a checked scan plan, before any request is sent.

use crate::cli::Args;
use crate::encode::Encoder;
use crate::marker::{self, WordlistSpec};
use crate::request::{self, Template};
use crate::wordlist::{self, Combos, Wordlist};

/// Where to connect for `--vhost`: every name under `domain` goes to `addresses`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    pub domain: String,
    pub addresses: Vec<std::net::SocketAddr>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub template: Template,
    pub specs: Vec<WordlistSpec>,
    pub lists: Vec<Wordlist>,
    pub combos: Combos,
    pub total: usize,
    pub warnings: Vec<String>,
    /// Every target URL; the first is `template.url`. The others differ only in the part
    /// before the path (scheme, host and port).
    pub targets: Vec<String>,
    /// What `--encode` does to the words of each list; empty for none.
    pub encoders: Vec<Vec<Encoder>>,
    /// Set by `--vhost`.
    pub connect: Option<Connect>,
}

/// The part of a URL after its scheme, host and port.
fn after_origin(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..]
}

/// The targets from -u and --urls-file, in order, each once.
fn target_list(args: &Args) -> Result<Vec<String>, String> {
    let mut all = args.urls.clone();
    if let Some(path) = &args.urls_file {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read --urls-file '{path}': {e}"))?;
        let before = all.len();
        all.extend(
            text.lines()
                .map(|l| l.trim().trim_start_matches('\u{feff}'))
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_string),
        );
        if all.len() == before {
            return Err(format!("--urls-file '{path}' has no URLs"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|u| seen.insert(u.clone()));
    Ok(all)
}

/// Sets header `name`, replacing any header of that name already there.
fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    headers.push((name.to_string(), value.to_string()));
}

/// Reads the wordlist given as `-` from standard input.
fn stdin_list(ignore_comments: bool, keep_repeats: bool) -> Result<Wordlist, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).map_err(|e| format!("cannot read the wordlist from standard input: {e}"))?;
    let list = wordlist::parse(&wordlist::decode(&bytes), ignore_comments, keep_repeats);
    if list.words.is_empty() {
        return Err("the wordlist on standard input (-w -) has no words".into());
    }
    Ok(list)
}

/// The request to build from: a saved one (`--request`), or one put together from the options.
fn base_template(args: &Args, warnings: &mut Vec<String>) -> Result<Template, String> {
    Ok(match &args.request {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read request file '{path}': {e}"))?;
            let (t, dropped) = request::parse_raw(&text, args.scheme.as_deref().unwrap_or("https")).map_err(|e| format!("{path}: {e}"))?;
            if !dropped.is_empty() {
                warnings.push(format!(
                    "{path}: {} not sent as written; the client sets {} itself",
                    dropped.join(", "),
                    if dropped.len() == 1 { "it" } else { "them" }
                ));
            }
            t
        }
        None => Template {
            method: args.method.clone().unwrap_or_else(|| "GET".into()),
            url: String::new(),
            headers: vec![],
            body: args.data.clone(),
        },
    })
}

/// Every target must be an HTTP URL; several must differ only in the part before the path.
fn check_targets(targets: &[String], specs: &[WordlistSpec]) -> Result<(), Box<dyn std::error::Error>> {
    for u in targets {
        if !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err(format!("the URL '{u}' must start with http:// or https://").into());
        }
    }
    if targets.len() > 1 {
        let rest = after_origin(&targets[0]);
        for u in targets {
            if after_origin(u) != rest {
                return Err(format!(
                    "with several targets, each must have the same path after the host: '{}' and '{u}' differ; scan different paths separately",
                    targets[0]
                )
                .into());
            }
            let origin = &u[..u.len() - after_origin(u).len()];
            if let Some(s) = specs.iter().find(|s| origin.contains(&s.name)) {
                return Err(format!("with several targets, the marker '{}' cannot be in the host part of '{u}'", s.name).into());
            }
        }
    }
    Ok(())
}

/// `--vhost`: puts the marker in front of the domain and says where to connect.
fn apply_vhost(
    args: &Args,
    specs: &[WordlistSpec],
    template: &mut Template,
    targets: &mut [String],
) -> Result<Option<Connect>, Box<dyn std::error::Error>> {
    let Some(domain) = &args.vhost else { return Ok(None) };
    if targets.len() > 1 {
        return Err("--vhost takes one -u: the server to connect to".into());
    }
    if template.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        return Err("--vhost sets the Host header itself; remove -H Host".into());
    }
    if specs.len() != 1 || specs[0].name != args.marker {
        return Err("--vhost takes one wordlist of names".into());
    }
    let (url, connect) = vhost_target(&targets[0], domain, &args.marker)?;
    // jobs are built from the target list, so it has to carry the marker too
    targets[0] = url.clone();
    template.url = url;
    Ok(Some(connect))
}

/// The options that build further URLs need the marker in a known place.
fn check_modes(args: &Args, specs: &[WordlistSpec], template: &Template) -> Result<(), Box<dyn std::error::Error>> {
    let url = &template.url;
    if let Some(option) = args.follows() {
        if !(template.method.eq_ignore_ascii_case("GET") || template.method.eq_ignore_ascii_case("HEAD")) || template.body.is_some() {
            return Err(format!(
                "{option} only reads: it needs a GET or HEAD request without a body, so nothing is posted to the pages it finds"
            )
            .into());
        }
        if specs.len() != 1 || url.contains('?') || url.contains('#') || !url.ends_with(&format!("/{}", specs[0].name)) {
            return Err(format!(
                "{option} needs one wordlist and the marker as the last part of the URL, like https://site.test/{}",
                specs[0].name
            )
            .into());
        }
    }
    if args.recursion {
        if specs.len() != 1 {
            return Err("--recursion works with one wordlist; the next folder's URL is built from it".into());
        }
        if url.contains('?') || url.contains('#') {
            return Err("--recursion needs a URL without a query string; the marker must be the last part of the path".into());
        }
        if !url.ends_with(&specs[0].name) {
            return Err(format!("--recursion needs the marker at the very end of the URL, like https://site.test/{}", specs[0].name).into());
        }
    }
    if args.backups {
        if specs.len() != 1 {
            return Err("--backups works with one wordlist; the old-copy names are built from the files it finds".into());
        }
        if !in_path(url, &specs[0].name) {
            return Err(format!("--backups needs the marker in the path of the URL, like https://site.test/{}", specs[0].name).into());
        }
    }
    if args.extension_words().1 && (specs.len() != 1 || !whole_path_part(url, &specs[0].name)) {
        return Err(format!(
            "-e auto needs one wordlist and the marker as a whole part of the path, like https://site.test/{}",
            specs[0].name
        )
        .into());
    }
    if args.target_words && !specs.iter().any(|s| whole_path_part(url, &s.name)) {
        return Err(format!(
            "--target-words needs a marker as a whole part of the path, like https://site.test/{}/ or https://site.test/{}",
            specs[0].name, specs[0].name
        )
        .into());
    }

    Ok(())
}

/// `-e`: the extensions, and which list they are added to.
fn extensions_for(args: &Args, specs: &[WordlistSpec]) -> Result<(Vec<String>, Option<usize>), Box<dyn std::error::Error>> {
    let Some(raw) = &args.extensions else { return Ok((vec![], None)) };
    let (given, auto) = args.extension_words();
    // those of `auto` are added once the site has been asked
    let extensions =
        if auto && given.is_empty() { vec![] } else { extension_list(if auto { given.join(",") } else { raw.clone() }.as_str())? };
    if args.mode == wordlist::Mode::Pitchfork {
        return Err("-e cannot be used with --mode pitchfork: the extra words would pair with the wrong words of the other lists".into());
    }
    match specs.iter().position(|s| s.name == args.marker) {
        Some(i) => Ok((extensions, Some(i))),
        None => Err(format!("-e adds extensions to the list of the marker '{}', but no wordlist uses it", args.marker).into()),
    }
}

/// `--encode`: the encoders of each list, in the order given.
fn encoders_for(args: &Args, specs: &[WordlistSpec]) -> Result<Vec<Option<Vec<Encoder>>>, Box<dyn std::error::Error>> {
    let mut encoders: Vec<Option<Vec<Encoder>>> = vec![None; specs.len()];
    for raw in &args.encode {
        let (name, encs) = crate::encode::parse_spec(raw, &args.marker)?;
        let Some(i) = specs.iter().position(|s| s.name == name) else {
            return Err(format!("--encode: no wordlist uses the marker '{name}'").into());
        };
        if encoders[i].replace(encs).is_some() {
            return Err(format!("--encode is given twice for the marker '{name}'; list every encoder once, like urlencode,base64").into());
        }
    }

    Ok(encoders)
}

/// Reads every wordlist and applies `-e`, `--encode` and, for `--vhost`, the host name rules.
fn load_lists(
    args: &Args,
    specs: &mut [WordlistSpec],
    vhost: bool,
    warnings: &mut Vec<String>,
) -> Result<Vec<Wordlist>, Box<dyn std::error::Error>> {
    let (extensions, ext_list) = extensions_for(args, specs)?;
    let encoders = encoders_for(args, specs)?;
    let mut lists = Vec::new();
    let pairs = args.mode == wordlist::Mode::Pitchfork;
    for (i, s) in specs.iter_mut().enumerate() {
        let mut l = if s.path == "-" {
            s.path = "standard input".into();
            stdin_list(args.ignore_comments, pairs)?
        } else if let Some(built_in) = crate::lists::get(&s.path) {
            Wordlist { words: built_in?, duplicates_removed: 0, gaps: 0 }
        } else {
            let found = wordlist::locate(&s.path);
            if let Some(from) = &found.note {
                warnings.push(from.clone());
            }
            s.path = found.path;
            wordlist::load(&s.path, args.ignore_comments, pairs)?
        };
        let changed = l.words.iter().filter(|w| w.contains('\u{fffd}')).count();
        if changed > 0 {
            warnings.push(format!(
                "{}: {changed} words are not UTF-8 text and cannot be sent as written; save the list as UTF-8, or write the bytes as %E9",
                s.path
            ));
        }
        if pairs && l.gaps > 0 {
            warnings.push(format!(
                "{}: {} blank or comment lines were skipped, so the words after them pair with an earlier line of the other lists",
                s.path, l.gaps
            ));
        }
        if l.duplicates_removed > 0 {
            warnings.push(format!("{}: {} repeated lines removed, {} words kept", s.path, l.duplicates_removed, l.words.len()));
        }
        if ext_list == Some(i) && !extensions.is_empty() {
            let before = l.words.len();
            l.words = with_extensions(&l.words, &extensions);
            warnings.push(format!("-e: {} words with {} became {}", before, plural_ext(extensions.len()), l.words.len()));
        }
        if let Some(encs) = &encoders[i] {
            let mut seen = std::collections::HashSet::new();
            let before = l.words.len();
            l.words = l.words.iter().map(|w| crate::encode::apply_all(encs, w)).filter(|w| pairs || seen.insert(w.clone())).collect();
            if l.words.len() < before {
                warnings.push(format!(
                    "--encode: {} words of {} became the same as another word and are sent once",
                    before - l.words.len(),
                    s.path
                ));
            }
        }
        if vhost {
            let dropped = keep_host_names(&mut l.words);
            if dropped > 0 {
                warnings.push(format!("{}: {dropped} words cannot be part of a host name and are not sent", s.path));
            }
        }
        lists.push(l);
    }
    Ok(lists)
}

pub fn prepare(args: &Args) -> Result<Plan, Box<dyn std::error::Error>> {
    if !marker::is_valid_name(&args.marker) {
        return Err(marker::MarkerError::InvalidName(args.marker.clone()).into());
    }

    let mut specs: Vec<WordlistSpec> = args.wordlists.iter().map(|w| WordlistSpec::parse(w, &args.marker)).collect();
    marker::check_names(&specs)?;
    if specs.iter().filter(|s| s.path == "-").count() > 1 {
        return Err("only one wordlist can be read from standard input (-w -)".into());
    }
    if args.scheme.is_some() && args.request.is_none() {
        return Err("--scheme is only for --request; with -u the URL already says http or https".into());
    }

    let mut warnings = Vec::new();
    let mut template = base_template(args, &mut warnings)?;
    let mut targets = match &args.request {
        Some(_) => vec![template.url.clone()],
        None => target_list(args)?,
    };
    check_targets(&targets, &specs)?;
    template.url = targets[0].clone();
    for h in &args.headers {
        template.headers.push(request::parse_header(h)?);
    }
    // as curl does: without it most servers do not read a form body at all
    if args.data.is_some() && !template.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        let json = args.data.as_deref().is_some_and(|d| d.trim_start().starts_with(['{', '[']));
        let kind = if json { "application/json" } else { "application/x-www-form-urlencoded" };
        template.headers.push(("Content-Type".into(), kind.into()));
    }
    let connect = apply_vhost(args, &specs, &mut template, &mut targets)?;
    if let Some(c) = &args.cookie {
        set_header(&mut template.headers, "Cookie", c);
    }
    if let Some(a) = &args.user_agent {
        set_header(&mut template.headers, "User-Agent", a);
    }
    if let Some(s) = specs.iter().find(|s| !template.uses(&s.name)) {
        return Err(marker::MarkerError::NotInRequest(s.name.clone()).into());
    }
    check_modes(args, &specs, &template)?;

    let mut lists = load_lists(args, &mut specs, connect.is_some(), &mut warnings)?;
    let encoders = encoders_for(args, &specs)?.into_iter().map(Option::unwrap_or_default).collect();
    let cleaned = clean_lists(&template.url, &specs, &mut lists, args.mode, args.raw_path);
    warnings.extend(cleaned.notes());
    if let Some(i) = lists.iter().position(|l| l.words.is_empty()) {
        return Err(format!("wordlist '{}' has no words that can be sent", specs[i].path).into());
    }

    let lens: Vec<usize> = lists.iter().map(|l| l.words.len()).collect();
    if args.mode == wordlist::Mode::Pitchfork && lens.iter().any(|&n| n != lens[0]) {
        warnings.push(format!(
            "pitchfork pairs words one to one, but the lists differ in length ({lens:?}); only the first {} pairs are used",
            lens.iter().min().unwrap()
        ));
    }
    let combos = Combos::new(lens, args.mode);
    let total = combos.total().ok_or("too many combinations: the wordlists multiplied overflow; use fewer or shorter lists")?;

    Ok(Plan { template, specs, lists, combos, total, warnings, targets, encoders, connect })
}

/// The URL with the marker as the first part of the host name, and where to connect.
fn vhost_target(server: &str, domain: &str, marker: &str) -> Result<(String, Connect), String> {
    if server.contains(marker) {
        return Err(format!("with --vhost the URL names the server only; remove {marker} from it"));
    }
    let domain = domain.trim_matches('.').to_ascii_lowercase();
    if !domain.split('.').all(is_label) || domain.parse::<std::net::IpAddr>().is_ok() {
        return Err(format!("--vhost needs a domain like example.com, not '{domain}'"));
    }
    let url = reqwest::Url::parse(server).map_err(|e| format!("the URL '{server}': {e}"))?;
    let port = url.port_or_known_default().ok_or_else(|| format!("the URL '{server}' has no port"))?;
    let addresses = url.socket_addrs(|| Some(port)).map_err(|e| format!("cannot find the address of '{server}': {e}"))?;
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    let query = url.query().map_or(String::new(), |q| format!("?{q}"));
    let with_marker = format!("{}://{marker}.{domain}{port}{}{query}", url.scheme(), url.path());
    Ok((with_marker, Connect { domain, addresses }))
}

fn is_label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Lower-cases the words (host names have no case), drops repeats and words that cannot be
/// in a host name. Returns how many of the latter there were.
fn keep_host_names(words: &mut Vec<String>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let mut dropped = 0;
    words.retain_mut(|w| {
        w.make_ascii_lowercase();
        let usable = w.split('.').all(is_label);
        dropped += usize::from(!usable);
        usable && seen.insert(w.clone())
    });
    dropped
}

fn plural_ext(n: usize) -> String {
    if n == 1 { "1 extension".into() } else { format!("{n} extensions") }
}

/// `php,.bak, txt` as `["php", "bak", "txt"]`.
fn extension_list(raw: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for e in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let e = e.strip_prefix('.').unwrap_or(e);
        if e.is_empty() || e.contains(['/', '?', '#', ' ']) {
            return Err(format!("-e: '{e}' is not an extension; use a list like php,bak,txt"));
        }
        if !out.iter().any(|o| o == e) {
            out.push(e.to_string());
        }
    }
    if out.is_empty() {
        return Err("-e needs at least one extension, like php,bak".into());
    }
    Ok(out)
}

/// Every word, each followed by itself with every extension. Folder words (ending with
/// `/`) get none. A name already in the list is not added twice.
pub fn with_extensions(words: &[String], exts: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for w in words {
        if seen.insert(w.clone()) {
            out.push(w.clone());
        }
        if w.ends_with('/') {
            continue;
        }
        for e in exts {
            let x = format!("{w}.{e}");
            if seen.insert(x.clone()) {
                out.push(x);
            }
        }
    }
    out
}

/// What [`clean_lists`] changed, for the notes printed before the scan.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cleaned {
    /// Words that started with `/` where the URL already has one before the marker.
    pub slash_removed: usize,
    /// Of those, the ones that were then the same as another word.
    pub merged: usize,
    /// Words that would not reach the server as written: (list path, word).
    pub unsendable: Vec<(String, String)>,
    /// With `--raw-path`: words the URL parser would change, sent as written instead.
    pub raw_sent: Vec<(String, String)>,
}

impl Cleaned {
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.slash_removed > 0 {
            let mut n = format!(
                "{} with / after the / in the URL; the extra / is not sent",
                if self.slash_removed == 1 { "1 word starts".to_string() } else { format!("{} words start", self.slash_removed) }
            );
            if self.merged > 0 {
                n.push_str(&format!(" ({} of them then matched another word, which is sent once)", self.merged));
            }
            out.push(n);
        }
        if !self.raw_sent.is_empty() {
            let shown: Vec<String> = self.raw_sent.iter().take(10).map(|(_, w)| format!("'{w}'")).collect();
            let more = self.raw_sent.len().saturating_sub(10);
            out.push(format!(
                "--raw-path: {} sent exactly as written by fuzztally's own sender (no proxy, no redirects, one connection each): {}{}",
                if self.raw_sent.len() == 1 { "1 word is".to_string() } else { format!("{} words are", self.raw_sent.len()) },
                shown.join(", "),
                if more > 0 { format!(" and {more} more") } else { String::new() }
            ));
        }
        if !self.unsendable.is_empty() {
            let shown: Vec<String> = self.unsendable.iter().take(10).map(|(_, w)| format!("'{w}'")).collect();
            let more = self.unsendable.len().saturating_sub(10);
            out.push(format!(
                "{} not sent: the URL would change on the way (a '..' or '.' part is resolved, '#' starts a fragment, '\\' becomes '/', tabs are dropped), so the reply would belong to another path: {}{}",
                if self.unsendable.len() == 1 { "1 word is".to_string() } else { format!("{} words are", self.unsendable.len()) },
                shown.join(", "),
                if more > 0 { format!(" and {more} more") } else { String::new() }
            ));
        }
        out
    }
}

/// Removes the extra `/` from words placed after a `/`, and takes out the words that the
/// URL parser would change before sending, so that every reply belongs to the word it is
/// reported under. In pitchfork mode a word is taken out of every list at once, so the
/// pairs stay together.
/// With `raw` (`--raw-path`) those words are kept, because they are sent as written by
/// `rawsend`, and are listed in `raw_sent` instead.
pub fn clean_lists(url: &str, specs: &[WordlistSpec], lists: &mut [Wordlist], mode: wordlist::Mode, raw: bool) -> Cleaned {
    let mut c = Cleaned::default();
    let pitchfork = mode == wordlist::Mode::Pitchfork;
    let mut drop_rows = std::collections::BTreeSet::new();
    for (i, (spec, list)) in specs.iter().zip(lists.iter_mut()).enumerate() {
        if !crate::marker::contains(url, &spec.name) {
            continue;
        }
        let after_slash = after_slash(url, &spec.name);
        let others: Vec<(&str, &str)> = specs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| (s.name.as_str(), "a")).collect();
        let mut seen = std::collections::HashSet::new();
        let mut kept = Vec::with_capacity(list.words.len());
        for (row, w) in list.words.iter().enumerate() {
            let mut w = w.clone();
            if after_slash && w.starts_with('/') && !w.trim_start_matches('/').is_empty() {
                w = w.trim_start_matches('/').to_string();
                c.slash_removed += 1;
            }
            // `/admin` and `admin` are now the same word: it is sent once
            if !pitchfork && !seen.insert(w.clone()) {
                c.merged += 1;
                continue;
            }
            let mut assign = others.clone();
            assign.push((spec.name.as_str(), w.as_str()));
            if !sent_as_written(&crate::marker::substitute(url, &assign), &w, url, &spec.name) {
                if raw {
                    c.raw_sent.push((spec.path.clone(), w.clone()));
                    kept.push(w);
                    continue;
                }
                c.unsendable.push((spec.path.clone(), w.clone()));
                if pitchfork {
                    drop_rows.insert(row);
                    kept.push(w);
                }
                continue;
            }
            kept.push(w);
        }
        list.words = kept;
    }
    if pitchfork && !drop_rows.is_empty() {
        for list in lists.iter_mut() {
            list.words = list.words.drain(..).enumerate().filter(|(r, _)| !drop_rows.contains(r)).map(|(_, w)| w).collect();
        }
    }
    c
}

/// True if the marker `name` comes right after a `/` in the path of `url`.
fn after_slash(url: &str, name: &str) -> bool {
    let p = path_part(url);
    let after_host = p.split_once("://").map_or(p, |(_, r)| r);
    after_host.find('/').is_some_and(|i| after_host[i..].contains(&format!("/{name}")))
}

/// Decodes `%XX` escapes; anything else is kept as it is.
pub(crate) fn percent_decoded(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("00");
            out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// True if `raw` (a URL with `word` in it) reaches the server as written: the path and
/// query that are sent are the ones written, apart from percent-encoding. The URL parser
/// resolves `.` and `..` parts (also written `%2e`), drops tabs and newlines, turns `\` into
/// `/`, and starts a fragment, which is never sent, at `#`.
pub fn sent_as_written(raw: &str, word: &str, template: &str, name: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(raw) else { return false };
    // A '#' in a word placed before the template's own fragment cuts the word short.
    let marker_at = template.find(name).unwrap_or(0);
    let template_fragment = template.find('#').unwrap_or(usize::MAX);
    if word.contains('#') && marker_at < template_fragment {
        return false;
    }
    let rest = raw.split_once("://").map_or(raw, |(_, r)| r);
    let mut written = rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..].to_string();
    if !written.starts_with('/') {
        written.insert(0, '/');
    }
    let mut sent = u.path().to_string();
    if let Some(q) = u.query() {
        sent.push('?');
        sent.push_str(q);
    }
    if let Some(f) = u.fragment() {
        sent.push('#');
        sent.push_str(f);
    }
    percent_decoded(&written) == percent_decoded(&sent)
}

/// The URL without its query string and fragment.
fn path_part(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or("")
}

/// True if `name` is in the path of `url` (not the host, query or fragment).
fn in_path(url: &str, name: &str) -> bool {
    let p = path_part(url);
    let after_host = p.split_once("://").map_or(p, |(_, r)| r);
    after_host.find('/').is_some_and(|i| after_host[i..].contains(name))
}

/// True if `name` is a whole part of the path, between slashes or at its end.
fn whole_path_part(url: &str, name: &str) -> bool {
    let p = path_part(url);
    let after_host = p.split_once("://").map_or(p, |(_, r)| r);
    after_host.find('/').is_some_and(|i| after_host[i..].split('/').any(|part| part == name))
}

impl Plan {
    /// The list `--target-words` adds to: the first whose marker is a whole part of the
    /// path.
    pub fn path_list(&self) -> Option<usize> {
        self.specs.iter().position(|s| whole_path_part(&self.template.url, &s.name))
    }

    /// The URL of the folder being scanned: the template URL up to the path part that
    /// holds `list`'s marker.
    pub fn folder_url(&self, list: usize) -> String {
        let url = path_part(&self.template.url);
        let name = &self.specs[list].name;
        let scheme_end = url.find("://").map_or(0, |i| i + 3);
        let path_start = url[scheme_end..].find('/').map_or(url.len(), |i| scheme_end + i);
        let mut out = url[..path_start].to_string();
        for part in url[path_start..].split('/').skip(1) {
            out.push('/');
            if part == name {
                return out;
            }
            out.push_str(part);
        }
        out
    }

    /// Adds `words` to the end of list `list` and updates the combinations.
    /// Words that would not be sent as written are left out and returned.
    pub fn add_words(&mut self, list: usize, words: &[String]) -> Result<Vec<String>, String> {
        let mut extra = Wordlist { words: words.to_vec(), duplicates_removed: 0, gaps: 0 };
        let one = [self.specs[list].clone()];
        let c = clean_lists(&self.template.url, &one, std::slice::from_mut(&mut extra), wordlist::Mode::Clusterbomb, false);
        let have: std::collections::HashSet<String> = self.lists[list].words.iter().cloned().collect();
        extra.words.retain(|w| !have.contains(w));
        self.lists[list].words.extend(extra.words);
        let lens: Vec<usize> = self.lists.iter().map(|l| l.words.len()).collect();
        self.combos = Combos::new(lens, self.combos.mode());
        self.total = self.combos.total().ok_or("too many combinations after adding the target's words")?;
        Ok(c.unsendable.into_iter().map(|(_, w)| w).collect())
    }

    /// The built request for combination number `n`.
    pub fn request(&self, n: usize) -> request::Request {
        let idx = self.combos.get(n);
        let assignment: Vec<(&str, &str)> =
            self.specs.iter().zip(&self.lists).zip(&idx).map(|((s, l), &i)| (s.name.as_str(), l.words[i].as_str())).collect();
        self.template.build(&assignment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_places() {
        assert!(in_path("http://h/a/TALLY.php?x=1", "TALLY"));
        assert!(!in_path("http://h/a?TALLY=1", "TALLY"));
        assert!(!in_path("http://TALLY.h/a", "TALLY"));
        assert!(whole_path_part("http://h/TALLY", "TALLY"));
        assert!(whole_path_part("http://h/TALLY/x?y", "TALLY"));
        assert!(!whole_path_part("http://h/TALLY.php", "TALLY"));
    }

    fn spec(name: &str) -> WordlistSpec {
        WordlistSpec { path: format!("{name}.txt"), name: name.into() }
    }

    fn list(words: &[&str]) -> Wordlist {
        Wordlist { words: words.iter().map(|w| w.to_string()).collect(), duplicates_removed: 0, gaps: 0 }
    }

    fn sendable(url: &str, word: &str) -> bool {
        sent_as_written(&url.replace("TALLY", word), word, url, "TALLY")
    }

    #[test]
    fn words_the_url_parser_would_change_are_found() {
        let u = "http://h/TALLY";
        for w in [
            "admin",
            "Program Files",
            "%20../",
            "a..b",
            "...",
            "render?url=https://x.test/",
            ".git/HEAD",
            "%2Fetc",
            "a%zz",
            "\u{e9}t\u{e9}",
            "..;/x",
        ] {
            assert!(sendable(u, w), "{w}");
        }
        for w in ["../x", "./x", "x/..", ".", "..", "a/../", "%2e%2e/x", "%2E./x", "a/%2e/b", "admin#top", "a\\b", "a\tb", "x\n"] {
            assert!(!sendable(u, w), "{w}");
        }
        // in the query, dots are not resolved, but '#' still ends it
        assert!(sendable("http://h/a?q=TALLY", "../x"));
        assert!(!sendable("http://h/a?q=TALLY", "a#b"));
        // a fragment in the template is not the word's doing
        assert!(sendable("http://h/TALLY#top", "admin"));
        assert!(sendable("http://h/a#TALLY", "x#y"));
        // the host is lower-cased, which changes nothing that is sent
        assert!(sendable("http://TALLY.h/", "Admin"));
        assert!(!sendable("http://TALLY.h/", "a b"));
    }

    #[test]
    fn lists_lose_the_extra_slash_and_the_unsendable_words() {
        let mut lists = vec![list(&["/admin", "admin", "/", "../x", "//api", "login"])];
        let c = clean_lists("http://h/TALLY", &[spec("TALLY")], &mut lists, wordlist::Mode::Clusterbomb, false);
        assert_eq!(lists[0].words, vec!["admin", "/", "api", "login"]);
        assert_eq!((c.slash_removed, c.merged), (2, 1));
        assert_eq!(c.unsendable, vec![("TALLY.txt".to_string(), "../x".to_string())]);
        assert_eq!(c.notes().len(), 2);
        // no slash before the marker: the word is kept whole
        let mut lists = vec![list(&["/admin"])];
        let c = clean_lists("http://h/aTALLY", &[spec("TALLY")], &mut lists, wordlist::Mode::Clusterbomb, false);
        assert_eq!((lists[0].words[0].as_str(), c.slash_removed), ("/admin", 0));
        // a marker that is not in the URL is not touched
        let mut lists = vec![list(&["../x"]), list(&["a"])];
        let c = clean_lists("http://h/B", &[spec("A"), spec("B")], &mut lists, wordlist::Mode::Clusterbomb, false);
        assert_eq!(lists[0].words, vec!["../x"]);
        assert!(c.unsendable.is_empty());
    }

    #[test]
    fn pitchfork_drops_a_pair_together() {
        let mut lists = vec![list(&["a", "../b", "c"]), list(&["1", "2", "3"])];
        let c = clean_lists("http://h/A/B", &[spec("A"), spec("B")], &mut lists, wordlist::Mode::Pitchfork, false);
        assert_eq!(lists[0].words, vec!["a", "c"]);
        assert_eq!(lists[1].words, vec!["1", "3"]);
        assert_eq!(c.unsendable.len(), 1);
    }

    #[test]
    fn extensions() {
        assert_eq!(extension_list(" php,.bak,,php ").unwrap(), vec!["php", "bak"]);
        assert!(extension_list(",").is_err());
        assert!(extension_list("a/b").is_err());
        assert!(extension_list(".").is_err());
        let w: Vec<String> = ["index", "admin/", "index.php"].iter().map(|s| s.to_string()).collect();
        let e = vec!["php".to_string(), "bak".to_string()];
        assert_eq!(with_extensions(&w, &e), vec!["index", "index.php", "index.bak", "admin/", "index.php.php", "index.php.bak"]);
    }

    /// Every word the URL parser would change must be one the raw sender is used for, or
    /// `--raw-path` would keep it and then send it the normal way, under the wrong path.
    #[test]
    fn needs_raw_covers_every_word_the_parser_changes() {
        let words = [
            "../x",
            "./x",
            "..",
            ".",
            "%2e%2e/x",
            "%2E%2e/x",
            "%2e/x",
            ".%2e/x",
            "a/../b",
            "a/./b",
            "a#b",
            "#",
            "a\\b",
            "\\x",
            "a\tb",
            "a\nb",
            "a b",
            "a%20b",
            "a?b=1",
            "a..b",
            ".hidden",
            "...",
            "a/.../b",
            "%252e%252e/x",
            "é",
            "a%2fb",
        ];
        for w in words {
            for url in ["http://h/f/TALLY", "http://h/TALLY/z", "http://h/f/TALLY?q=1"] {
                let built = url.replace("TALLY", w);
                if !sent_as_written(&built, w, url, "TALLY") {
                    assert!(crate::rawsend::needs_raw(&built), "'{w}' in {url} is changed by the parser but not sent raw");
                }
            }
        }
    }
}
