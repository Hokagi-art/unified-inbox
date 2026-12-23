//! Provider rules that can be checked locally.
//!
//! WhatsApp's customer service window is a policy, not a counter: a business may send free
//! form messages for 24 hours after the user's last message, and outside that window only
//! approved template messages are allowed. Getting this wrong shows up as a 470 error from
//! the Graph API, so the app checks first and offers a template instead.

use chrono::{DateTime, Duration, Utc};

use unified_core::domain::{Direction, Message};

/// Length of the customer service window.
pub const CUSTOMER_SERVICE_WINDOW_HOURS: i64 = 24;

/// Longest text body the Cloud API accepts.
pub const MAX_TEXT_CHARS: usize = 4096;

/// The window as a duration.
pub fn customer_service_window() -> Duration {
    Duration::hours(CUSTOMER_SERVICE_WINDOW_HOURS)
}

/// True when a free form reply is still allowed.
pub fn within_customer_service_window(last_inbound_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(last_inbound_at) < customer_service_window()
}

/// The newest inbound message time in a thread, if there is one.
pub fn last_inbound_at(messages: &[Message]) -> Option<DateTime<Utc>> {
    messages
        .iter()
        .filter(|message| message.direction == Direction::Inbound)
        .map(|message| message.sent_at)
        .max()
}

/// When the window closes, for the composer hint.
pub fn window_closes_at(last_inbound_at: DateTime<Utc>) -> DateTime<Utc> {
    last_inbound_at + customer_service_window()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use unified_core::domain::{AccountRef, ChannelId};
    use unified_core::ids::{AccountId, ConversationId};

    fn at(hour: u32) -> DateTime<Utc> {
        // Hours past 23 are used by the tests, so offset from midnight instead of building
        // an invalid wall-clock hour.
        Utc.with_ymd_and_hms(2026, 12, 23, 0, 0, 0).unwrap()
            + chrono::Duration::hours(i64::from(hour))
    }

    #[test]
    fn window_closes_after_24_hours() {
        assert!(within_customer_service_window(at(0), at(23)));
        assert!(!within_customer_service_window(at(0), at(24)));
        assert!(!within_customer_service_window(at(0), at(25)));
        assert_eq!(window_closes_at(at(0)), at(24));
    }

    #[test]
    fn newest_inbound_message_wins() {
        let account = AccountRef::new(ChannelId::WhatsApp, AccountId::new("acc"), "123");
        let inbound = |hour: u32| {
            Message::inbound(account.clone(), ConversationId::new("peer"), "peer").at(at(hour))
        };
        let outbound = |hour: u32| {
            Message::outbound(account.clone(), ConversationId::new("peer"), "peer").at(at(hour))
        };
        let messages = vec![inbound(1), inbound(5), outbound(9)];
        assert_eq!(last_inbound_at(&messages), Some(at(5)));
        assert_eq!(last_inbound_at(&[]), None);
    }
}
