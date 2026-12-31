//! How the queue of transfers behaves: repeated attempts and speed limits.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Settings under which the values below are stored.
pub const RETRY: &str = "retry";
pub const LIMIT: &str = "limit-kib";
pub const HOURS: &str = "limit-hours";

const LONGEST_PAUSE: u64 = 300;
const DAY: u16 = 24 * 60;

/// Reaction to a broken connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Retry {
    /// Repeated attempts without any progress before a transfer fails.
    pub attempts: u32,
    /// Seconds before the first repeated attempt. Every next pause is four
    /// times longer.
    pub delay: u32,
    /// Minutes of further attempts while the server cannot be reached.
    pub wait: u32,
}

impl Default for Retry {
    fn default() -> Self {
        Self { attempts: 3, delay: 2, wait: 0 }
    }
}

impl Retry {
    /// Suits a window, where nobody waits for the result of a command.
    pub const PATIENT: Self = Self { attempts: 3, delay: 2, wait: 10 };
    /// Pause between attempts while waiting for the network.
    const PROBE: Duration = Duration::from_secs(30);

    pub fn validate(&self) -> Result<()> {
        if self.attempts > 100 || !(1..=300).contains(&self.delay) || self.wait > 7 * DAY as u32 {
            return Err(Error::invalid(msg!("flow.bad_retry")));
        }
        Ok(())
    }

    /// Pause before the next attempt, or `None` when the transfer failed.
    /// `failures` counts attempts without progress, the last one included.
    pub fn pause(&self, failures: u32, since: Duration) -> Option<Duration> {
        if failures <= self.attempts {
            let factor = 4_u64.saturating_pow(failures.saturating_sub(1));
            return Some(Duration::from_secs((u64::from(self.delay) * factor.min(LONGEST_PAUSE)).min(LONGEST_PAUSE)));
        }
        (since < Duration::from_secs(u64::from(self.wait) * 60)).then_some(Self::PROBE)
    }
}

/// Another speed limit in a part of the day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hours {
    pub enabled: bool,
    /// Minutes since midnight. The end may fall on the next day.
    pub from: u16,
    pub to: u16,
    /// Zero means no limit.
    pub kib: u32,
}

impl Hours {
    /// Limit valid at a minute of the day.
    pub fn limit(&self, usual: u32, minute: u16) -> u32 {
        let inside = if self.from <= self.to {
            (self.from..self.to).contains(&minute)
        } else {
            minute >= self.from || minute < self.to
        };
        if self.enabled && inside { self.kib } else { usual }
    }
}

/// Reads a time of the day such as `22:30` or `6`.
pub fn parse_time(text: &str) -> Result<u16> {
    let wrong = || Error::invalid(msg!("flow.bad_time", text));
    let (hour, minute) = text.trim().split_once(':').unwrap_or((text.trim(), "0"));
    let (hour, minute): (u16, u16) = (hour.parse().map_err(|_| wrong())?, minute.parse().map_err(|_| wrong())?);
    if hour > 23 || minute > 59 { Err(wrong()) } else { Ok(hour * 60 + minute) }
}

pub fn format_time(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_grow_and_then_wait_for_the_network() {
        let pauses = |r: Retry, minutes: u64| {
            (1..=6).map(|n| r.pause(n, Duration::from_secs(minutes * 60)).map(|d| d.as_secs())).collect::<Vec<_>>()
        };
        assert_eq!(pauses(Retry::default(), 0), [Some(2), Some(8), Some(32), None, None, None]);
        assert_eq!(pauses(Retry::PATIENT, 9), [Some(2), Some(8), Some(32), Some(30), Some(30), Some(30)]);
        assert_eq!(pauses(Retry::PATIENT, 10)[3], None);
        let long = Retry { attempts: 100, delay: 300, wait: 0 };
        assert_eq!(long.pause(100, Duration::ZERO), Some(Duration::from_secs(300)));
        assert!(Retry { delay: 0, ..long }.validate().is_err());
    }

    #[test]
    fn limit_covers_hours_around_midnight() {
        let night = Hours { enabled: true, from: 22 * 60, to: 6 * 60, kib: 0 };
        assert_eq!([21 * 60 + 59, 22 * 60, 0, 6 * 60 - 1, 6 * 60].map(|m| night.limit(500, m)), [500, 0, 0, 0, 500]);
        let day = Hours { enabled: true, from: 8 * 60, to: 16 * 60, kib: 100 };
        assert_eq!([7 * 60, 8 * 60, 16 * 60].map(|m| day.limit(0, m)), [0, 100, 0]);
        assert_eq!(Hours { enabled: false, ..day }.limit(7, 9 * 60), 7);
    }

    #[test]
    fn time_is_read_and_written() {
        assert_eq!((parse_time("6").unwrap(), parse_time(" 22:05 ").unwrap()), (360, 1325));
        assert!(["24", "1:60", "", "a:b", "-1"].iter().all(|t| parse_time(t).is_err()));
        assert_eq!(format_time(1325), "22:05");
    }
}
