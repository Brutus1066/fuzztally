//! An opt-in cookie jar (`--keep-cookies`).
//!
//! Sites that sit behind a CDN or a session layer hand out cookies while you browse
//! (a session id, a renewed clearance cookie). Without a jar every request would send
//! only what `--cookie` said at the start. With the jar, cookies a site sets are sent
//! back to that same host, and the ones from `--cookie` stay as the starting values.
//!
//! Deliberately simple, and safe by being narrow:
//! - cookies are kept per host and port, never sent to another host;
//! - the Domain and Path attributes are ignored (a cookie goes back to the host that
//!   set it, whatever the path);
//! - a cookie is dropped when the site sets it empty or with `Max-Age` of 0 or less;
//!   `Expires` dates are not read, so a cookie lives for the run unless the site clears it.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Default)]
pub struct Jar {
    hosts: Mutex<HashMap<String, Vec<(String, String)>>>,
}

impl Jar {
    pub fn new() -> Jar {
        Jar::default()
    }

    /// Reads `Set-Cookie` header values from a reply of `host`.
    pub fn store<'a>(&self, host: &str, set_cookie: impl IntoIterator<Item = &'a str>) {
        let mut hosts = self.hosts.lock().unwrap();
        for line in set_cookie {
            let mut parts = line.split(';');
            let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { continue };
            let (name, value) = (name.trim(), value.trim());
            if name.is_empty() {
                continue;
            }
            let gone = value.is_empty()
                || parts.any(|attr| {
                    attr.split_once('=')
                        .is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("max-age") && v.trim().parse::<i64>().is_ok_and(|n| n <= 0))
                });
            let list = hosts.entry(host.to_string()).or_default();
            list.retain(|(n, _)| n != name);
            if !gone {
                list.push((name.to_string(), value.to_string()));
            }
        }
    }

    /// The Cookie header for a request to `host`: the cookies the request already
    /// carries, with any the site has set since taking their place. `None` when there
    /// is nothing to send.
    pub fn header(&self, host: &str, existing: Option<&str>) -> Option<String> {
        // (name, the cookie as it is sent); one the user gives without a value stays as it is
        let mut pairs: Vec<(String, String)> = existing
            .unwrap_or("")
            .split(';')
            .map(|p| (p.split_once('=').map_or(p, |(n, _)| n).trim().to_string(), p.trim().to_string()))
            .filter(|(n, _)| !n.is_empty())
            .collect();
        if let Some(mine) = self.hosts.lock().unwrap().get(host) {
            for (n, v) in mine {
                pairs.retain(|(pn, _)| pn != n);
                pairs.push((n.clone(), format!("{n}={v}")));
            }
        }
        (!pairs.is_empty()).then(|| pairs.into_iter().map(|(_, c)| c).collect::<Vec<_>>().join("; "))
    }

    /// How many cookies are held for `host` (for tests and the end-of-run note).
    pub fn count(&self, host: &str) -> usize {
        self.hosts.lock().unwrap().get(host).map_or(0, Vec::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_cookies_are_sent_back_and_replace_the_starting_value() {
        let j = Jar::new();
        j.store("a.test", ["sid=one; Path=/; HttpOnly", "theme=dark"]);
        assert_eq!(j.header("a.test", None).as_deref(), Some("sid=one; theme=dark"));
        assert_eq!(j.header("a.test", Some("sid=old; keep=1")).as_deref(), Some("keep=1; sid=one; theme=dark"));
        j.store("a.test", ["sid=two"]);
        assert_eq!(j.header("a.test", None).as_deref(), Some("theme=dark; sid=two"));
    }

    #[test]
    fn cookies_stay_with_their_host() {
        let j = Jar::new();
        j.store("a.test:80", ["sid=one"]);
        assert_eq!(j.header("b.test:80", None), None);
        assert_eq!(j.header("b.test:80", Some("x=1")).as_deref(), Some("x=1"));
        assert_eq!(j.count("a.test:80"), 1);
    }

    #[test]
    fn empty_or_expired_cookies_are_dropped() {
        let j = Jar::new();
        j.store("a.test", ["sid=one", "tmp=1"]);
        j.store("a.test", ["sid=", "tmp=1; Max-Age=0"]);
        assert_eq!(j.header("a.test", None), None);
        j.store("a.test", ["junk", "=nope", "ok=1; Max-Age=60"]);
        assert_eq!(j.header("a.test", None).as_deref(), Some("ok=1"));
    }

    #[test]
    fn a_cookie_without_a_value_is_kept() {
        assert_eq!(Jar::new().header("a.test", Some("flag; a=1")).as_deref(), Some("flag; a=1"));
    }
}
