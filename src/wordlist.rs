//! Loading wordlists and walking combinations of several lists.

use std::collections::HashSet;
use std::fmt;
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    /// Every word of every list with every word of the others.
    Clusterbomb,
    /// First word of each list together, then the second, and so on.
    Pitchfork,
}

#[derive(Debug, Clone)]
pub struct Wordlist {
    pub words: Vec<String>,
    /// Lines dropped because an identical line came earlier.
    pub duplicates_removed: usize,
}

#[derive(Debug)]
pub enum WordlistError {
    Read { path: String, source: std::io::Error },
    Empty { path: String },
}

impl fmt::Display for WordlistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WordlistError::Read { path, source } => write!(f, "cannot read wordlist '{path}': {source}"),
            WordlistError::Empty { path } => write!(f, "wordlist '{path}' has no words"),
        }
    }
}

impl std::error::Error for WordlistError {}

/// Parses wordlist text: one word per line, trailing `\r` removed, blank lines skipped,
/// repeated lines kept once (first position wins). With `ignore_comments`, lines starting
/// with `#` are skipped too.
pub fn parse(text: &str, ignore_comments: bool) -> Wordlist {
    let mut seen = HashSet::new();
    let mut words = Vec::new();
    let mut duplicates_removed = 0;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || (ignore_comments && line.starts_with('#')) {
            continue;
        }
        if seen.insert(line.to_string()) {
            words.push(line.to_string());
        } else {
            duplicates_removed += 1;
        }
    }
    Wordlist { words, duplicates_removed }
}

pub fn load(path: &str, ignore_comments: bool) -> Result<Wordlist, WordlistError> {
    let bytes = fs::read(path).map_err(|source| WordlistError::Read { path: path.to_string(), source })?;
    let text = String::from_utf8_lossy(&bytes);
    let list = parse(text.strip_prefix('\u{feff}').unwrap_or(&text), ignore_comments);
    if list.words.is_empty() {
        return Err(WordlistError::Empty { path: path.to_string() });
    }
    Ok(list)
}

/// The combinations to try, by index into each list.
#[derive(Debug, Clone)]
pub struct Combos {
    lens: Vec<usize>,
    mode: Mode,
}

impl Combos {
    pub fn new(lens: Vec<usize>, mode: Mode) -> Combos {
        Combos { lens, mode }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Number of requests. `None` if clusterbomb overflows a usize.
    pub fn total(&self) -> Option<usize> {
        if self.lens.is_empty() {
            return Some(0);
        }
        match self.mode {
            Mode::Pitchfork => self.lens.iter().copied().min(),
            Mode::Clusterbomb => self.lens.iter().try_fold(1usize, |acc, &n| acc.checked_mul(n)),
        }
    }

    /// Word indexes for request number `n`. The last list changes fastest.
    pub fn get(&self, n: usize) -> Vec<usize> {
        match self.mode {
            Mode::Pitchfork => vec![n; self.lens.len()],
            Mode::Clusterbomb => {
                let mut out = vec![0; self.lens.len()];
                let mut rest = n;
                for (slot, &len) in out.iter_mut().zip(&self.lens).rev() {
                    *slot = rest % len;
                    rest /= len;
                }
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dedupes_and_trims() {
        let l = parse("a\r\nb\n\na\n#c\nb\n", false);
        assert_eq!(l.words, vec!["a", "b", "#c"]);
        assert_eq!(l.duplicates_removed, 2);
    }

    #[test]
    fn parse_ignores_comments_on_request() {
        let l = parse("#c\na\n", true);
        assert_eq!(l.words, vec!["a"]);
    }

    #[test]
    fn keeps_spaces_inside_words() {
        let l = parse(" a b \n", false);
        assert_eq!(l.words, vec![" a b "]);
    }

    #[test]
    fn clusterbomb_order() {
        let c = Combos::new(vec![2, 3], Mode::Clusterbomb);
        assert_eq!(c.total(), Some(6));
        let all: Vec<_> = (0..6).map(|n| c.get(n)).collect();
        assert_eq!(all, vec![vec![0, 0], vec![0, 1], vec![0, 2], vec![1, 0], vec![1, 1], vec![1, 2]]);
    }

    #[test]
    fn pitchfork_uses_shortest() {
        let c = Combos::new(vec![5, 3], Mode::Pitchfork);
        assert_eq!(c.total(), Some(3));
        assert_eq!(c.get(2), vec![2, 2]);
    }

    #[test]
    fn clusterbomb_overflow_is_none() {
        let c = Combos::new(vec![usize::MAX, 2], Mode::Clusterbomb);
        assert_eq!(c.total(), None);
    }

    #[test]
    fn load_missing_file_errors() {
        assert!(matches!(load("definitely-not-here.txt", false), Err(WordlistError::Read { .. })));
    }
}
