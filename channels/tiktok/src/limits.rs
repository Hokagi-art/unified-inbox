//! TikTok's outbound cap, encoded so the app can refuse before the provider does.

use unified_core::channel::OutboundWindow;
use unified_core::quota::OutboundQuota;

/// Messages allowed per conversation per window.
pub const OUTBOUND_MESSAGES_PER_WINDOW: u32 = 10;

/// Window length in hours.
pub const OUTBOUND_WINDOW_HOURS: u32 = 48;

/// Longest text body. Verify against current TikTok documentation; the limit is enforced by
/// the provider and this constant only keeps the composer honest.
pub const MAX_TEXT_CHARS: usize = 1000;

/// The window as the core type.
pub fn outbound_window() -> OutboundWindow {
    OutboundWindow {
        max_messages: OUTBOUND_MESSAGES_PER_WINDOW,
        window_hours: OUTBOUND_WINDOW_HOURS,
    }
}

/// A fresh quota for one conversation.
pub fn quota_for_conversation() -> OutboundQuota {
    OutboundQuota::from_window(outbound_window())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_matches_the_documented_limit() {
        let window = outbound_window();
        assert_eq!(window.max_messages, 10);
        assert_eq!(window.window_hours, 48);
    }

    #[test]
    fn a_fresh_quota_allows_ten() {
        let mut quota = quota_for_conversation();
        assert_eq!(quota.remaining(chrono::Utc::now()), 10);
    }
}
