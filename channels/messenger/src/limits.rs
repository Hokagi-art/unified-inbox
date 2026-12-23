//! Messenger's messaging policy, as far as it can be checked locally.

use chrono::{DateTime, Duration, Utc};

/// Standard messaging window: 24 hours after the person's last message.
pub const STANDARD_MESSAGING_WINDOW_HOURS: i64 = 24;

/// Messenger rejects text longer than this.
pub const MAX_TEXT_CHARS: usize = 2000;

/// Message tags Meta documents for sending outside the standard window.
///
/// Tags are approved per use case during app review; an unapproved tag fails at send time.
pub const MESSAGE_TAGS: &[&str] = &[
    "CONFIRMED_EVENT_UPDATE",
    "POST_PURCHASE_UPDATE",
    "ACCOUNT_UPDATE",
    "HUMAN_AGENT",
];

/// The standard window as a duration.
pub fn standard_window() -> Duration {
    Duration::hours(STANDARD_MESSAGING_WINDOW_HOURS)
}

/// True when a free form reply is still allowed.
pub fn within_standard_window(last_inbound_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(last_inbound_at) < standard_window()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn the_window_is_24_hours() {
        let start = Utc.with_ymd_and_hms(2026, 12, 23, 8, 0, 0).unwrap();
        assert!(within_standard_window(start, start + Duration::hours(23)));
        assert!(!within_standard_window(start, start + Duration::hours(24)));
    }

    #[test]
    fn tags_are_the_documented_ones() {
        assert!(MESSAGE_TAGS.contains(&"HUMAN_AGENT"));
        assert_eq!(MAX_TEXT_CHARS, 2000);
    }
}
