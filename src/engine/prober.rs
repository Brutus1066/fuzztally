//! Single requests, sent with the same care as a scan's.

use super::{Engine, Options};
use crate::cause;
use crate::fingerprint::Response;
use crate::prepare::Plan;
use crate::request::Request;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Sends single requests with everything a scan has: the rate limit, delays, cookies,
/// retries with backoff, refusal handling and Cloudflare recognition. Used by the steps
/// that are not a wordlist scan (parameter discovery).
pub struct Prober {
    engine: Arc<Engine>,
}

impl Prober {
    /// Must be called inside the async runtime: Ctrl-C and the time limit stop
    /// the sending, as in a scan.
    pub async fn new(opts: Options) -> Result<Prober, String> {
        let spec = crate::marker::WordlistSpec { path: String::new(), name: "TALLY".into() };
        let plan = Plan {
            template: crate::request::Template { method: "GET".into(), url: "http://localhost/".into(), headers: vec![], body: None },
            specs: vec![spec],
            lists: vec![crate::wordlist::Wordlist { words: vec![], duplicates_removed: 0, gaps: 0 }],
            combos: crate::wordlist::Combos::new(vec![0], crate::wordlist::Mode::Clusterbomb),
            total: 0,
            warnings: vec![],
            targets: vec![],
            encoders: vec![],
            connect: None,
        };
        let engine = Arc::new(Engine::new(plan, opts)?);
        engine.stop_on_ctrl_c();
        engine.stop_at_deadline();
        Ok(Prober { engine })
    }

    /// One request, tried again with a short backoff if it gets no usable answer.
    pub async fn send(&self, req: &Request) -> Result<Response, String> {
        if let Some(why) = self.stopped() {
            return Err(format!("{} {why}", cause::STOPPED));
        }
        self.engine.fetch_retry(req).await
    }

    /// Why sending stopped (too many refusals, a time limit, Ctrl-C), if it did.
    pub fn stopped(&self) -> Option<String> {
        self.engine.stopped().then(|| self.engine.stop_reason.lock().unwrap().clone().unwrap_or_else(|| "stopped".into()))
    }

    /// Requests sent so far, retries included.
    pub fn requests(&self) -> u64 {
        self.engine.requests.load(Ordering::Relaxed)
    }

    /// Notes the engine collected (challenge pages and the like).
    pub fn warnings(&self) -> Vec<String> {
        self.engine.warnings.lock().unwrap().clone()
    }
}
