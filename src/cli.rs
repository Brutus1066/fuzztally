use crate::marker::DEFAULT_MARKER;
use crate::filter::{self, Expr, Filter};
use crate::output::Format;
use crate::wordlist::Mode;
use clap::Parser;

/// Web content discovery that accounts for every word.
///
/// Put a marker word (default TALLY) anywhere in the URL, headers, method or body.
/// Only use it on sites you own or are allowed to test.
#[derive(Parser, Debug)]
#[command(name = "fuzztally", version, about, long_about = None)]
pub struct Args {
    /// Target URL, with the marker in it, e.g. https://site.test/TALLY
    #[arg(short = 'u', long)]
    pub url: String,

    /// Wordlist, as `file` (uses the default marker) or `file:NAME`. Repeat for several lists.
    #[arg(short = 'w', long = "wordlist", required = true)]
    pub wordlists: Vec<String>,

    /// HTTP method (may contain a marker)
    #[arg(short = 'X', long, default_value = "GET")]
    pub method: String,

    /// Extra header `Name: value`. Repeat for several.
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,

    /// Request body (may contain a marker)
    #[arg(short = 'd', long)]
    pub data: Option<String>,

    /// How several wordlists are combined
    #[arg(long, value_enum, default_value = "clusterbomb")]
    pub mode: Mode,

    /// The default marker word, for lists given without `:NAME`
    #[arg(long, default_value = DEFAULT_MARKER)]
    pub marker: String,

    /// Also try every word with these extensions, like php,bak (or .php,.bak): `admin`,
    /// `admin.php`, `admin.bak`. Applies to the list of the default marker.
    #[arg(short = 'e', long, value_name = "LIST")]
    pub extensions: Option<String>,

    /// Skip wordlist lines that start with `#`
    #[arg(long)]
    pub ignore_comments: bool,

    /// Requests in flight at once
    #[arg(short = 't', long, default_value_t = 20)]
    pub threads: usize,

    /// Seconds to wait for each reply
    #[arg(long, default_value_t = 10)]
    pub timeout: u64,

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
    /// Fields: status, size, words, lines, type, title, redirect, body, word.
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
    #[arg(long, value_name = "LIST")]
    pub recursion_status: Option<String>,

    /// After each folder, look for old copies of every file found: NAME.bak, NAME~, .NAME.swp and the like
    #[arg(long)]
    pub backups: bool,

    /// Add words found on the target to the wordlist: paths in robots.txt, the sitemaps and the links on the page scanned
    #[arg(long)]
    pub target_words: bool,

    /// Send every request through this proxy: http://, https://, socks5:// or socks5h://
    #[arg(short = 'x', long, value_name = "URL")]
    pub proxy: Option<String>,

    /// Send each hit shown, once, through this proxy after the scan (for Burp, ZAP and the like)
    #[arg(long, value_name = "URL")]
    pub replay_proxy: Option<String>,

    /// Accept any TLS certificate, as an intercepting proxy needs
    #[arg(short = 'k', long)]
    pub insecure: bool,

    /// Write the hits to a file
    #[arg(short = 'o', long, value_name = "FILE")]
    pub output: Option<String>,

    /// Output file format (default: from the file extension, else json)
    #[arg(long, value_enum)]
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
        for (flag, field, list) in [
            ("--fc", "status", &self.fc),
            ("--fs", "size", &self.fs),
            ("--fw", "words", &self.fw),
            ("--fl", "lines", &self.fl),
        ] {
            if let Some(l) = list {
                f.add_filter(filter::list_expr(field, l).map_err(|m| format!("{flag}: {m}"))?);
            }
        }
        if let Some(re) = &self.fr {
            f.add_filter(Expr::body_regex(re).map_err(|m| format!("--fr: {m}"))?);
        }
        Ok(f)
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
