//! Small formatting helpers shared by the view models.

use chrono::{DateTime, Datelike, Local, Timelike, Utc};

/// A short time for a thread row: the clock time for today, the date before that.
pub fn short_time(when: DateTime<Utc>, now: DateTime<Utc>) -> String {
    short_time_in(when, now, false, false)
}

/// The clock on its own, in the interface's own words.
///
/// Twelve-hour time carries a day marker and twenty-four-hour time does not, and the marker is a
/// word, not a symbol: "ص" and "م" in Arabic, "AM" and "PM" in English. Digits stay Latin in both,
/// because that is what the rest of the app shows and what the keypad produces.
pub fn clock(when: DateTime<Local>, arabic: bool, hour12: bool) -> String {
    if !hour12 {
        return when.format("%H:%M").to_string();
    }
    let hour24 = when.hour();
    let suffix = if hour24 < 12 {
        if arabic { "ص" } else { "AM" }
    } else if arabic {
        "م"
    } else {
        "PM"
    };
    let hour = match hour24 % 12 {
        0 => 12,
        other => other,
    };
    format!("{hour}:{:02} {suffix}", when.minute())
}

/// The list's timestamp, in the interface language.
///
/// Four bands, and every word in them comes from here rather than from a date formatter's
/// locale: today shows the clock, yesterday says "yesterday", the rest of the last week shows the
/// day's name, and anything older shows the day and the month by name. A date formatter would
/// give English month names inside an Arabic interface, which is exactly what went wrong.
pub fn short_time_in(when: DateTime<Utc>, now: DateTime<Utc>, arabic: bool, hour12: bool) -> String {
    let local = when.with_timezone(&Local);
    let today = now.with_timezone(&Local).date_naive();
    let day = local.date_naive();
    let days = (today - day).num_days();
    match days {
        0 => clock(local, arabic, hour12),
        1 => {
            if arabic {
                "أمس".to_owned()
            } else {
                "Yesterday".to_owned()
            }
        }
        2..=6 => {
            let index = local.weekday().num_days_from_monday() as usize;
            if arabic {
                const AR: [&str; 7] = [
                    "الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت", "الأحد",
                ];
                AR[index].to_owned()
            } else {
                const EN: [&str; 7] = [
                    "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday",
                ];
                EN[index].to_owned()
            }
        }
        _ => {
            let month = local.month() as usize;
            let day_of_month = local.day();
            if arabic {
                const AR: [&str; 12] = [
                    "يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو", "يوليو", "أغسطس",
                    "سبتمبر", "أكتوبر", "نوفمبر", "ديسمبر",
                ];
                format!("{day_of_month} {}", AR[month - 1])
            } else {
                const EN: [&str; 12] = [
                    "January", "February", "March", "April", "May", "June", "July", "August",
                    "September", "October", "November", "December",
                ];
                format!("{day_of_month} {}", EN[month - 1])
            }
        }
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
