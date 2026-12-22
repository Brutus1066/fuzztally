//! Files that version control and desktops leave behind, and that list the names of the
//! files around them: `.DS_Store`, `.git/index`, `.svn/entries`, `.svn/wc.db`,
//! `CVS/Entries` and `.gitignore`. A server that gives one away tells which paths exist, including names no
//! wordlist has. Only the names are read; nothing else is downloaded because of them.
//!
//! These bytes come from the scanned site. Every length is checked, and a file that is cut
//! short or damaged gives the names up to that point.

use crate::sqlite;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    DsStore,
    GitIndex,
    Svn,
    Cvs,
    /// `.gitignore` and files like it: names somebody did not want to share.
    Ignore,
}

impl Kind {
    pub fn tag(self) -> &'static str {
        match self {
            Kind::DsStore => "ds-store",
            Kind::GitIndex => "git-repository",
            Kind::Svn => "svn-repository",
            Kind::Cvs => "cvs-repository",
            Kind::Ignore => "ignore-file",
        }
    }
}

/// The files `--leftovers` looks for in every folder.
pub const FILES: &[&str] = &[".DS_Store", ".git/index", ".gitignore", ".svn/entries", ".svn/wc.db", "CVS/Entries"];

/// A leftover file and the names in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub kind: Kind,
    /// Paths relative to the folder the file describes.
    pub names: Vec<String>,
}

impl Leftover {
    /// The names as URLs, for the file found at `url`.
    pub fn urls(&self, url: &str) -> Vec<String> {
        let Some(base) = base(self.kind, url) else { return vec![] };
        self.names.iter().map(|n| format!("{base}{}", crate::normalize::url_encode(n))).collect()
    }
}

/// Names one file may give. More are left out.
pub const MAX_NAMES: usize = 5000;

/// Reads `body` if it is a leftover file. Told by content, so a page that merely answers at
/// that address is none.
pub fn read(url: &str, body: &[u8]) -> Option<Leftover> {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let (kind, names) = if body.starts_with(b"\0\0\0\x01Bud1") {
        (Kind::DsStore, ds_store(body))
    } else if body.starts_with(b"DIRC\0\0\0") {
        (Kind::GitIndex, git_index(body))
    } else if body.starts_with(b"SQLite format 3\0") && path.ends_with("/wc.db") {
        (Kind::Svn, sqlite::texts(body, "nodes", "local_relpath", MAX_NAMES * 2))
    } else if path.ends_with("/entries") {
        (Kind::Svn, svn_entries(body)?)
    } else if path.ends_with("/Entries") {
        (Kind::Cvs, cvs_entries(body)?)
    } else if ["/.gitignore", "/.dockerignore", "/.npmignore"].iter().any(|f| path.ends_with(f)) {
        (Kind::Ignore, ignored(body)?)
    } else {
        return None;
    };
    let mut seen = std::collections::HashSet::new();
    let names = names.into_iter().filter(|n| is_path(n) && seen.insert(n.clone())).take(MAX_NAMES).collect();
    Some(Leftover { kind, names })
}

/// The folder URL (ending in `/`) the names of the leftover file at `url` belong to: its
/// own for `.DS_Store` and `.gitignore`, the one above for the files of version control.
pub fn base(kind: Kind, url: &str) -> Option<String> {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let folder = &url[..=url.rfind('/')?];
    let up = match kind {
        Kind::DsStore | Kind::Ignore => folder,
        _ => {
            let folder = folder.strip_suffix('/')?;
            &folder[..=folder.rfind('/')?]
        }
    };
    // still below the host
    up.split_once("://")?.1.contains('/').then(|| up.to_string())
}

/// A plain relative path: nothing that climbs out, and nothing a path does not hold.
fn is_path(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 400
        && !n.starts_with('/')
        && !n.contains(['\\', '\u{fffd}'])
        && !n.chars().any(char::is_control)
        && n.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
}

/// Records read from one `.DS_Store`, and the longest path in a Git index. Real files stay
/// far below; a file made to waste time or memory stops here.
const MAX_RECORDS: usize = 100_000;
const MAX_PATH: usize = 4096;

fn be32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

/// The file names in a macOS Finder settings file. Its records sit in a B-tree inside a
/// file of blocks; each names a file of the folder.
fn ds_store(b: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let _ = ds_tree(b, &mut names);
    names.dedup();
    names
}

fn ds_tree(b: &[u8], names: &mut Vec<String>) -> Option<()> {
    // positions in the file count from after its first four bytes
    let info = 4 + be32(b, 8)?;
    let count = be32(b, info)?;
    let block = |n: usize| -> Option<&[u8]> {
        if n >= count {
            return None;
        }
        // the low five bits are the size, as a power of two
        let address = be32(b, info + 8 + 4 * n)?;
        let start = 4 + (address & !0x1f);
        let end = start.checked_add(1usize << (address & 0x1f))?;
        b.get(start..end.min(b.len()))
    };
    // after the addresses, padded to a multiple of 256, a table names the main blocks
    let mut at = info + 8 + 4 * count.checked_next_multiple_of(256)?;
    let entries = be32(b, at)?;
    at += 4;
    let mut tree = None;
    for _ in 0..entries.min(64) {
        let len = usize::from(*b.get(at)?);
        if b.get(at + 1..at + 1 + len)? == b"DSDB" {
            tree = be32(b, at + 1 + len);
        }
        at += 1 + len + 4;
    }
    let mut todo = vec![be32(block(tree?)?, 0)?];
    let mut seen = std::collections::HashSet::new();
    while let Some(n) = todo.pop() {
        if names.len() >= MAX_RECORDS || seen.len() >= MAX_RECORDS {
            break;
        }
        if seen.insert(n)
            && let Some(node) = block(n)
        {
            // a damaged node ends itself, not the others
            let _ = ds_node(node, &mut todo, names);
        }
    }
    Some(())
}

fn ds_node(node: &[u8], todo: &mut Vec<usize>, names: &mut Vec<String>) -> Option<()> {
    let last_child = be32(node, 0)?;
    let count = be32(node, 4)?;
    if last_child != 0 {
        todo.push(last_child);
    }
    let mut at = 8;
    for _ in 0..count {
        if names.len() >= MAX_RECORDS {
            break;
        }
        if last_child != 0 {
            todo.push(be32(node, at)?);
            at += 4;
        }
        let len = be32(node, at)?.checked_mul(2)?;
        let name = node.get(at + 4..(at + 4).checked_add(len)?)?;
        at += 4 + len;
        let units: Vec<u16> = name.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        // what is kept about the file, then the type of the value
        let kind = node.get(at + 4..at + 8)?;
        at += 8;
        at += match kind {
            b"bool" => 1,
            b"long" | b"shor" | b"type" => 4,
            b"comp" | b"dutc" => 8,
            b"blob" => 4 + be32(node, at)?,
            b"ustr" => 4 + be32(node, at)?.checked_mul(2)?,
            _ => return None,
        };
        names.push(String::from_utf16_lossy(&units));
    }
    Some(())
}

/// The tracked paths in a Git index, versions 2 to 4.
fn git_index(b: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let _ = git_entries(b, &mut names);
    names
}

fn git_entries(b: &[u8], names: &mut Vec<String>) -> Option<()> {
    let version = be32(b, 4)?;
    let count = be32(b, 8)?;
    if !(2..=4).contains(&version) {
        return None;
    }
    let mut at = 12;
    let mut previous: Vec<u8> = Vec::new();
    for _ in 0..count {
        let start = at;
        let flags = u16::from_be_bytes(b.get(at + 60..at + 62)?.try_into().ok()?);
        // 62 bytes with a SHA-1. A repository with SHA-256 ids has longer entries, and its
        // names would come out as nonsense: they are refused by `is_path` or not found.
        at += if version >= 3 && flags & 0x4000 != 0 { 64 } else { 62 };
        if version == 4 {
            // names share their start with the one before: how many bytes to drop, then the rest
            let mut drop = 0usize;
            loop {
                let x = *b.get(at)?;
                at += 1;
                drop = drop << 7 | usize::from(x & 0x7f);
                if x & 0x80 == 0 {
                    break;
                }
                drop = drop.checked_add(1).filter(|d| *d < 1 << 20)?;
            }
            previous.truncate(previous.len().checked_sub(drop)?);
        } else {
            previous.clear();
        }
        let len = b.get(at..)?.iter().position(|&x| x == 0)?;
        previous.extend_from_slice(&b[at..at + len]);
        if previous.len() > MAX_PATH {
            return None;
        }
        at += len;
        // version 4 has one zero byte after the name, the others fill up to eight bytes
        at = if version == 4 { at + 1 } else { start + ((at - start) / 8 + 1) * 8 };
        names.push(String::from_utf8_lossy(&previous).into_owned());
        if names.len() >= MAX_NAMES {
            break;
        }
    }
    Some(())
}

/// `.svn/entries` up to Subversion 1.6: a format number, then one block per name, ended
/// by a form feed, whose first two lines are the name and its kind. The first block is the
/// folder itself. Before 1.4 the file was XML. Newer versions keep only a number in it.
fn svn_entries(b: &[u8]) -> Option<Vec<String>> {
    let text = String::from_utf8_lossy(b);
    if text.trim_start().starts_with("<?xml") && text.contains("<wc-entries") {
        static NAME: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r#"(?s)<entry\b[^>]*?\bname="([^"]+)""#).expect("a valid pattern"));
        return Some(NAME.captures_iter(&text).map(|c| c[1].replace("&amp;", "&")).collect());
    }
    let (first, rest) = text.split_once('\n')?;
    if first.is_empty() || first.len() > 3 || !first.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if rest.trim().is_empty() {
        // `12` alone: the names are in wc.db
        return Some(vec![]);
    }
    let blocks: Vec<&str> = rest.split('\u{c}').collect();
    let mut names = Vec::new();
    for block in &blocks {
        let mut lines = block.trim_start_matches('\n').lines();
        if let (Some(name), Some("file" | "dir")) = (lines.next(), lines.next())
            && !name.is_empty()
        {
            names.push(name.to_string());
        }
    }
    (blocks.len() > 1).then_some(names)
}

/// `CVS/Entries`: `/name/revision/date/options/tag` for a file, `D/name////` for a folder.
fn cvs_entries(b: &[u8]) -> Option<Vec<String>> {
    let text = String::from_utf8_lossy(b);
    let mut names = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let fields = line.strip_prefix('D').unwrap_or(line);
        // `D` alone says there are no folders
        if fields.is_empty() {
            continue;
        }
        if !fields.starts_with('/') || fields.matches('/').count() != 5 {
            return None;
        }
        names.extend(fields.split('/').nth(1).filter(|n| !n.is_empty()).map(str::to_string));
    }
    (!names.is_empty()).then_some(names)
}

/// The plain paths in a `.gitignore`; patterns name nothing that can be asked for.
fn ignored(b: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(b).ok()?;
    if text.trim_start().starts_with(['<', '{']) {
        return None;
    }
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(['#', '!']));
    let names: Vec<String> = lines
        .filter(|l| !l.contains(['*', '?', '[', '\\']) && !l.contains(char::is_whitespace))
        .map(|l| l.trim_matches('/').to_string())
        .collect();
    (!names.is_empty()).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(url: &str, body: &[u8]) -> Vec<String> {
        read(url, body).unwrap().names
    }

    #[test]
    fn a_finder_settings_file() {
        // written by the Python library ds_store, with enough names for several blocks
        let names = names("http://h/.DS_Store", include_bytes!("../tests/fixtures/ds_store"));
        assert_eq!(names.len(), 124);
        for n in ["backup-2019", "Old Site", "config.inc.php", "\u{fc}ben.txt", "report-000.html", "report-119.html"] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
    }

    #[test]
    fn git_indexes() {
        // written by git; version 3 and 4 also hold a file added with `git add -N`
        let mut want = vec!["a", "app/config/database.php", "app/config/secret-keys.php", "app/x", "index.php"];
        let long = format!("very/{}name.txt", "long/".repeat(20));
        for (file, later) in [
            (&include_bytes!("../tests/fixtures/git_index_v2")[..], false),
            (&include_bytes!("../tests/fixtures/git_index_v3")[..], true),
            (&include_bytes!("../tests/fixtures/git_index_v4")[..], true),
        ] {
            want.truncate(5);
            if later {
                want.push("later.php");
            }
            want.extend(["public/old/report 1.txt", long.as_str()]);
            assert_eq!(names("http://h/.git/index", file), want);
        }
    }

    #[test]
    fn a_subversion_database() {
        let names = names("http://h/.svn/wc.db", include_bytes!("../tests/fixtures/wc.db"));
        assert_eq!(names.len(), 154);
        for n in ["includes/db.php", "legacy/admin.asp", "pages/p000.php", "pages/p149.php"] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
    }

    #[test]
    fn ignore_files() {
        let body = b"# keys\n/config/local.php\nbackup/\n*.log\n!keep\nsecret.key \n";
        let l = read("http://h/a/.gitignore", body).unwrap();
        assert_eq!(l.urls("http://h/a/.gitignore"), ["http://h/a/config/local.php", "http://h/a/backup", "http://h/a/secret.key"]);
        assert_eq!(read("http://h/.gitignore", b"<html>hello</html>"), None);
    }

    #[test]
    fn cvs_files_and_folders() {
        let body = b"/index.asp/1.4/Tue Mar  4 10:11:12 2003//\n/db.inc/1.1/Tue Mar  4 10:11:12 2003/-kb/\nD/admin////\nD\n";
        let l = read("http://h/shop/CVS/Entries", body).unwrap();
        assert_eq!((l.kind, l.names), (Kind::Cvs, vec!["index.asp".into(), "db.inc".into(), "admin".into()]));
        assert_eq!(base(Kind::Cvs, "http://h/shop/CVS/Entries").as_deref(), Some("http://h/shop/"));
        assert_eq!(read("http://h/CVS/Entries", b"<html>not found</html>"), None);
        assert_eq!(read("http://h/CVS/Entries", b""), None);
    }

    #[test]
    fn svn_text_entries() {
        let body =
            b"10\n\ndir\n77\nhttp://svn.test/repo/www\nhttp://svn.test/repo\n\x0c\nconfig.php\nfile\n\n\n\n\x0c\nold_admin\ndir\n\x0c\n";
        assert_eq!(names("http://h/.svn/entries", body), vec!["config.php", "old_admin"]);
        assert_eq!(base(Kind::Svn, "http://h/.svn/entries").as_deref(), Some("http://h/"));
        let xml = br#"<?xml version="1.0"?><wc-entries xmlns="svn:"><entry name="" kind="dir"/><entry
            committed-rev="1" name="a&amp;b.asp" kind="file"/></wc-entries>"#;
        assert_eq!(names("http://h/.svn/entries", xml), vec!["a&b.asp"]);
        // Subversion 1.7 and newer keep only a number here: still a sign, with no names
        assert_eq!(read("http://h/.svn/entries", b"12\n"), Some(Leftover { kind: Kind::Svn, names: vec![] }));
        for other in [&b"<html>x</html>"[..], b"hello\nworld\n", b"404\nnot here\n", b""] {
            assert_eq!(read("http://h/.svn/entries", other), None, "{other:?}");
        }
    }

    #[test]
    fn names_that_are_no_paths_are_left_out() {
        let bad = ["", "/etc/passwd", "../up", "a/../b", "a//b", "a\\b", "a\nb", "a/."];
        assert!(bad.iter().all(|n| !is_path(n)));
        assert!(["a", ".env", "a b/c.php", "é.txt"].iter().all(|n| is_path(n)));
    }

    #[test]
    fn the_folder_the_names_belong_to() {
        assert_eq!(base(Kind::DsStore, "http://h/a/.DS_Store?x=1").as_deref(), Some("http://h/a/"));
        assert_eq!(base(Kind::GitIndex, "http://h/a/.git/index").as_deref(), Some("http://h/a/"));
        assert_eq!(base(Kind::GitIndex, "http://h/index"), None, "nothing above the host");
    }

    /// Version 4 names build on the one before, so a small file could stand for a huge list.
    #[test]
    fn a_git_index_made_to_fill_memory_is_given_up() {
        let mut b = b"DIRC\0\0\0\x04\0\x01\0\0".to_vec();
        for _ in 0..60_000 {
            b.extend([0; 62]);
            b.extend(b"\0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\0");
        }
        let mut names = Vec::new();
        assert_eq!(git_entries(&b, &mut names), None);
        assert!(names.len() < 100, "{}", names.len());
    }

    /// Many block numbers can point at the same bytes.
    #[test]
    fn a_ds_store_that_repeats_itself_ends() {
        const BLOCKS: u32 = 65_536;
        let mut b = b"\0\0\0\x01Bud1".to_vec();
        b.extend((1u32 << 20).to_be_bytes()); // where the block table is
        b.resize(4 + (1 << 20), 0);
        // every block: the 512 KB from offset 0x80000, holding records that also name children
        let node = 4 + 0x80000;
        b[node..node + 8].copy_from_slice(&[0, 0, 0, 1, 0, 1, 0, 0]);
        let record = |child: u32| [&child.to_be_bytes()[..], &[0, 0, 0, 1, 0, b'a'], b"Ilocbool\0"].concat();
        let mut at = node + 8;
        for i in 0..20_000 {
            let r = record(i + 2);
            b[at..at + r.len()].copy_from_slice(&r);
            at += r.len();
        }
        b.extend(BLOCKS.to_be_bytes());
        b.extend([0; 4]);
        for _ in 0..BLOCKS {
            b.extend((0x80000u32 | 19).to_be_bytes());
        }
        b.extend(1u32.to_be_bytes());
        b.extend(b"\x04DSDB\0\0\0\0");
        let mut names = Vec::new();
        let _ = ds_tree(&b, &mut names);
        assert!(!names.is_empty() && names.len() <= MAX_RECORDS, "{}", names.len());
    }

    /// Cut or changed anywhere, a file may give fewer names but never a panic.
    #[test]
    fn damaged_files_do_no_harm() {
        let store = std::fs::read("tests/fixtures/ds_store").unwrap();
        let index = std::fs::read("tests/fixtures/git_index_v4").unwrap();
        let db = std::fs::read("tests/fixtures/wc.db").unwrap();
        let mut random = fastrand::Rng::with_seed(7);
        for (url, file) in [("http://h/.DS_Store", store), ("http://h/.git/index", index), ("http://h/.svn/wc.db", db)] {
            for _ in 0..1500 {
                let mut b = file[..random.usize(..=file.len())].to_vec();
                for _ in 0..random.usize(..6) {
                    if !b.is_empty() {
                        let i = random.usize(..b.len().min(9000));
                        b[i] = random.u8(..);
                    }
                }
                read(url, &b);
            }
        }
    }
}
