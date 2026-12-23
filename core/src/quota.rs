//! Rolling window outbound budgets.
//!
//! TikTok caps outbound messages per conversation (10 in 48 hours at the time of writing).
//! The provider enforces it, but a UI that lets you type an eleventh message and then fails
//! is a bad experience, so the app enforces the same budget locally first.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};

use crate::channel::OutboundWindow;
use crate::error::{Error, Result};

/// A rolling window budget for one conversation.
#[derive(Clone, Debug)]
pub struct OutboundQuota {
    max: u32,
    window: Duration,
    sent: VecDeque<DateTime<Utc>>,
}

impl OutboundQuota {
    /// Build a budget of `max` messages per `window_hours`.
    pub fn new(max: u32, window_hours: u32) -> Self {
        Self {
            max,
            window: Duration::hours(i64::from(window_hours.max(1))),
            sent: VecDeque::new(),
        }
    }

    /// Build a budget from a channel's declared window.
    pub fn from_window(window: OutboundWindow) -> Self {
        Self::new(window.max_messages, window.window_hours)
    }

    /// How many sends fit in the window.
    pub fn max(&self) -> u32 {
        self.max
    }

    /// Drop entries that fell out of the window.
    fn prune(&mut self, now: DateTime<Utc>) {
        let cutoff = now - self.window;
        while let Some(oldest) = self.sent.front() {
            if *oldest <= cutoff {
                self.sent.pop_front();
            } else {
                break;
            }
        }
    }

    /// Sends left in the current window.
    pub fn remaining(&mut self, now: DateTime<Utc>) -> u32 {
        self.prune(now);
        self.max.saturating_sub(self.sent.len() as u32)
    }

    /// Record a send, or refuse when the window is full.
    pub fn try_acquire(&mut self, now: DateTime<Utc>) -> Result<()> {
        self.prune(now);
        if self.sent.len() as u32 >= self.max {
            return Err(Error::Quota {
                max: self.max,
                window_hours: self.window.num_hours().max(1) as u32,
            });
        }
        self.sent.push_back(now);
        Ok(())
    }

    /// When the next send becomes possible, if the window is full.
    pub fn next_available(&mut self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.prune(now);
        if (self.sent.len() as u32) < self.max {
            return None;
        }
        self.sent.front().map(|oldest| *oldest + self.window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32) -> DateTime<Utc> {
        // Tests use hours past 23, so offset from midnight rather than building an invalid
        // wall-clock hour.
        Utc.with_ymd_and_hms(2026, 12, 23, 0, 0, 0).unwrap() + Duration::hours(i64::from(hour))
    }

    #[test]
    fn tiktok_style_window_allows_ten_then_refuses() {
        let mut quota = OutboundQuota::new(10, 48);
        for hour in 0..10 {
            quota.try_acquire(at(hour)).unwrap();
        }
        assert_eq!(quota.remaining(at(10)), 0);
        assert!(matches!(
            quota.try_acquire(at(10)),
            Err(Error::Quota { max: 10, .. })
        ));
        assert_eq!(quota.next_available(at(10)), Some(at(48)));
    }

    #[test]
    fn window_slides() {
        let mut quota = OutboundQuota::new(2, 48);
        quota.try_acquire(at(0)).unwrap();
        quota.try_acquire(at(1)).unwrap();
        assert!(quota.try_acquire(at(2)).is_err());
        assert_eq!(quota.remaining(at(48)), 1);
        quota.try_acquire(at(48)).unwrap();
        // At hour 49 the send from hour 1 has also aged out (49 - 48 = 1), so exactly one
        // slot is free again; the send from hour 48 stays in the window.
        assert_eq!(quota.remaining(at(49)), 1);
    }
}
