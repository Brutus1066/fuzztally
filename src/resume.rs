//! The resume file: the words still to do (unanswered or not tried), tied to the exact
//! command and wordlists through a plan id, so it cannot be used with a different scan.
//!
//! ```text
//! fuzztally resume 1
//! plan 9c1f0a33e8d2b417
//! total 4658
//! pending 12 15 99
//! ```

use crate::prepare::Plan;
use std::fs;

const HEADER: &str = "fuzztally resume 1";

fn fnv1a(h: &mut u64, s: &str) {
    for b in s.bytes().chain([0xff]) {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

/// Changes when the request, the markers, the mode or any wordlist changes.
pub fn plan_id(plan: &Plan) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let t = &plan.template;
    fnv1a(&mut h, &t.method);
    fnv1a(&mut h, &t.url);
    for (k, v) in &t.headers {
        fnv1a(&mut h, k);
        fnv1a(&mut h, v);
    }
    fnv1a(&mut h, t.body.as_deref().unwrap_or("\u{0}none"));
    fnv1a(&mut h, &format!("{:?}", plan.combos.mode()));
    for (s, l) in plan.specs.iter().zip(&plan.lists) {
        fnv1a(&mut h, &s.name);
        for w in &l.words {
            fnv1a(&mut h, w);
        }
    }
    format!("{h:016x}")
}

/// `id` and `total` come from `plan_id` and `Plan::total`, taken before the scan.
pub fn write(path: &str, id: &str, total: usize, pending: &[usize]) -> std::io::Result<()> {
    let list: Vec<String> = pending.iter().map(usize::to_string).collect();
    fs::write(path, format!("{HEADER}\nplan {id}\ntotal {total}\npending {}\n", list.join(" ")))
}

/// Reads the pending word indexes, checking the file belongs to this exact scan.
pub fn read(path: &str, plan: &Plan) -> Result<Vec<usize>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read resume file '{path}': {e}"))?;
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(format!("'{path}' is not a fuzztally resume file"));
    }
    let mut field = |name: &str| -> Result<String, String> {
        lines
            .next()
            .and_then(|l| l.strip_prefix(name))
            .and_then(|l| l.strip_prefix(' ').or(Some(l)))
            .map(str::to_string)
            .ok_or_else(|| format!("resume file '{path}' is damaged (no '{name}' line)"))
    };
    let id = field("plan")?;
    let total = field("total")?;
    let pending = field("pending")?;
    if id != plan_id(plan) || total != plan.total.to_string() {
        return Err(format!(
            "resume file '{path}' belongs to a different scan: use the same URL, headers, body, mode and wordlists"
        ));
    }
    let mut out = Vec::new();
    for p in pending.split_whitespace() {
        let n: usize = p.parse().map_err(|_| format!("resume file '{path}' is damaged ('{p}')"))?;
        if n >= plan.total {
            return Err(format!("resume file '{path}' is damaged (index {n} out of range)"));
        }
        out.push(n);
    }
    Ok(out)
}
