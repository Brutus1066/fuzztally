//! Learned kinds of "not found". A response is "not found" only when its whole fingerprint
//! matches a cluster: status, content type, title and redirect exactly, and length, word
//! count, line count and SimHash within tolerances. This avoids ffuf #387, where one
//! matching number (lines) hid a real page.

use crate::fingerprint::{Fingerprint, distance};

/// How far apart two SimHashes may be to join the same cluster while learning.
const MERGE_DISTANCE: u32 = 12;

#[derive(Debug, Clone)]
pub struct Cluster {
    pub id: usize,
    pub status: u16,
    pub content_type: String,
    pub title: Option<String>,
    pub redirect: Option<String>,
    pub len: (usize, usize),
    pub words: (usize, usize),
    pub lines: (usize, usize),
    pub hashes: Vec<u64>,
    /// How many replies it was learned from.
    pub seen: usize,
    /// The different bodies seen, up to a few. One means the site sends exactly the same
    /// not-found page every time.
    pub digests: Vec<u64>,
    /// Where it was learned, for --explain: "calibration" or "confirmation".
    pub source: &'static str,
    /// Learned before the scan, or still produced by random words when checked later.
    /// Only trusted clusters prove that the target still behaves as at the start.
    pub trusted: bool,
    /// False once it turned out to be a passing page (a block or rate-limit page):
    /// it is then never used to call a word "not found".
    pub active: bool,
}

fn within(v: usize, (lo, hi): (usize, usize), margin: usize) -> bool {
    v + margin >= lo && v <= hi + margin
}

fn widen((lo, hi): (usize, usize), v: usize) -> (usize, usize) {
    (lo.min(v), hi.max(v))
}

impl Cluster {
    pub fn new(id: usize, fp: &Fingerprint, source: &'static str, trusted: bool) -> Cluster {
        Cluster {
            id,
            status: fp.status,
            content_type: fp.content_type.clone(),
            title: fp.title.clone(),
            redirect: fp.redirect.clone(),
            len: (fp.len, fp.len),
            words: (fp.words, fp.words),
            lines: (fp.lines, fp.lines),
            hashes: vec![fp.simhash],
            seen: 1,
            digests: vec![fp.digest],
            source,
            trusted,
            active: true,
        }
    }

    fn same_kind(&self, fp: &Fingerprint) -> bool {
        self.status == fp.status && self.content_type == fp.content_type && self.title == fp.title && self.redirect == fp.redirect
    }

    fn nearest(&self, h: u64) -> u32 {
        self.hashes.iter().map(|&m| distance(m, h)).min().unwrap_or(64)
    }

    fn spread(&self) -> u32 {
        let mut s = 0;
        for (i, &a) in self.hashes.iter().enumerate() {
            for &b in &self.hashes[i + 1..] {
                s = s.max(distance(a, b));
            }
        }
        s
    }

    /// The page came out the same size for every random word. Then a reply that is a little
    /// larger is not that page varying: it can be a small page of its own in a large layout
    /// that both share.
    pub fn is_fixed(&self) -> bool {
        self.seen >= 3 && self.len.0 == self.len.1 && self.words.0 == self.words.1
    }

    /// The full "is this the same not-found page" test.
    pub fn matches(&self, fp: &Fingerprint) -> bool {
        self.matches_within(fp, self.is_fixed())
    }

    /// The same test for a page seen once; `fixed` says what is known of the page it is made from.
    pub fn matches_within(&self, fp: &Fingerprint, fixed: bool) -> bool {
        // still room for a short remark, such as a name that is spelled alike
        let (most_len, most_words) = if fixed { (80, 12) } else { (usize::MAX, usize::MAX) };
        self.same_kind(fp)
            && within(fp.len, self.len, (self.len.1 * 3 / 100).clamp(8, most_len))
            && within(fp.words, self.words, (self.words.1 / 50).clamp(2, most_words))
            && within(fp.lines, self.lines, (self.lines.1 / 20).max(1))
            && self.nearest(fp.simhash) <= (self.spread() + 3).max(6)
    }

    /// `fp` is close enough to match, but this not-found page has been the very same text
    /// every time and `fp` is not that text. A shop's real page can differ from its
    /// not-found page by one sentence under a large menu, so this has to be looked into.
    /// A reply that says 404 or 410 itself needs no second look.
    pub fn is_close_call(&self, fp: &Fingerprint) -> bool {
        !matches!(fp.status, 404 | 410) && self.digests.len() == 1 && self.digests[0] != fp.digest
    }

    /// The two look like one page that varies (a random id in a link, a quote of the day), not
    /// like one page that took the place of another.
    pub fn is_variant_of(&self, other: &Cluster) -> bool {
        let path = |r: &Option<String>| r.as_ref().map(|r| r.split('?').next().unwrap_or("").to_string());
        let near = other.hashes.iter().any(|&h| self.nearest(h) <= MERGE_DISTANCE);
        let same_size = self.len == other.len && self.words == other.words && self.lines == other.lines;
        self.status == other.status
            && self.content_type == other.content_type
            && path(&self.redirect) == path(&other.redirect)
            && ((self.title.is_some() && self.title == other.title) || near || same_size)
    }

    /// Gives this cluster, made from one reply, the variation that `other` has shown.
    pub fn vary_like(&mut self, other: &Cluster) {
        let span = |(lo, hi): (usize, usize), (a, b): (usize, usize)| (lo.saturating_sub(b - a), hi + (b - a));
        self.len = span(self.len, other.len);
        self.words = span(self.words, other.words);
        self.lines = span(self.lines, other.lines);
        self.hashes.extend(&other.hashes);
    }

    /// Looser test used while learning from probes, which are all not-found by definition.
    pub fn can_absorb(&self, fp: &Fingerprint) -> bool {
        self.same_kind(fp) && self.nearest(fp.simhash) <= MERGE_DISTANCE
    }

    pub fn absorb(&mut self, fp: &Fingerprint) {
        self.seen += 1;
        self.len = widen(self.len, fp.len);
        self.words = widen(self.words, fp.words);
        self.lines = widen(self.lines, fp.lines);
        if !self.hashes.contains(&fp.simhash) && self.hashes.len() < 16 {
            self.hashes.push(fp.simhash);
        }
        if !self.digests.contains(&fp.digest) && self.digests.len() < 4 {
            self.digests.push(fp.digest);
        }
    }
}

/// All clusters learned for one scope (one folder of the target).
#[derive(Debug, Default, Clone)]
pub struct Clusters {
    pub list: Vec<Cluster>,
}

impl Clusters {
    pub fn find(&self, fp: &Fingerprint) -> Option<usize> {
        self.list.iter().find(|c| c.active && c.matches(fp)).map(|c| c.id)
    }

    /// Like `find`, without close calls: the reply is a not-found page beyond doubt.
    pub fn explain(&self, fp: &Fingerprint) -> Option<usize> {
        self.list.iter().find(|c| c.active && c.matches(fp) && !c.is_close_call(fp)).map(|c| c.id)
    }

    /// Like `explain`, but only trusted clusters count.
    pub fn explain_trusted(&self, fp: &Fingerprint) -> Option<usize> {
        self.list.iter().find(|c| c.active && c.trusted && c.matches(fp) && !c.is_close_call(fp)).map(|c| c.id)
    }

    /// Like `find`, but only trusted clusters count.
    pub fn find_trusted(&self, fp: &Fingerprint) -> Option<usize> {
        self.list.iter().find(|c| c.active && c.trusted && c.matches(fp)).map(|c| c.id)
    }

    /// Adds a known not-found response: joins an active cluster or starts a new one.
    /// Returns its id and whether it is new.
    pub fn learn(&mut self, fp: &Fingerprint, source: &'static str, trusted: bool) -> (usize, bool) {
        let place = |test: &dyn Fn(&Cluster) -> bool| self.list.iter().position(|c| c.active && test(c));
        let known = place(&|c| c.matches(fp)).or_else(|| place(&|c| c.can_absorb(fp)));
        if let Some(c) = known.map(|i| &mut self.list[i]) {
            c.absorb(fp);
            return (c.id, false);
        }
        let id = self.list.len();
        self.list.push(Cluster::new(id, fp, source, trusted));
        (id, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::{Fingerprint, Response};

    fn fp(status: u16, body: &str, word: &str) -> Fingerprint {
        let r = Response {
            status,
            content_type: "text/html".into(),
            location: None,
            body: body.into(),
            raw_len: body.len(),
            elapsed_ms: 0,
            meta: Default::default(),
            leftover: None,
        };
        Fingerprint::of(&r, &[word])
    }

    fn lined(flavour: &str, n: usize) -> String {
        (0..n).map(|i| format!("{flavour} line {i}\n")).collect()
    }

    #[test]
    fn issue_387_same_lines_different_page_is_not_hidden() {
        let mut c = Clusters::default();
        c.learn(&fp(200, &lined("forbidden", 20), "x1"), "calibration", true);
        // same status and line count, different words and size
        let real = fp(200, &lined("the real control panel with more words", 20), "panel");
        assert_eq!(c.find(&real), None);
    }

    #[test]
    fn soft_404_with_reflection_and_timestamp_matches() {
        let mut c = Clusters::default();
        for (w, t) in [("aaqq1188zz", 1765411200), ("bbqq2299yy", 1765411201), ("ccqq3300xx", 1765411205)] {
            c.learn(&fp(200, &format!("<title>Not found</title><p>no '{w}' at {t}</p>"), w), "calibration", true);
        }
        assert_eq!(c.list.len(), 1);
        assert_eq!(c.find(&fp(200, "<title>Not found</title><p>no 'backup' at 1765419999</p>", "backup")), Some(0));
        assert_eq!(c.find(&fp(200, "<title>Admin login</title><form>sign in</form>", "admin")), None);
    }

    #[test]
    fn different_status_is_a_different_cluster() {
        let mut c = Clusters::default();
        c.learn(&fp(404, "nope", "q"), "calibration", true);
        c.learn(&fp(403, "nope", "q"), "calibration", true);
        assert_eq!(c.list.len(), 2);
        assert_eq!(c.find(&fp(200, "nope", "q")), None);
    }

    #[test]
    fn retired_and_untrusted_clusters() {
        let mut c = Clusters::default();
        let (id, new) = c.learn(&fp(200, "<title>Access denied</title>", "q"), "confirmation", false);
        assert!(new);
        let block = fp(200, "<title>Access denied</title>", "z");
        assert_eq!(c.find(&block), Some(id));
        assert_eq!(c.find_trusted(&block), None);
        c.list[id].active = false;
        assert_eq!(c.find(&block), None);
    }
}
