//! Why a word is unfinished, and what the person running the scan could do about it.
//!
//! The engine keeps a short reason with every word it could not answer. Here those reasons
//! are sorted into a few fixed causes, so a summary can say "12 words unfinished: 80%
//! blocked" and `--brief` can say what to do next. Nothing here changes what is sent: it
//! only names what already happened.
//!
//! The strings the engine writes are the constants below, used by both sides, so the
//! sorting cannot fall out of step with the engine; a test pins every one of them.

use serde_json::{Map, Value, json};

/// "refused with HTTP 429": the site answered 429 or 503.
pub const REFUSED: &str = "refused with HTTP";
/// "answered with a Cloudflare ...": a challenge or block page, not the site's own reply.
pub const CHALLENGED: &str = "answered with";
/// The scan stopped (for any reason) before this request was sent.
pub const STOPPED: &str = "stopped:";
/// The scan stopped before the page that explained this word could be checked again.
pub const UNCHECKED: &str = "stopped: the page it got was not checked again";
/// The not-found page changed during the scan and did not change back.
pub const CHANGED: &str = "the target changed during the scan";
/// ... and kept changing after the batch was checked again.
pub const KEPT_CHANGING: &str = "the target kept changing during the scan";
pub const TIMED_OUT: &str = "timed out";
pub const COULD_NOT_CONNECT: &str = "could not connect";
pub const CUT_OFF: &str = "reply cut off";
pub const CONNECTION_FAILED: &str = "connection failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// A challenge or block page came back instead of the site's own reply.
    Blocked,
    /// The site refused with HTTP 429 or 503.
    RateLimited,
    Timeout,
    /// Could not connect, or the reply was cut off.
    Network,
    /// The target's not-found page changed during the scan.
    Changed,
    /// The scan was stopped before the request was sent.
    Stopped,
    /// Asked twice, answered differently.
    Unstable,
    NotTried,
    Other,
}

impl Cause {
    pub const ALL: [Cause; 9] = [
        Cause::Blocked,
        Cause::RateLimited,
        Cause::Timeout,
        Cause::Network,
        Cause::Changed,
        Cause::Stopped,
        Cause::Unstable,
        Cause::NotTried,
        Cause::Other,
    ];

    /// The name used in JSON.
    pub fn key(self) -> &'static str {
        match self {
            Cause::Blocked => "blocked",
            Cause::RateLimited => "rate_limited",
            Cause::Timeout => "timeout",
            Cause::Network => "network",
            Cause::Changed => "changed",
            Cause::Stopped => "stopped",
            Cause::Unstable => "unstable",
            Cause::NotTried => "not_tried",
            Cause::Other => "other",
        }
    }

    /// The words used in the summary line.
    pub fn phrase(self) -> &'static str {
        match self {
            Cause::Blocked => "blocked",
            Cause::RateLimited => "rate limited",
            Cause::Timeout => "timed out",
            Cause::Network => "connection trouble",
            Cause::Changed => "target changed",
            Cause::Stopped => "scan stopped",
            Cause::Unstable => "unstable",
            Cause::NotTried => "not tried",
            Cause::Other => "other",
        }
    }

    fn index(self) -> usize {
        Cause::ALL.iter().position(|c| *c == self).expect("every cause is in ALL")
    }
}

/// Sorts the reason the engine kept for an unanswered word.
pub fn classify(reason: &str) -> Cause {
    let r = reason.trim_start();
    if r.starts_with(CHALLENGED) {
        Cause::Blocked
    } else if r.starts_with(REFUSED) {
        Cause::RateLimited
    } else if r.starts_with(TIMED_OUT) {
        Cause::Timeout
    } else if r.starts_with(COULD_NOT_CONNECT) || r.starts_with(CUT_OFF) || r.starts_with(CONNECTION_FAILED) {
        Cause::Network
    } else if r.starts_with(CHANGED) || r.starts_with(KEPT_CHANGING) {
        Cause::Changed
    } else if r.starts_with(STOPPED) {
        Cause::Stopped
    } else {
        Cause::Other
    }
}

/// How many unfinished words there are for each cause.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Causes {
    counts: [usize; 9],
}

impl Causes {
    pub fn add(&mut self, c: Cause) {
        self.counts[c.index()] += 1;
    }

    pub fn merge(&mut self, other: &Causes) {
        for (a, b) in self.counts.iter_mut().zip(other.counts) {
            *a += b;
        }
    }

    pub fn get(&self, c: Cause) -> usize {
        self.counts[c.index()]
    }

    pub fn total(&self) -> usize {
        self.counts.iter().sum()
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// "80% blocked, 15% rate limited, 5% timed out", biggest first. A cause under 1% is
    /// shown as "<1%", so a cause that is there is never left out.
    pub fn percent_text(&self) -> String {
        let total = self.total();
        let mut parts: Vec<(Cause, usize)> = Cause::ALL.iter().map(|c| (*c, self.get(*c))).filter(|(_, n)| *n > 0).collect();
        parts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        parts
            .iter()
            .map(|(c, n)| {
                let pct = (*n as f64 * 100.0 / total as f64).round() as usize;
                if pct == 0 { format!("<1% {}", c.phrase()) } else { format!("{pct}% {}", c.phrase()) }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `{"blocked": 12, ...}` with the causes that are there.
    pub fn json(&self) -> Value {
        let mut m = Map::new();
        for c in Cause::ALL {
            if self.get(c) > 0 {
                m.insert(c.key().into(), json!(self.get(c)));
            }
        }
        Value::Object(m)
    }
}

/// One thing the person running the scan could do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// A short fixed name a program can act on.
    pub action: &'static str,
    pub why: String,
}

/// What to do about the unfinished words, hits that were taken back, and a scan that was
/// stopped. The advice is for the owner of the scan: it never says how to get past a
/// block, only how to get the site's permission or to be gentler with it.
pub fn suggest(causes: &Causes, withdrawn: usize, found: usize, stopped: bool) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut add = |action: &'static str, why: String| out.push(Suggestion { action, why });
    let n = |c: Cause| causes.get(c);
    if n(Cause::Blocked) > 0 {
        add(
            "ask_owner_to_allow_scan",
            format!(
                "{} words got a challenge or block page instead of the site's own reply; if the site is yours or you are allowed to test it, ask its owner to allow this scan, then resume",
                n(Cause::Blocked)
            ),
        );
    }
    if n(Cause::RateLimited) > 0 {
        add(
            "lower_rate",
            format!(
                "the site refused {} words with 429 or 503; run again with a lower --rate or fewer --threads, and resume",
                n(Cause::RateLimited)
            ),
        );
    }
    if n(Cause::Timeout) > 0 {
        add(
            "raise_timeout_or_wait",
            format!("{} words timed out; check that the site is up, or raise --timeout, then resume", n(Cause::Timeout)),
        );
    }
    if n(Cause::Network) > 0 {
        add(
            "check_target_reachable",
            format!("{} words had connection trouble; check that the site is reachable from here, then resume", n(Cause::Network)),
        );
    }
    if n(Cause::Changed) > 0 {
        add(
            "run_again_later",
            format!(
                "the target's not-found page changed during the scan for {} words (a maintenance, block or rate-limit page?); wait, then resume",
                n(Cause::Changed)
            ),
        );
    }
    if n(Cause::Unstable) > 0 {
        add("resume", format!("{} words answered differently on a second request; resume to ask again", n(Cause::Unstable)));
    }
    if n(Cause::NotTried) + n(Cause::Stopped) > 0 || stopped {
        add("resume", "the scan stopped before every word was sent; resume to finish the rest".into());
    }
    if n(Cause::Other) > 0 {
        add(
            "read_unanswered_reasons",
            format!(
                "{} words ended with a reason that is not one of the usual ones; the unanswered lines say what it was",
                n(Cause::Other)
            ),
        );
    }
    if withdrawn >= 3 && withdrawn * 5 >= found + withdrawn {
        add(
            "check_withdrawn_before_trusting_hits",
            format!(
                "{withdrawn} hits were taken back after a second look, against {found} that stayed; read the withdrawn evidence before trusting the rest"
            ),
        );
    }
    // "resume" can come from two causes; say it once
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| seen.insert(s.action));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_the_engine_writes_is_sorted() {
        assert_eq!(classify(&format!("{REFUSED} 429")), Cause::RateLimited);
        assert_eq!(classify(&format!("{REFUSED} 503")), Cause::RateLimited);
        assert_eq!(classify(&format!("{CHALLENGED} a Cloudflare challenge page (HTTP 403)")), Cause::Blocked);
        assert_eq!(classify(TIMED_OUT), Cause::Timeout);
        assert_eq!(classify(&format!("{TIMED_OUT}: operation timed out")), Cause::Timeout);
        assert_eq!(classify(&format!("{COULD_NOT_CONNECT}: refused")), Cause::Network);
        assert_eq!(classify(CUT_OFF), Cause::Network);
        assert_eq!(classify(CONNECTION_FAILED), Cause::Network);
        assert_eq!(classify(CHANGED), Cause::Changed);
        assert_eq!(classify(KEPT_CHANGING), Cause::Changed);
        assert_eq!(classify(&format!("{STOPPED} too many refusals")), Cause::Stopped);
        assert_eq!(classify("something nobody wrote yet"), Cause::Other);
        assert_eq!(classify(""), Cause::Other);
    }

    #[test]
    fn the_percent_text_is_biggest_first_and_never_hides_a_cause() {
        let mut c = Causes::default();
        for _ in 0..80 {
            c.add(Cause::Blocked);
        }
        for _ in 0..19 {
            c.add(Cause::RateLimited);
        }
        c.add(Cause::Timeout);
        assert_eq!(c.percent_text(), "80% blocked, 19% rate limited, 1% timed out");
        let mut tiny = Causes::default();
        for _ in 0..1000 {
            tiny.add(Cause::Blocked);
        }
        tiny.add(Cause::Network);
        assert_eq!(tiny.percent_text(), "100% blocked, <1% connection trouble");
        assert_eq!(Causes::default().percent_text(), "");
    }

    #[test]
    fn counts_merge_and_show_only_what_is_there_in_json() {
        let mut a = Causes::default();
        a.add(Cause::Blocked);
        let mut b = Causes::default();
        b.add(Cause::Blocked);
        b.add(Cause::Unstable);
        a.merge(&b);
        assert_eq!(a.total(), 3);
        assert_eq!(a.json(), json!({ "blocked": 2, "unstable": 1 }));
    }

    #[test]
    fn a_clean_scan_has_nothing_to_suggest() {
        assert!(suggest(&Causes::default(), 0, 10, false).is_empty());
    }

    #[test]
    fn blocked_words_get_ask_the_owner_not_a_way_around() {
        let mut c = Causes::default();
        c.add(Cause::Blocked);
        let s = suggest(&c, 0, 0, false);
        assert_eq!(s[0].action, "ask_owner_to_allow_scan");
    }

    #[test]
    fn no_advice_ever_helps_get_past_a_block() {
        let mut all = Causes::default();
        for c in Cause::ALL {
            all.add(c);
        }
        let banned = [
            "different ip",
            "another ip",
            "change your ip",
            "new ip",
            "cookie",
            "user-agent",
            "user agent",
            "proxy",
            "vpn",
            "bypass",
            "evade",
            "spoof",
            "rotate",
        ];
        for s in suggest(&all, 9, 10, true) {
            let text = format!("{} {}", s.action, s.why).to_ascii_lowercase();
            for b in banned {
                assert!(!text.contains(b), "advice mentions '{b}': {text}");
            }
        }
    }

    #[test]
    fn each_action_is_named_once() {
        let mut c = Causes::default();
        c.add(Cause::Unstable);
        c.add(Cause::NotTried);
        c.add(Cause::Stopped);
        let s = suggest(&c, 0, 0, true);
        assert_eq!(s.iter().filter(|x| x.action == "resume").count(), 1);
    }

    #[test]
    fn many_withdrawn_hits_say_so() {
        let s = suggest(&Causes::default(), 5, 4, false);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].action, "check_withdrawn_before_trusting_hits");
        // a few withdrawn among many that stayed is normal
        assert!(suggest(&Causes::default(), 3, 100, false).is_empty());
    }
}
