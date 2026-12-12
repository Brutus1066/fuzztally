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
    }
    if args.backups {
        if specs.len() != 1 {
            return Err("--backups works with one wordlist; the old-copy names are built from the files it finds".into());
        }
        if !in_path(&args.url, &specs[0].name) {
            return Err(format!(
                "--backups needs the marker in the path of the URL, like https://site.test/{}",
                specs[0].name
            )
            .into());
        }
    }
    if args.target_words && !specs.iter().any(|s| whole_path_part(&args.url, &s.name)) {
        return Err(format!(
            "--target-words needs a marker as a whole part of the path, like https://site.test/{}/ or https://site.test/{}",
            specs[0].name, specs[0].name
        )
        .into());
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
    pub fn add_words(&mut self, list: usize, words: &[String]) -> Result<(), String> {
        self.lists[list].words.extend_from_slice(words);
        let lens: Vec<usize> = self.lists.iter().map(|l| l.words.len()).collect();
        self.combos = Combos::new(lens, self.combos.mode());
        self.total = self.combos.total().ok_or("too many combinations after adding the target's words")?;
        Ok(())
    }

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
}
