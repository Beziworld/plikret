//! Bandwidth limits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::hub::lock;

/// Unused bandwidth that may be spent later at once.
const BURST: Duration = Duration::from_millis(200);

/// Paces data to a number of bytes per second; zero means no limit.
#[derive(Default)]
pub struct Limiter {
    rate: AtomicU64,
    next: Mutex<Option<Instant>>,
}

impl Limiter {
    pub fn set_kib(&self, kib: u32) {
        self.rate.store(u64::from(kib) * 1024, Ordering::Relaxed);
    }

    pub async fn take(&self, bytes: usize) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let until = {
            let now = Instant::now();
            let mut next = lock(&self.next);
            let start = next.unwrap_or(now).max(now.checked_sub(BURST).unwrap_or(now));
            let until = start + Duration::from_secs_f64(bytes as f64 / rate as f64);
            *next = Some(until);
            until
        };
        tokio::time::sleep_until(until.into()).await;
    }
}
