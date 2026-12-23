//! Telegram limits worth enforcing locally.

/// Bot API text limit.
pub const MAX_TEXT_CHARS: usize = 4096;

/// Bot API allows about 30 messages per second overall.
pub const MESSAGES_PER_SECOND: u32 = 30;

/// One message per second per chat is the practical Bot API limit.
pub const PER_CHAT_INTERVAL_MS: u64 = 1000;

/// Twenty messages per minute in a group, per the Bot API documentation.
pub const GROUP_MESSAGES_PER_MINUTE: u32 = 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_the_documented_ones() {
        assert_eq!(MAX_TEXT_CHARS, 4096);
        assert_eq!(MESSAGES_PER_SECOND, 30);
        assert_eq!(PER_CHAT_INTERVAL_MS, 1000);
    }
}
