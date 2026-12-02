//! Clocks. Each side counts microseconds on its own monotonic clock; the client estimates the
//! offset to the host's from pings, which turns the host's capture times into end-to-end latency.

use std::collections::VecDeque;
use std::time::Instant;

/// Microseconds since this clock was made (monotonic).
#[derive(Clone, Copy)]
pub struct MonoClock {
    epoch: Instant,
}

impl Default for MonoClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonoClock {
    pub fn new() -> MonoClock {
        MonoClock { epoch: Instant::now() }
    }

    pub fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64
    }

    pub fn us_at(&self, t: Instant) -> u64 {
        t.saturating_duration_since(self.epoch).as_micros() as u64
    }
}

/// The host's clock relative to ours, from ping round trips. The sample with the shortest
/// round trip among the recent ones wins: its halves are the most nearly equal.
#[derive(Default)]
pub struct ClockSync {
    samples: VecDeque<(u64, i64)>, // (round trip, host - client) in µs
    best: Option<(u64, i64)>,
    last_rtt: Option<u64>,
}

const WINDOW: usize = 32;

impl ClockSync {
    /// A pong: we sent at `sent_us` (our clock), the host stamped `host_us`, it arrived at `now_us`.
    pub fn update(&mut self, sent_us: u64, host_us: u64, now_us: u64) {
        if now_us < sent_us {
            return;
        }
        let rtt = now_us - sent_us;
        let offset = host_us as i64 - (sent_us + rtt / 2) as i64;
        self.last_rtt = Some(rtt);
        self.samples.push_back((rtt, offset));
        if self.samples.len() > WINDOW {
            self.samples.pop_front();
        }
        self.best = self.samples.iter().min_by_key(|s| s.0).copied();
    }

    /// Host clock minus ours.
    pub fn offset_us(&self) -> Option<i64> {
        self.best.map(|b| b.1)
    }

    pub fn rtt_us(&self) -> Option<u64> {
        self.last_rtt
    }

    pub fn min_rtt_us(&self) -> Option<u64> {
        self.best.map(|b| b.0)
    }

    /// A host time on our clock.
    pub fn to_local(&self, host_us: u64) -> Option<i64> {
        Some(host_us as i64 - self.offset_us()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_comes_from_the_fastest_round_trip() {
        let mut c = ClockSync::default();
        // Host clock = ours + 1_000_000. A slow, lopsided trip, then a quick even one.
        c.update(100, 1_000_100 + 9_000, 10_100);
        c.update(20_000, 1_020_000 + 500, 21_000);
        assert_eq!(c.offset_us(), Some(1_000_000));
        assert_eq!(c.min_rtt_us(), Some(1_000));
        assert_eq!(c.to_local(1_050_000), Some(50_000));
    }
}
