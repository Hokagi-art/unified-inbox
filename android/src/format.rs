//! Small formatting helpers shared by the view models.

use chrono::{DateTime, Local, Utc};

/// A short time for a thread row: the clock time for today, the date before that.
pub fn short_time(when: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let local = when.with_timezone(&Local);
    let today = now.with_timezone(&Local).date_naive();
    if local.date_naive() == today {
        local.format("%H:%M").to_string()
    } else {
        local.format("%d %b").to_string()
    }
}

/// A timestamp for a message bubble.
pub fn message_time(when: DateTime<Utc>) -> String {
    when.with_timezone(&Local).format("%H:%M").to_string()
}

/// The letter shown in an avatar.
/// Two letters for a channel, used where the platform badge is turned off.
///
/// Never shown beside the badge: the spec says the mark and the code are alternatives, so the
/// screen picks one and this is the fallback.
pub fn channel_code(channel: &str) -> String {
    match channel {
        "whatsapp" => "WA",
        "messenger" => "MS",
        "instagram" => "IG",
        "tiktok" => "TT",
        "telegram" => "TG",
        _ => "",
    }
    .to_owned()
}

pub fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned())
}

/// A one line preview, cut at a character boundary.
pub fn preview(text: Option<&str>) -> String {
    let Some(text) = text else {
        return String::new();
    };
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= 80 {
        flat
    } else {
        let cut: String = flat.chars().take(79).collect();
        format!("{cut}…")
    }
}

/// A byte count for the storage line in settings.
pub fn bytes(count: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{count} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn initials_and_previews_are_safe_on_unicode() {
        assert_eq!(initial("ahmed"), "A");
        assert_eq!(initial(""), "?");
        assert_eq!(preview(Some("  hello   world ")), "hello world");
        assert!(preview(None).is_empty());
        let long = "م".repeat(120);
        assert!(preview(Some(&long)).chars().count() <= 80);
    }

    #[test]
    fn bytes_use_readable_units() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(2048), "2.0 KB");
    }

    #[test]
    fn times_are_formatted_without_panicking() {
        let when = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
        assert!(!message_time(when).is_empty());
        assert!(!short_time(when, when).is_empty());
    }
}
