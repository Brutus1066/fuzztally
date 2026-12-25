use crate::filter::{self, Expr, Filter};
use crate::marker::DEFAULT_MARKER;
use crate::output::Format;
use crate::wordlist::Mode;
use clap::Parser;

/// Web content discovery that accounts for every word.
///
/// Put a marker word (default TALLY) anywhere in the URL, headers, method or body.
/// Only use it on sites you own or are allowed to test.
#[derive(Parser, Debug)]
#[command(name = "fuzztally", version, about, long_about = None)]
#[command(
    after_help = "Other commands:\n  fuzztally lists [NAME]   the built-in wordlists, or the words of one\n  fuzztally mcp --help     let an AI agent scan the sites you allow\n  fuzztally skill          print a skill file that teaches an agent to use fuzztally"
)]
pub struct Args {
    /// Target URL, with the marker in it, e.g. https://site.test/TALLY. Repeat for several
    /// sites; they must have the same path after the host
    #[arg(short = 'u', long = "url", required_unless_present_any = ["urls_file", "request"])]
    pub urls: Vec<String>,

    /// Find virtual hosts: try each word as WORD.DOMAIN on the server named by -u. The name
    /// is sent as the Host header and, over https, as the TLS server name (SNI). Use -k if
    /// the server's certificate does not cover the names
    #[arg(long, value_name = "DOMAIN", conflicts_with_all = ["urls_file", "request", "recursion", "crawl", "backups", "follow_redirects", "proxy", "replay_proxy", "target_words", "leftovers", "archive", "url_list", "extensions", "raw_path", "params"])]
    pub vhost: Option<String>,

    /// A file of target URLs, one per line (same rules as several -u)
    #[arg(long, value_name = "FILE")]
    pub urls_file: Option<String>,

    /// A raw HTTP request saved from Burp, ZAP or a browser, with the marker anywhere in it
    #[arg(long, value_name = "FILE", conflicts_with_all = ["urls", "urls_file", "method", "data"])]
    pub request: Option<String>,

    /// With --request: http or https, when the file's first line has only a path
    /// (default https)
    #[arg(long, value_parser = ["http", "https"])]
    pub scheme: Option<String>,

    /// Wordlist, as `file` (uses the default marker) or `file:NAME`; `-` reads it from
    /// standard input. Built-in lists start with @, like @leaks or @common,@api; `fuzztally
    /// lists` shows them. Repeat for several lists.
    #[arg(short = 'w', long = "wordlist", required = true, allow_hyphen_values = true)]
    pub wordlists: Vec<String>,

    /// HTTP method (may contain a marker)
    #[arg(short = 'X', long)]
    pub method: Option<String>,

    /// Extra header `Name: value`. Repeat for several.
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,

    /// Request body (may contain a marker)
    #[arg(short = 'd', long)]
    pub data: Option<String>,

    /// Cookies, like 'session=abc; theme=dark' (sent as the Cookie header)
    #[arg(short = 'b', long = "cookie", value_name = "COOKIES")]
    pub cookie: Option<String>,

    /// Keep the cookies the site sets and send them back to it (to that host only). The
    /// ones from --cookie are the starting values.
    #[arg(long)]
    pub keep_cookies: bool,

    /// The User-Agent header (default: fuzztally/VERSION)
    #[arg(short = 'A', long = "user-agent", value_name = "TEXT")]
    pub user_agent: Option<String>,

    /// How several wordlists are combined
    #[arg(long, value_enum, default_value = "clusterbomb")]
    pub mode: Mode,

    /// The default marker word, for lists given without `:NAME`
    #[arg(long, default_value = DEFAULT_MARKER)]
    pub marker: String,

    /// Also try every word with these extensions, like php,bak (or .php,.bak): `admin`,
    /// `admin.php`, `admin.bak`. `auto` stands for the ones the site gives away by its
    /// cookies, headers and links. Applies to the list of the default marker.
    #[arg(short = 'e', long, value_name = "LIST")]
    pub extensions: Option<String>,

    /// Change every word of a list before it is sent: `urlencode,base64` (the default
    /// marker's list) or `NAME:hex`. Encoders: urlencode, doubleurlencode, base64,
    /// base64url, hex, lower, upper; applied in the order given. Repeat for other lists.
    #[arg(long, value_name = "[NAME:]LIST")]
    pub encode: Vec<String>,

    /// Skip wordlist lines that start with `#`
    #[arg(long)]
    pub ignore_comments: bool,

    /// Requests in flight at once
    #[arg(short = 't', long, default_value_t = 20)]
    pub threads: usize,

    /// Seconds to wait for each reply
    #[arg(long, default_value_t = 10)]
    pub timeout: u64,

    /// At most this many requests per second, over the whole scan
    #[arg(long, value_name = "N")]
    pub rate: Option<f64>,

    /// Each request waits this long before it is sent: seconds, or a random time in a
    /// range like 0.1-0.5
    #[arg(long, value_name = "SECONDS")]
    pub delay: Option<String>,

    /// Stop after this long, like 90s, 30m or 2h; what is left is saved for --resume
    #[arg(long, value_name = "TIME")]
    pub max_time: Option<String>,

    /// Follow redirects (up to 10) and report the page they end on
    #[arg(short = 'r', long)]
    pub follow_redirects: bool,

    /// Words between drift checks. 0 means max(1000, 50 x threads)
    #[arg(long, default_value_t = 0)]
    pub batch: usize,

    /// Rounds of retries for words with no usable answer
    #[arg(long, default_value_t = 3)]
    pub retries: u32,

    /// Continue an earlier scan from its resume file (same command, same wordlists)
    #[arg(long, value_name = "FILE")]
    pub resume: Option<String>,

    /// Show only hits where this expression is true, e.g. 'status = 200 and size > 500'.
    /// Fields: status, size, words, lines, time (ms), type, title, redirect, body, word.
    #[arg(long = "match", value_name = "EXPR")]
    pub match_expr: Vec<String>,

    /// Hide hits where this expression is true, e.g. 'status = 403 and size = 243'
    #[arg(long = "filter", value_name = "EXPR")]
    pub filter_expr: Vec<String>,

    /// Show only these status codes, like 200,301-399 (same as --match)
    #[arg(long, value_name = "LIST")]
    pub mc: Option<String>,

    /// Hide these status codes
    #[arg(long, value_name = "LIST")]
    pub fc: Option<String>,

    /// Hide these response sizes in bytes
    #[arg(long, value_name = "LIST")]
    pub fs: Option<String>,

    /// Hide these word counts
    #[arg(long, value_name = "LIST")]
    pub fw: Option<String>,

    /// Hide these line counts
    #[arg(long, value_name = "LIST")]
    pub fl: Option<String>,

    /// Hide hits whose body matches this regular expression
    #[arg(long, value_name = "REGEX")]
    pub fr: Option<String>,

    /// Scan inside every folder found. The URL must end with the marker.
    #[arg(long)]
    pub recursion: bool,

    /// How many folders deep --recursion goes
    #[arg(long, default_value_t = 2, value_name = "N")]
    pub recursion_depth: usize,

    /// Also treat hits with these status codes as folders, like 403,200
    #[arg(long, value_name = "LIST", requires = "recursion")]
    pub recursion_status: Option<String>,

    /// Look for old copies: NAME.bak, NAME~, .NAME.swp, NAME_old and the like for every file found, NAME.zip for every folder, HOST.zip and HOST.sql for the site
    #[arg(long)]
    pub backups: bool,

    /// Add words found on the target to the wordlist: paths in robots.txt, the sitemaps and the links on the page scanned
    #[arg(long)]
    pub target_words: bool,

    /// Follow what the found pages name: links, scripts, source maps and OpenAPI or
    /// Swagger descriptions. The URL must end with the marker.
    #[arg(long)]
    pub crawl: bool,

    /// How many steps from the start --crawl follows links
    #[arg(long, default_value_t = 3, value_name = "N")]
    pub crawl_depth: usize,

    /// In every folder found, look for files that list other files (.DS_Store, .git/index, .gitignore, .svn, CVS), and ask for the names in them. The URL must end with the marker.
    #[arg(long)]
    pub leftovers: bool,

    /// Also ask for the paths a web archive has seen on this host. Sends the host name to web.archive.org, and nothing else
    #[arg(long)]
    pub archive: bool,

    /// The archive to ask, if not web.archive.org: any server with the same CDX interface
    #[arg(long, value_name = "URL", default_value = crate::sources::ARCHIVE, hide_default_value = true)]
    pub archive_server: String,

    /// Also ask for the paths in this file: URLs or paths, one per line, a HAR recording, or an OpenAPI description. Other hosts in it are left out
    #[arg(long, value_name = "FILE")]
    pub url_list: Option<String>,

    /// The most paths --crawl, --leftovers, --archive and --url-list ask for in one run
    #[arg(long, default_value_t = 2000, value_name = "N")]
    pub crawl_max: usize,

    /// Ask each hit which methods it allows, with one OPTIONS request
    #[arg(long)]
    pub options: bool,

    /// Send every request through this proxy: http://, https://, socks5:// or socks5h://
    #[arg(short = 'x', long, value_name = "URL")]
    pub proxy: Option<String>,

    /// Send each hit shown, once, through this proxy after the scan (for Burp, ZAP and the like)
    #[arg(long, value_name = "URL")]
    pub replay_proxy: Option<String>,

    /// After the scan, find which parameter names each page found reacts to: many names per request, narrowed down and confirmed. Takes a file of names, or uses a built-in list
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "")]
    pub params: Option<String>,

    /// Where --params puts the names: get (query string) or post (form body)
    #[arg(long, value_enum, default_value = "get", value_name = "WHERE")]
    pub params_in: crate::params::Where,

    /// Names per request for --params
    #[arg(long, default_value_t = 25, value_name = "N")]
    pub params_chunk: usize,

    /// Where --params finds nothing on a page, ask it again with fewer names per request (8), in case the page reads only the first few names of a request. About three times the requests for those pages
    #[arg(long, requires = "params")]
    pub params_thorough: bool,

    /// Most pages --params looks at
    #[arg(long, default_value_t = 50, value_name = "N")]
    pub params_max: usize,

    /// Send words the URL parser would change (../x, %2e%2e/x, a#b, a\b) exactly as written, with fuzztally's own HTTP/1.1 sender (no proxy, no redirects)
    #[arg(long)]
    pub raw_path: bool,

    /// Accept any TLS certificate, as an intercepting proxy needs
    #[arg(short = 'k', long)]
    pub insecure: bool,

    /// No status line while the scan runs
    #[arg(short = 'q', long)]
    pub quiet: bool,

    /// Do not print hits while the scan runs. On a terminal each hit is printed as soon
    /// as it has been confirmed, and listed again, with the rest, when its folder is done
    #[arg(long)]
    pub no_live: bool,

    /// Print each hit as one line of JSON on standard output (the summary goes to
    /// standard error), for piping into other tools
    #[arg(long, conflicts_with = "silent")]
    pub jsonl: bool,

    /// Print only the URL of each hit on standard output (the summary goes to standard
    /// error)
    #[arg(long)]
    pub silent: bool,

    /// Print one short, ranked JSON report on standard output, made for programs and AI
    /// agents (the summary goes to standard error)
    #[arg(long, conflicts_with_all = ["jsonl", "silent"])]
    pub brief: bool,

    /// Write the hits to a file
    #[arg(short = 'o', long, value_name = "FILE")]
    pub output: Option<String>,

    /// Show what is new, changed or gone since an earlier scan, given its JSON report (-o).
    /// Exit code 3 when something is
    #[arg(long, value_name = "FILE", conflicts_with = "resume")]
    pub compare: Option<String>,

    /// Output file format (default: from the file extension, else json)
    #[arg(long, value_enum, requires = "output")]
    pub format: Option<Format>,

    /// After the scan, list the kinds of not-found page that were learned
    #[arg(long)]
    pub explain: bool,

    /// Build the requests and print them, without sending anything
    #[arg(long)]
    pub dry_run: bool,

    /// With --dry-run, how many requests to print
    #[arg(long, default_value_t = 10)]
    pub show: usize,
}

impl Args {
    /// The option that takes names from outside the wordlist, if one is used.
    pub fn follows(&self) -> Option<&'static str> {
        [(self.crawl, "--crawl"), (self.leftovers, "--leftovers"), (self.archive, "--archive"), (self.url_list.is_some(), "--url-list")]
            .into_iter()
            .find_map(|(on, name)| on.then_some(name))
    }

    /// The extensions given with -e, without `auto`, and whether `auto` is among them.
    pub fn extension_words(&self) -> (Vec<&str>, bool) {
        let all: Vec<&str> = self.extensions.iter().flat_map(|e| e.split(',')).map(str::trim).filter(|e| !e.is_empty()).collect();
        (all.iter().copied().filter(|e| *e != "auto").collect(), all.contains(&"auto"))
    }

    /// Turns --match, --filter and the short flags into one `Filter`.
    pub fn build_filter(&self) -> Result<Filter, String> {
        let mut f = Filter::default();
        for e in &self.match_expr {
            f.add_match(filter::parse(e).map_err(|m| format!("--match: {m}"))?);
        }
        for e in &self.filter_expr {
            f.add_filter(filter::parse(e).map_err(|m| format!("--filter: {m}"))?);
        }
        if let Some(l) = &self.mc {
            f.add_match(filter::list_expr("status", l).map_err(|m| format!("--mc: {m}"))?);
        }
        for (flag, field, list) in
            [("--fc", "status", &self.fc), ("--fs", "size", &self.fs), ("--fw", "words", &self.fw), ("--fl", "lines", &self.fl)]
        {
            if let Some(l) = list {
                f.add_filter(filter::list_expr(field, l).map_err(|m| format!("{flag}: {m}"))?);
            }
        }
        if let Some(re) = &self.fr {
            f.add_filter(Expr::body_regex(re).map_err(|m| format!("--fr: {m}"))?);
        }
        Ok(f)
    }

    /// --delay as a range of durations.
    pub fn delay_range(&self) -> Result<Option<(std::time::Duration, std::time::Duration)>, String> {
        let Some(raw) = &self.delay else { return Ok(None) };
        let bad = || format!("--delay: '{raw}' is not a number of seconds or a range like 0.1-0.5");
        let secs = |s: &str| -> Result<std::time::Duration, String> {
            let v: f64 = s.trim().parse().map_err(|_| bad())?;
            if !v.is_finite() || !(0.0..=3600.0).contains(&v) {
                return Err(bad());
            }
            Ok(std::time::Duration::from_secs_f64(v))
        };
        let (lo, hi) = match raw.split_once('-') {
            Some((a, b)) => (secs(a)?, secs(b)?),
            None => (secs(raw)?, secs(raw)?),
        };
        if lo > hi { Err(bad()) } else { Ok(Some((lo, hi))) }
    }

    /// --max-time as a duration.
    pub fn max_time(&self) -> Result<Option<std::time::Duration>, String> {
        let Some(raw) = &self.max_time else { return Ok(None) };
        parse_duration(raw).map(Some).ok_or_else(|| format!("--max-time: '{raw}' is not a time like 90s, 30m or 2h"))
    }

    /// --rate, checked.
    pub fn rate(&self) -> Result<Option<f64>, String> {
        match self.rate {
            Some(r) => usable_rate(r).map(Some).ok_or_else(|| format!("--rate must be a number from 0.001 up, not {r}")),
            None => Ok(None),
        }
    }

    /// The status ranges from --recursion-status.
    pub fn recursion_ranges(&self) -> Result<Vec<(u16, u16)>, String> {
        let Some(list) = &self.recursion_status else { return Ok(vec![]) };
        list.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|item| {
                let bad = || format!("--recursion-status: '{item}' is not a status code or a range like 200-299");
                let (a, b) = item.split_once('-').unwrap_or((item, item));
                let (a, b): (u16, u16) = (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?);
                if a > b { Err(bad()) } else { Ok((a, b)) }
            })
            .collect()
    }
}

/// A rate that can be kept: one request in 1,000 seconds is the slowest.
pub fn usable_rate(r: f64) -> Option<f64> {
    (r.is_finite() && r >= 0.001).then_some(r)
}

/// `90s`, `30m`, `2h`, `1h30m`, or a plain number of seconds.
pub fn parse_duration(raw: &str) -> Option<std::time::Duration> {
    let raw = raw.trim();
    if let Ok(n) = raw.parse::<u64>() {
        return (n > 0).then(|| std::time::Duration::from_secs(n));
    }
    let mut total = 0u64;
    let mut num = String::new();
    for c in raw.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: u64 = num.parse().ok()?;
        num.clear();
        total = total.checked_add(n.checked_mul(match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return None,
        })?)?;
    }
    (num.is_empty() && total > 0).then(|| std::time::Duration::from_secs(total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("45"), Some(Duration::from_secs(45)));
        for bad in ["", "0", "0s", "m", "10x", "1.5h", "10m5"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn delays_and_rates() {
        let a = |extra: &[&str]| {
            let mut v = vec!["fuzztally", "-u", "http://h/TALLY", "-w", "w.txt"];
            v.extend_from_slice(extra);
            Args::try_parse_from(v).unwrap()
        };
        assert_eq!(a(&["--delay", "0.5"]).delay_range().unwrap(), Some((Duration::from_millis(500), Duration::from_millis(500))));
        assert_eq!(a(&["--delay", "0.1-0.3"]).delay_range().unwrap(), Some((Duration::from_millis(100), Duration::from_millis(300))));
        for bad in ["0.3-0.1", "x", "-1", "1-", "nan", "4000"] {
            assert!(a(&[&format!("--delay={bad}")]).delay_range().is_err(), "{bad}");
        }
        assert_eq!(a(&["--rate", "2.5"]).rate().unwrap(), Some(2.5));
        assert!(a(&["--rate", "0"]).rate().is_err());
        assert!(a(&["--max-time", "soon"]).max_time().is_err());
    }

    #[test]
    fn request_file_excludes_url_method_and_body() {
        let parse = |v: &[&str]| Args::try_parse_from([&["fuzztally"], v].concat());
        assert!(parse(&["--request", "r.txt", "-w", "w"]).is_ok());
        assert!(parse(&["--request", "r.txt", "-u", "http://h/", "-w", "w"]).is_err());
        assert!(parse(&["--request", "r.txt", "-X", "PUT", "-w", "w"]).is_err());
        assert!(parse(&["-w", "w"]).is_err(), "a target is needed");
        assert!(parse(&["--urls-file", "u.txt", "-w", "w"]).is_ok());
        assert!(parse(&["-u", "http://h/TALLY", "-w", "w", "--jsonl", "--silent"]).is_err());
    }
}
