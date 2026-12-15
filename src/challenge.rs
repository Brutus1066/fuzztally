//! Recognises Cloudflare challenge and block pages.
//!
//! fuzztally does not solve challenges, and it never counts one as an answer. A
//! challenge page is a reply from the protection layer, not from the site, so reading
//! it as "not found" (or "found") would make every word in the list look the same and
//! the scan would report nothing without saying why. Such a reply is treated as "no
//! usable answer": the word is retried, kept for `--resume`, and a run of them stops
//! the scan with a message that says what happened.

/// What kind of Cloudflare reply it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An interactive or JavaScript challenge ("Just a moment...", Turnstile).
    Challenge,
    /// A firewall block page ("Attention Required", error 1020).
    Blocked,
}

impl Kind {
    pub fn describe(self) -> &'static str {
        match self {
            Kind::Challenge => "a Cloudflare challenge page",
            Kind::Blocked => "a Cloudflare block page",
        }
    }
}

/// True when the reply says it came from Cloudflare (the `Server` header), which is
/// when the body is worth reading to look for a challenge.
pub fn from_cloudflare(server: Option<&str>) -> bool {
    server.is_some_and(|s| s.to_ascii_lowercase().contains("cloudflare"))
}

/// Decides whether a reply is a Cloudflare challenge or block.
///
/// - `cf-mitigated: challenge` is Cloudflare's own marker, so it counts at any status.
/// - Otherwise it must be a 403 or 503 from Cloudflare whose body carries a challenge or
///   block marker. A plain Cloudflare 403 or 503 from the site behind it is not one.
pub fn detect(status: u16, server: Option<&str>, cf_mitigated: Option<&str>, body: &str) -> Option<Kind> {
    if cf_mitigated.is_some_and(|v| v.to_ascii_lowercase().contains("challenge")) {
        return Some(Kind::Challenge);
    }
    if !from_cloudflare(server) || !matches!(status, 403 | 503) {
        return None;
    }
    // Challenge pages are small; markers sit in the first part of the page.
    let head: String = body.chars().take(32 * 1024).collect::<String>().to_ascii_lowercase();
    const CHALLENGE: [&str; 6] = [
        "just a moment",
        "/cdn-cgi/challenge-platform",
        "challenges.cloudflare.com",
        "cf-chl-",
        "enable javascript and cookies to continue",
        "checking if the site connection is secure",
    ];
    const BLOCK: [&str; 3] = ["attention required! | cloudflare", "sorry, you have been blocked", "cf-error-details"];
    if CHALLENGE.iter().any(|m| head.contains(m)) {
        Some(Kind::Challenge)
    } else if BLOCK.iter().any(|m| head.contains(m)) {
        Some(Kind::Blocked)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cloudflare_header_counts_at_any_status() {
        assert_eq!(detect(200, None, Some("challenge"), ""), Some(Kind::Challenge));
        assert_eq!(detect(403, Some("cloudflare"), Some("Challenge"), "x"), Some(Kind::Challenge));
        assert_eq!(detect(200, None, Some("other"), ""), None);
    }

    #[test]
    fn a_challenge_needs_cloudflare_a_status_and_a_marker() {
        let page = "<title>Just a moment...</title><script src=\"/cdn-cgi/challenge-platform/h/b\"></script>";
        assert_eq!(detect(403, Some("cloudflare"), None, page), Some(Kind::Challenge));
        assert_eq!(detect(503, Some("Cloudflare"), None, page), Some(Kind::Challenge));
        assert_eq!(detect(200, Some("cloudflare"), None, page), None, "a 200 is not a challenge");
        assert_eq!(detect(403, Some("nginx"), None, page), None, "the site's own words are not Cloudflare's");
        assert_eq!(detect(403, Some("cloudflare"), None, "<h1>Forbidden</h1>"), None, "the site behind it said no");
    }

    #[test]
    fn block_pages_are_told_apart() {
        let page = "<title>Attention Required! | Cloudflare</title>";
        assert_eq!(detect(403, Some("cloudflare"), None, page), Some(Kind::Blocked));
    }
}
