//! Loading wordlists and walking combinations of several lists.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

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
    /// Blank lines and comments skipped before the last word.
    pub gaps: usize,
}

#[derive(Debug)]
pub enum WordlistError {
    Read { path: String, source: std::io::Error },
    Empty { path: String },
}

impl fmt::Display for WordlistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WordlistError::Read { path, source } if source.kind() == std::io::ErrorKind::NotFound && Path::new(path).is_relative() => {
                write!(
                    f,
                    "cannot read wordlist '{path}': it is not there, nor in a SecLists or wordlists folder (set SECLISTS to the folder SecLists is in)"
                )
            }
            WordlistError::Read { path, source } => write!(f, "cannot read wordlist '{path}': {source}"),
            WordlistError::Empty { path } => write!(f, "wordlist '{path}' has no words"),
        }
    }
}

impl std::error::Error for WordlistError {}

/// The text of a file: UTF-8, or UTF-16 if it starts with that mark (PowerShell 5 writes
/// lists that way). Bytes that are not text become U+FFFD.
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Parses wordlist text: one word per line, trailing `\r` removed, blank lines skipped,
/// repeated lines kept once (first position wins). With `ignore_comments`, lines starting
/// with `#` are skipped too. With `keep_repeats` (pitchfork) repeated lines stay, because
/// each line belongs to the line of the same number in the other lists.
pub fn parse(text: &str, ignore_comments: bool, keep_repeats: bool) -> Wordlist {
    let mut seen = HashSet::new();
    let mut words = Vec::new();
    let mut duplicates_removed = 0;
    let (mut skipped, mut gaps) = (0, 0);
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || (ignore_comments && line.starts_with('#')) {
            skipped += 1;
            continue;
        }
        gaps = skipped;
        if keep_repeats || seen.insert(line.to_string()) {
            words.push(line.to_string());
        } else {
            duplicates_removed += 1;
        }
    }
    Wordlist { words, duplicates_removed, gaps }
}

pub fn load(path: &str, ignore_comments: bool, keep_repeats: bool) -> Result<Wordlist, WordlistError> {
    let bytes = fs::read(path).map_err(|source| WordlistError::Read { path: path.to_string(), source })?;
    let list = parse(&decode(&bytes), ignore_comments, keep_repeats);
    if list.words.is_empty() {
        return Err(WordlistError::Empty { path: path.to_string() });
    }
    Ok(list)
}

/// Where a wordlist was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub path: String,
    /// Said before the scan when the list came from a wordlist folder.
    pub note: Option<String>,
}

/// The folders searched for a list that is not where the path says: SecLists first
/// (`SECLISTS`, then where Kali, Parrot and BlackArch put it, then a copy in the home
/// folder), then Kali's other lists.
pub fn search_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = std::env::var_os("SECLISTS").filter(|d| !d.is_empty()) {
        out.push(PathBuf::from(d));
    }
    for d in [
        "/usr/share/seclists",
        "/usr/share/SecLists",
        "/usr/share/wordlists/seclists",
        "/usr/share/wordlists/SecLists",
        "/opt/SecLists",
        "/opt/seclists",
    ] {
        out.push(PathBuf::from(d));
    }
    for home in ["HOME", "USERPROFILE"] {
        if let Some(h) = std::env::var_os(home).filter(|h| !h.is_empty()) {
            out.push(Path::new(&h).join("SecLists"));
        }
    }
    out.push(PathBuf::from("/usr/share/wordlists"));
    out.dedup();
    out
}

/// Finds `path`: as given, or, for a relative path that is not there, inside the wordlist
/// folders, so that `-w Discovery/Web-Content/common.txt` works where SecLists is installed.
/// A leading `seclists/` folder name is allowed. When nothing is found, the path is
/// returned as given and loading it reports the error.
pub fn locate(path: &str) -> Located {
    locate_in(path, &search_folders())
}

fn locate_in(path: &str, folders: &[PathBuf]) -> Located {
    let given = Located { path: path.to_string(), note: None };
    let p = Path::new(path);
    if p.exists() || p.is_absolute() || path.starts_with('~') {
        return given;
    }
    let normal = path.replace('\\', "/");
    let mut tries = vec![normal.clone()];
    if let Some((first, rest)) = normal.split_once('/')
        && first.eq_ignore_ascii_case("seclists")
    {
        tries.push(rest.to_string());
    }
    for folder in folders {
        for t in &tries {
            let c = t.split('/').filter(|p| !p.is_empty()).fold(folder.clone(), |p, part| p.join(part));
            if c.is_file() {
                let shown = c.to_string_lossy().into_owned();
                return Located { note: Some(format!("wordlist '{path}' read from {shown}")), path: shown };
            }
        }
    }
    given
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
        let l = parse("a\r\nb\n\na\n#c\nb\n", false, false);
        assert_eq!(l.words, vec!["a", "b", "#c"]);
        assert_eq!(l.duplicates_removed, 2);
    }

    #[test]
    fn parse_ignores_comments_on_request() {
        let l = parse("#c\na\n", true, false);
        assert_eq!(l.words, vec!["a"]);
    }

    #[test]
    fn keeps_spaces_inside_words() {
        let l = parse(" a b \n", false, false);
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
    fn lists_are_found_in_wordlist_folders() {
        let d = tempfile::tempdir().unwrap();
        let sec = d.path().join("SecLists");
        std::fs::create_dir_all(sec.join("Discovery/Web-Content")).unwrap();
        std::fs::write(sec.join("Discovery/Web-Content/common.txt"), "a\n").unwrap();
        let folders = vec![d.path().join("missing"), sec.clone()];
        let want = sec.join("Discovery").join("Web-Content").join("common.txt").to_string_lossy().into_owned();
        for given in [
            "Discovery/Web-Content/common.txt",
            "seclists/Discovery/Web-Content/common.txt",
            "SecLists\\Discovery\\Web-Content\\common.txt",
        ] {
            let l = locate_in(given, &folders);
            assert_eq!(l.path, want, "{given}");
            assert!(l.note.unwrap().contains(&want));
        }
        // not found: as given, no note
        let l = locate_in("Discovery/none.txt", &folders);
        assert_eq!(l, Located { path: "Discovery/none.txt".into(), note: None });
        // a file that is there is used as it is
        let here = d.path().join("w.txt");
        std::fs::write(&here, "a\n").unwrap();
        let l = locate_in(here.to_str().unwrap(), &folders);
        assert_eq!(l.note, None);
    }

    #[test]
    fn a_missing_relative_list_names_the_folders() {
        let e = load("nowhere/x.txt", false, false).unwrap_err().to_string();
        assert!(e.contains("SECLISTS"), "{e}");
    }

    #[test]
    fn load_missing_file_errors() {
        assert!(matches!(load("definitely-not-here.txt", false, false), Err(WordlistError::Read { .. })));
    }

    /// PowerShell 5 writes `>` and Out-File as UTF-16.
    #[test]
    fn a_utf_16_list() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("w.txt");
        for big in [false, true] {
            let units = "\u{feff}admin\r\n\u{fc}ben\r\n".encode_utf16();
            let bytes: Vec<u8> = units.flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect();
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(load(p.to_str().unwrap(), false, false).unwrap().words, ["admin", "\u{fc}ben"]);
        }
    }
}
