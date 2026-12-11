//! Turns the command line into a checked scan plan, before any request is sent.

use crate::cli::Args;
use crate::marker::{self, WordlistSpec};
use crate::request::{self, Template};
use crate::wordlist::{self, Combos, Wordlist};

#[derive(Debug, Clone)]
pub struct Plan {
    pub template: Template,
    pub specs: Vec<WordlistSpec>,
    pub lists: Vec<Wordlist>,
    pub combos: Combos,
    pub total: usize,
    pub warnings: Vec<String>,
}

pub fn prepare(args: &Args) -> Result<Plan, Box<dyn std::error::Error>> {
    if !marker::is_valid_name(&args.marker) {
        return Err(marker::MarkerError::InvalidName(args.marker.clone()).into());
    }
    if !(args.url.starts_with("http://") || args.url.starts_with("https://")) {
        return Err(format!("the URL '{}' must start with http:// or https://", args.url).into());
    }

    let specs: Vec<WordlistSpec> =
        args.wordlists.iter().map(|w| WordlistSpec::parse(w, &args.marker)).collect();
    marker::check_names(&specs)?;

    let headers = args
        .headers
        .iter()
        .map(|h| request::parse_header(h))
        .collect::<Result<Vec<_>, _>>()?;
    let template = Template {
        method: args.method.clone(),
        url: args.url.clone(),
        headers,
        body: args.data.clone(),
    };

    for s in &specs {
        if !template.uses(&s.name) {
            return Err(marker::MarkerError::NotInRequest(s.name.clone()).into());
        }
    }

    if args.recursion {
        if specs.len() != 1 {
            return Err("--recursion works with one wordlist; the next folder's URL is built from it".into());
        }
        if args.url.contains('?') || args.url.contains('#') {
            return Err("--recursion needs a URL without a query string; the marker must be the last part of the path".into());
        }
        if !args.url.ends_with(&specs[0].name) {
            return Err(format!(
                "--recursion needs the marker at the very end of the URL, like https://site.test/{}",
                specs[0].name
            )
            .into());
        }
        if args.resume.is_some() {
            return Err("--resume cannot be combined with --recursion yet".into());
        }
    }

    let mut warnings = Vec::new();
    let mut lists = Vec::new();
    for s in &specs {
        let l = wordlist::load(&s.path, args.ignore_comments)?;
        if l.duplicates_removed > 0 {
            warnings.push(format!(
                "{}: {} repeated lines removed, {} words kept",
                s.path,
                l.duplicates_removed,
                l.words.len()
            ));
        }
        lists.push(l);
    }

    let lens: Vec<usize> = lists.iter().map(|l| l.words.len()).collect();
    if args.mode == wordlist::Mode::Pitchfork && lens.iter().any(|&n| n != lens[0]) {
        warnings.push(format!(
            "pitchfork pairs words one to one, but the lists differ in length ({lens:?}); only the first {} pairs are used",
            lens.iter().min().unwrap()
        ));
    }
    let combos = Combos::new(lens, args.mode);
    let total = combos
        .total()
        .ok_or("too many combinations: the wordlists multiplied overflow; use fewer or shorter lists")?;

    Ok(Plan { template, specs, lists, combos, total, warnings })
}

impl Plan {
    /// The built request for combination number `n`.
    pub fn request(&self, n: usize) -> request::Request {
        let idx = self.combos.get(n);
        let assignment: Vec<(&str, &str)> = self
            .specs
            .iter()
            .zip(&self.lists)
            .zip(&idx)
            .map(|((s, l), &i)| (s.name.as_str(), l.words[i].as_str()))
            .collect();
        self.template.build(&assignment)
    }
}
