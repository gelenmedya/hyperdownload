//! A connection pays both buckets together so a slow job cannot reserve the whole link.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Bucket {
    rate: u32,
    credit: f64,
}

impl Bucket {
    fn refill(&mut self, elapsed: Duration) {
        let rate = f64::from(self.rate);
        // A connection coming back from a stall may burst for at most a tenth of a second.
        self.credit = (self.credit + rate * elapsed.as_secs_f64()).min((rate / 10.).max(1.));
    }

    fn available(&self) -> usize {
        if self.rate == 0 { usize::MAX } else { self.credit as usize }
    }

    fn spend(&mut self, bytes: usize) {
        if self.rate != 0 { self.credit -= bytes as f64; }
    }
}

struct Timed {
    bucket: Bucket,
    last: Instant,
}

impl Timed {
    fn refill(&mut self) {
        let now = Instant::now();
        self.bucket.refill(now.duration_since(self.last));
        self.last = now;
    }
}

/// Bytes per second, with zero meaning unlimited. Clones draw from the same balance.
#[derive(Clone)]
pub struct Limit(Arc<Mutex<Timed>>);

impl Limit {
    pub fn new(rate: u32) -> Self {
        Self(Arc::new(Mutex::new(Timed { bucket: Bucket { rate, credit: 0. }, last: Instant::now() })))
    }

    pub fn set(&self, rate: u32) {
        let mut state = self.0.lock().unwrap();
        if state.bucket.rate != rate {
            state.bucket = Bucket { rate, credit: 0. };
            state.last = Instant::now();
        }
    }

    pub fn rate(&self) -> u32 {
        self.0.lock().unwrap().bucket.rate
    }

    pub(crate) fn charge(&self, job: &Self, mut bytes: usize, stopped: impl Fn() -> bool) -> bool {
        while bytes > 0 {
            if stopped() { return false; }
            {
                let mut global = self.0.lock().unwrap();
                let mut own = job.0.lock().unwrap();
                global.refill();
                own.refill();
                let n = bytes.min(global.bucket.available()).min(own.bucket.available());
                global.bucket.spend(n);
                own.bucket.spend(n);
                bytes -= n;
            }
            // Never hold a bucket or the piece book while waiting. Recheck live changes and pause.
            if bytes > 0 { std::thread::sleep(Duration::from_millis(10)); }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_is_fractional_bounded_and_starts_empty() {
        let mut b = Bucket { rate: 250, credit: 0. };
        assert_eq!(b.available(), 0);
        b.refill(Duration::from_millis(10));
        assert_eq!(b.available(), 2);
        b.spend(2);
        b.refill(Duration::from_millis(10));
        assert_eq!(b.available(), 3);
        b.refill(Duration::from_secs(20));
        assert_eq!(b.available(), 25);
        assert_eq!(Bucket::default().available(), usize::MAX);
    }
}
