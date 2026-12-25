use super::native::{FULL_FRAME, SAFE_FRAME};
use rand::{rngs::OsRng, RngCore};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const FRESH: Duration = Duration::from_millis(2100);
const FULL_SIZE_FRESH: Duration = Duration::from_millis(6500);

#[derive(Default)]
pub(super) struct Sample {
    outstanding: VecDeque<([u8; 8], Instant)>,
    last: Option<Instant>,
    rtt_ms: u32,
    consecutive: u8,
}

impl Sample {
    pub fn request(&mut self, now: Instant) -> [u8; 8] {
        let mut nonce = [0; 8];
        OsRng.fill_bytes(&mut nonce);
        if self.outstanding.len() >= 4 {
            self.outstanding.pop_front();
        }
        self.outstanding.push_back((nonce, now));
        nonce
    }

    pub fn reply(&mut self, nonce: &[u8], now: Instant) {
        let Some(pos) = self.outstanding.iter().position(|(key, _)| key == nonce) else {
            return;
        };
        let start = self.outstanding[pos].1;
        self.outstanding.drain(..=pos);
        self.rtt_ms = now
            .duration_since(start)
            .as_micros()
            .div_ceil(1000)
            .min(u32::MAX as u128) as u32;
        self.consecutive = if self.fresh(now, FRESH) { 2 } else { 1 };
        self.last = Some(now);
    }

    fn fresh(&self, now: Instant, age: Duration) -> bool {
        self.last.is_some_and(|last| now.duration_since(last) < age)
    }
}

#[derive(Default)]
pub(super) struct Samples {
    pub tcp: Sample,
    pub udp: Sample,
    large: Sample,
    next_large: u8,
}

impl Samples {
    pub fn direct(&self, now: Instant, size: usize) -> bool {
        self.udp.consecutive >= 2
            && self.udp.fresh(now, FRESH)
            && (size <= SAFE_FRAME || size <= FULL_FRAME && self.large.fresh(now, FULL_SIZE_FRESH))
    }

    pub fn status(&self, now: Instant, host_link: bool) -> (&'static str, Option<u32>) {
        if self.direct(now, 0) {
            ("direct", Some(self.udp.rtt_ms))
        } else {
            (
                if host_link { "tcp" } else { "relay" },
                self.tcp.fresh(now, FRESH).then_some(self.tcp.rtt_ms),
            )
        }
    }

    pub fn direct_reply(&mut self, probe: &[u8], now: Instant) {
        let sample = if probe.len() == FULL_FRAME {
            &mut self.large
        } else {
            &mut self.udp
        };
        sample.reply(&probe[1..9], now);
    }

    // Probe once every eight 650 ms ticks. Small datagrams can succeed while
    // full-sized Ethernet frames exceed the available path MTU.
    pub fn large_request(&mut self, now: Instant) -> Option<[u8; 8]> {
        if self.next_large > 0 {
            self.next_large -= 1;
            return None;
        }
        self.next_large = 7;
        Some(self.large.request(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probing_detects_mtu_black_holes_and_recovers() {
        let mut samples = Samples::default();
        let now = Instant::now();
        let first = samples.udp.request(now);
        samples.udp.reply(&first, now);
        samples.udp.reply(&first, now);
        assert!(!samples.direct(now, 200));
        let second = samples.udp.request(now);
        samples.udp.reply(&second, now);
        assert!(samples.direct(now, SAFE_FRAME));
        assert!(!samples.direct(now, FULL_FRAME));
        let big = samples.large_request(now).unwrap();
        samples.large.reply(&big, now);
        assert!(samples.direct(now, FULL_FRAME));
        assert!(!samples.direct(now, FULL_FRAME + 1));
        let later = now + FRESH;
        assert_eq!(samples.status(later, false), ("relay", None));
        assert_eq!(samples.status(later, true), ("tcp", None));
        let later = now + FULL_SIZE_FRESH;
        for _ in 0..2 {
            let nonce = samples.udp.request(later);
            samples.udp.reply(&nonce, later);
        }
        assert!(samples.direct(later, SAFE_FRAME));
        assert!(!samples.direct(later, FULL_FRAME));
        for _ in 0..7 {
            assert!(samples.large_request(later).is_none());
        }
        assert!(samples.large_request(later).is_some());
    }
}
