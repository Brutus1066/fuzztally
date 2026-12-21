//! The pace of a scan.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A site may ask for more, but one page that is down for hours must not hold up all the
/// others. If it keeps refusing, the scan stops.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// Spaces requests out. Refusals double the gap and pause for Retry-After; every good
/// answer halves the gap again.
pub(super) struct Gate {
    state: Mutex<GateState>,
}

struct GateState {
    /// Never closer than this: 1 / --rate.
    min_gap: Duration,
    gap: Duration,
    next: Instant,
    pause_until: Instant,
    refused_streak: u32,
}

impl Gate {
    pub(super) fn new(rate: Option<f64>) -> Gate {
        let now = Instant::now();
        let min_gap = rate.filter(|r| *r > 0.0).map_or(Duration::ZERO, |r| Duration::from_secs_f64(1.0 / r));
        Gate { state: Mutex::new(GateState { min_gap, gap: Duration::ZERO, next: now, pause_until: now, refused_streak: 0 }) }
    }

    /// The moment this request may go. Slots are handed out one by one, each at least the
    /// gap after the one before, so the cap holds however many requests are in flight.
    pub(super) fn slot(&self) -> Instant {
        let mut s = self.state.lock().unwrap();
        let start = Instant::now().max(s.next).max(s.pause_until);
        s.next = start + s.gap.max(s.min_gap);
        start
    }

    pub(super) async fn wait(&self) {
        let slot = self.slot();
        // a slot that is already due is not waited for: even a zero wait goes through the
        // timer, which on some systems (Windows) wakes up only at its next tick
        if slot > Instant::now() {
            tokio::time::sleep_until(slot.into()).await;
        }
    }

    pub(super) fn ok(&self) {
        let mut s = self.state.lock().unwrap();
        s.gap /= 2;
        if s.gap < Duration::from_millis(1) {
            s.gap = Duration::ZERO;
        }
        s.refused_streak = 0;
    }

    /// Returns how many refusals came in a row.
    pub(super) fn refused(&self, retry_after: Option<Duration>) -> u32 {
        let mut s = self.state.lock().unwrap();
        s.gap = (s.gap * 2).max(Duration::from_millis(20)).min(Duration::from_secs(1));
        let pause = retry_after.unwrap_or(Duration::from_secs(1)).min(LONGEST_PAUSE);
        s.pause_until = s.pause_until.max(Instant::now() + pause);
        s.refused_streak += 1;
        s.refused_streak
    }

    pub(super) fn slow_down(&self) {
        let mut s = self.state.lock().unwrap();
        s.gap = (s.gap * 2).max(Duration::from_millis(100)).min(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_with_no_rate_never_waits_on_a_timer() {
        // On Windows even a sleep that is already due waits for the next timer tick, about
        // 15 ms, for every request. A runtime without timers fails the moment anything
        // sleeps, so a due slot must not.
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            let gate = Gate::new(None);
            for _ in 0..100 {
                gate.wait().await;
            }
        });
    }

    #[test]
    fn a_gate_with_a_rate_still_spaces_requests() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let took = rt.block_on(async {
            let gate = Gate::new(Some(100.0));
            let start = Instant::now();
            for _ in 0..11 {
                gate.wait().await;
            }
            start.elapsed()
        });
        // 11 requests at 100 a second: the last one goes 100 ms after the first
        assert!(took >= Duration::from_millis(95), "{took:?}");
    }

    #[tokio::test]
    async fn gate_backs_off_and_recovers() {
        let g = Gate::new(None);
        assert_eq!(g.refused(Some(Duration::ZERO)), 1);
        assert_eq!(g.refused(Some(Duration::ZERO)), 2);
        assert!(g.state.lock().unwrap().gap >= Duration::from_millis(40));
        for _ in 0..12 {
            g.ok();
        }
        let s = g.state.lock().unwrap();
        assert_eq!(s.gap, Duration::ZERO);
        assert_eq!(s.refused_streak, 0);
    }
}
