//! Instagram's messaging rules that can be checked locally.

use chrono::{DateTime, Duration, Utc};

/// Instagram allows free form replies for 24 hours after the person's last message.
pub const RESPONSE_WINDOW_HOURS: i64 = 24;

/// Instagram direct message text limit.
pub const MAX_TEXT_CHARS: usize = 1000;

/// The response window as a duration.
pub fn response_window() -> Duration {
    Duration::hours(RESPONSE_WINDOW_HOURS)
}

/// True when a free form reply is still allowed.
pub fn within_response_window(last_inbound_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(last_inbound_at) < response_window()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn the_window_is_24_hours() {
        let start = Utc.with_ymd_and_hms(2026, 12, 23, 8, 0, 0).unwrap();
        assert!(within_response_window(start, start + Duration::hours(23)));
        assert!(!within_response_window(start, start + Duration::hours(25)));
    }

    #[test]
    fn text_limit_is_1000() {
        assert_eq!(MAX_TEXT_CHARS, 1000);
    }
}
