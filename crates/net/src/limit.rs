//! Bandwidth limits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike};
use plikret_core::flow::Hours;

use crate::hub::lock;

/// Unused bandwidth that may be spent later at once.
const BURST: Duration = Duration::from_millis(200);

/// Paces data to a number of bytes per second; zero means no limit.
#[derive(Default)]
pub struct Limiter {
    rate: AtomicU64,
    next: Mutex<Option<Instant>>,
    /// Usual limit together with the one for a part of the day.
    plan: Mutex<Option<(u32, Hours)>>,
}

impl Limiter {
    pub fn set_kib(&self, kib: u32) {
        self.rate.store(u64::from(kib) * 1024, Ordering::Relaxed);
    }

    /// Uses another limit in some hours. The current one follows the clock
    /// after [`Self::follow_clock`] is called.
    pub fn set_hours(&self, usual: u32, hours: Hours) {
        *lock(&self.plan) = Some((usual, hours));
        self.follow_clock();
    }

    pub fn follow_clock(&self) {
        if let Some((usual, hours)) = *lock(&self.plan) {
            let now = Local::now();
            self.set_kib(hours.limit(usual, (now.hour() * 60 + now.minute()) as u16));
        }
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
