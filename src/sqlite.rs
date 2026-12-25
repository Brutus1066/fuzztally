//! Just enough of the SQLite file format to read one text column of one table, for the
//! `.svn/wc.db` a web server gives away. The file comes from the network, so every offset
//! is checked and a damaged file gives fewer rows, never a crash or a loop.
//!
//! Format: <https://www.sqlite.org/fileformat2.html>

/// Pages visited at most, so a file whose pages point at each other ends.
const MAX_PAGES: usize = 20_000;
/// Rows read at most: many cells can point at the same bytes.
const MAX_ROWS: usize = 100_000;
/// A column further back than this is not looked for.
const MAX_COLUMN: usize = 64;
/// Bytes of a row that are put together from overflow pages. A path sits near the front.
const MAX_ROW: usize = 16 << 10;
/// The longest text taken from a row: paths, and the statement that made the table.
const MAX_TEXT: usize = 1024;
const MAX_SQL: usize = MAX_ROW;

struct Db<'a> {
    bytes: &'a [u8],
    page_size: usize,
    /// Bytes of a page that hold content (some files keep a reserved strip at the end).
    usable: usize,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn be32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// A variable-length integer and how many bytes it took.
fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &x) in b.iter().take(9).enumerate() {
        if i == 8 {
            return Some((v << 8 | u64::from(x), 9));
        }
        v = v << 7 | u64::from(x & 0x7f);
        if x & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

/// The bytes a value of this serial type takes in the record's body.
fn serial_len(t: u64) -> usize {
    match t {
        0 | 8 | 9 => 0,
        1..=4 => t as usize,
        5 => 6,
        6 | 7 => 8,
        // blobs are even, texts are odd
        _ => usize::try_from(t.saturating_sub(12) / 2).unwrap_or(usize::MAX),
    }
}

/// Column `n` of a record, if it is a text of at most `max` bytes that lies within the part
/// of it that was read.
fn text_column(record: &[u8], n: usize, max: usize) -> Option<String> {
    let (header_len, first) = varint(record)?;
    let header = record.get(first..usize::try_from(header_len).ok()?)?;
    let mut body = usize::try_from(header_len).ok()?;
    let mut at = 0;
    for column in 0.. {
        let (t, used) = varint(header.get(at..)?)?;
        at += used;
        let len = serial_len(t);
        if column == n {
            let is_text = t >= 13 && t % 2 == 1 && len <= max;
            let text = record.get(body..body.checked_add(len)?)?;
            return is_text.then(|| String::from_utf8_lossy(text).into_owned());
        }
        body = body.checked_add(len)?;
    }
    None
}

impl<'a> Db<'a> {
    fn open(bytes: &'a [u8]) -> Option<Db<'a>> {
        if !bytes.starts_with(b"SQLite format 3\0") {
            return None;
        }
        let page_size = match be16(bytes, 16)? {
            1 => 65536,
            n if n.is_power_of_two() && n >= 512 => n,
            _ => return None,
        };
        // 1 is UTF-8, which every Subversion database uses
        if be32(bytes, 56)? != 1 {
            return None;
        }
        Some(Db { bytes, page_size, usable: page_size - usize::from(*bytes.get(20)?) })
    }

    /// Page `n`, counted from 1. A file cut short gives the pages that are whole.
    fn page(&self, n: usize) -> Option<&'a [u8]> {
        let start = n.checked_sub(1)?.checked_mul(self.page_size)?;
        self.bytes.get(start..start.checked_add(self.page_size)?)
    }

    /// Calls `row` with each record of the table whose tree starts at page `root`.
    fn rows(&self, root: usize, row: &mut dyn FnMut(&[u8])) {
        let mut seen = std::collections::HashSet::new();
        let mut todo = vec![root];
        let mut left = MAX_ROWS;
        let mut row = |r: &[u8]| {
            left -= 1;
            row(r);
            left > 0
        };
        while let Some(n) = todo.pop() {
            if seen.len() >= MAX_PAGES || !seen.insert(n) {
                continue;
            }
            if let Some(page) = self.page(n)
                && self.read_page(page, if n == 1 { 100 } else { 0 }, &mut todo, &mut row) == Some(false)
            {
                return;
            }
        }
    }

    /// `Some(false)` when `row` wants no more.
    fn read_page(&self, page: &[u8], head: usize, todo: &mut Vec<usize>, row: &mut dyn FnMut(&[u8]) -> bool) -> Option<bool> {
        let kind = *page.get(head)?;
        let cells = be16(page, head + 3)?;
        let inner = match kind {
            5 => true,
            13 => false,
            _ => return None,
        };
        let pointers = head + if inner { 12 } else { 8 };
        if inner {
            todo.push(be32(page, head + 8)?);
        }
        for i in 0..cells {
            let cell = page.get(be16(page, pointers + 2 * i)?..)?;
            if inner {
                todo.push(be32(cell, 0)?);
                continue;
            }
            let (size, a) = varint(cell)?;
            let (_rowid, b) = varint(cell.get(a..)?)?;
            let record = cell.get(a + b..)?;
            let local = self.local_part(size);
            let here = &record[..local.min(record.len())];
            // the rest of a long row is on a chain of overflow pages, named right after it
            let whole = be32(record, local).filter(|_| (local as u64) < size && here.len() < MAX_ROW).map(|next| {
                let mut whole = here.to_vec();
                self.overflow(next, size, &mut whole);
                whole
            });
            if !row(whole.as_deref().unwrap_or(here)) {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Adds the overflow pages from `next` on to `row`, up to `size` or [`MAX_ROW`] bytes.
    fn overflow(&self, mut next: usize, size: u64, row: &mut Vec<u8>) {
        let want = usize::try_from(size).unwrap_or(usize::MAX).min(MAX_ROW);
        // every page adds at least 253 bytes, so a chain that is a ring ends too
        while row.len() < want
            && let Some(page) = self.page(next)
        {
            let part = &page[4..self.usable];
            row.extend_from_slice(&part[..part.len().min(want - row.len())]);
            next = be32(page, 0).unwrap_or(0);
        }
    }

    /// How much of a record of `size` bytes is on the page itself; the rest is on overflow
    /// pages.
    fn local_part(&self, size: u64) -> usize {
        let max = self.usable.saturating_sub(35);
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        if size <= max {
            return size;
        }
        let min = (self.usable.saturating_sub(12)) * 32 / 255 - 23;
        let k = min + (size - min) % (self.usable - 4);
        if k <= max { k } else { min }
    }
}

/// The names of the columns in a `CREATE TABLE` statement, in order.
fn column_names(sql: &str) -> Vec<String> {
    let inside = sql.split_once('(').map_or("", |(_, r)| r);
    let mut names = Vec::new();
    let (mut depth, mut start) = (0, 0);
    let mut parts = Vec::new();
    for (i, c) in inside.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                parts.push(&inside[start..i]);
                break;
            }
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&inside[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    for p in parts {
        let name = p.split_whitespace().next().unwrap_or("").trim_matches(['"', '`', '[', ']']);
        // table constraints come after the columns
        if ["primary", "unique", "check", "foreign", "constraint"].contains(&name.to_ascii_lowercase().as_str()) {
            break;
        }
        names.push(name.to_ascii_lowercase());
    }
    names
}

/// Every text in `column` of `table`, up to `limit`, in file order.
pub fn texts(bytes: &[u8], table: &str, column: &str, limit: usize) -> Vec<String> {
    let Some(db) = Db::open(bytes) else { return vec![] };
    let mut found = None;
    // the schema table: type, name, tbl_name, rootpage, sql
    db.rows(1, &mut |r| {
        if found.is_none()
            && text_column(r, 0, 16).as_deref() == Some("table")
            && text_column(r, 1, 64).is_some_and(|n| n.eq_ignore_ascii_case(table))
            && let (Some(root), Some(sql)) = (int_column(r, 3), text_column(r, 4, MAX_SQL))
        {
            found = column_names(&sql).iter().take(MAX_COLUMN).position(|c| c == column).map(|i| (root, i));
        }
    });
    let mut out = Vec::new();
    if let Some((root, i)) = found {
        db.rows(root, &mut |r| {
            if out.len() < limit
                && let Some(t) = text_column(r, i, MAX_TEXT)
            {
                out.push(t);
            }
        });
    }
    out
}

/// Column `n` of a record as a small positive whole number.
fn int_column(record: &[u8], n: usize) -> Option<usize> {
    let (header_len, first) = varint(record)?;
    let header_len = usize::try_from(header_len).ok()?;
    let header = record.get(first..header_len)?;
    let (mut body, mut at) = (header_len, 0);
    for column in 0.. {
        let (t, used) = varint(header.get(at..)?)?;
        at += used;
        if column == n {
            return match t {
                1..=4 => Some(record.get(body..body + t as usize)?.iter().fold(0, |v, &b| v << 8 | usize::from(b))),
                9 => Some(1),
                _ => None,
            };
        }
        body = body.checked_add(serial_len(t))?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints() {
        assert_eq!(varint(&[0x05]), Some((5, 1)));
        assert_eq!(varint(&[0x81, 0x00]), Some((128, 2)));
        assert_eq!(varint(&[0xff; 9]), Some((u64::MAX, 9)));
        assert_eq!(varint(&[0x80, 0x80]), None);
    }

    #[test]
    fn columns_of_a_create_statement() {
        let sql = "CREATE TABLE NODES (\n  wc_id  INTEGER NOT NULL REFERENCES WCROOT (id),\n  local_relpath  TEXT NOT NULL,\n \"kind\" TEXT, PRIMARY KEY (wc_id, local_relpath)\n)";
        assert_eq!(column_names(sql), vec!["wc_id", "local_relpath", "kind"]);
    }

    #[test]
    fn nonsense_gives_nothing() {
        assert!(texts(b"", "nodes", "local_relpath", 10).is_empty());
        let mut b = b"SQLite format 3\0".to_vec();
        b.extend([0xff; 4096]);
        assert!(texts(&b, "nodes", "local_relpath", 10).is_empty());
    }
}
