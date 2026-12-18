//! Human-readable text for file size and modification date.

use rune::LocalTime;

/// Finder-style size text, decimal units (1 KB = 1000 bytes).
pub fn size(bytes: u64) -> String {
    if bytes == 0 {
        return "Zero bytes".to_string();
    }
    if bytes == 1 {
        return "1 byte".to_string();
    }
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }

    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    // If rounding would show 1000 of this unit, step up instead.
    if value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }

    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        let text = format!("{value:.1}");
        let text = text.strip_suffix(".0").unwrap_or(&text);
        format!("{text} {}", UNITS[unit])
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn day_number(t: &LocalTime) -> i64 {
    days_from_civil(t.year as i64, t.month as i64, t.day as i64)
}

/// The local day a listing was loaded on, captured once per load so `date` can tell "Today"
/// and "Yesterday" apart without reading the clock or the time zone per row.
#[derive(Clone, Copy, Debug)]
pub struct Today {
    now_secs: i64,
}

impl Today {
    pub fn now() -> Today {
        Today::at(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        )
    }

    pub fn at(now_secs: i64) -> Today {
        Today { now_secs }
    }
}

/// Local modification date text: "Today at 14:05", "Yesterday at 09:12",
/// or "17 Dec 2026 at 14:05". Zero means unknown ("--").
pub fn date(unix_secs: i64, today: &Today) -> String {
    if unix_secs == 0 {
        return "--".to_string();
    }
    date_between(
        LocalTime::at(unix_secs * 1000),
        LocalTime::at(today.now_secs * 1000),
    )
}

fn date_between(then: LocalTime, now: LocalTime) -> String {
    let (hour, minute) = (then.hour, then.minute);
    match day_number(&now) - day_number(&then) {
        0 => format!("Today at {hour:02}:{minute:02}"),
        1 => format!("Yesterday at {hour:02}:{minute:02}"),
        _ => {
            let month = MONTHS[then.month as usize - 1];
            format!(
                "{} {month} {} at {hour:02}:{minute:02}",
                then.day, then.year
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_boundaries() {
        assert_eq!(size(0), "Zero bytes");
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(2), "2 bytes");
        assert_eq!(size(512), "512 bytes");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1000), "1 KB");
        assert_eq!(size(1500), "1.5 KB");
        assert_eq!(size(12_300), "12.3 KB");
        assert_eq!(size(100_000), "100 KB");
        assert_eq!(size(999_600), "1 MB");
        assert_eq!(size(1_000_000), "1 MB");
        assert_eq!(size(12_300_000), "12.3 MB");
        assert_eq!(size(234_000_000), "234 MB");
        assert_eq!(size(1_000_000_000), "1 GB");
        assert_eq!(size(1_234_567_890), "1.2 GB");
        assert_eq!(size(4_100_000_000), "4.1 GB");
        assert_eq!(size(1_000_000_000_000), "1 TB");
        assert_eq!(size(1_500_000_000_000), "1.5 TB");
        assert_eq!(size(234_000_000_000_000), "234 TB");
    }

    #[test]
    fn date_today_yesterday_older() {
        let utc = |secs: i64| LocalTime::at_offset(secs * 1000, 0);
        let date = |then: i64, now: i64| date_between(utc(then), utc(now));

        // now = 2025-03-07 14:30:00 UTC
        let now = 1_741_357_800;
        assert_eq!(super::date(0, &Today::at(now)), "--");
        assert_eq!(date(1_741_357_800, now), "Today at 14:30"); // 7 Mar 14:30
        assert_eq!(date(1_741_338_300, now), "Today at 09:05"); // 7 Mar 09:05
        assert_eq!(date(1_741_305_540, now), "Yesterday at 23:59"); // 6 Mar 23:59
        assert_eq!(date(1_741_219_200, now), "Yesterday at 00:00"); // 6 Mar 00:00
        assert_eq!(date(1_741_161_600, now), "5 Mar 2025 at 08:00"); // 5 Mar 08:00
        assert_eq!(date(1_741_392_060, now), "8 Mar 2025 at 00:01"); // future

        // now = 2025-03-09 14:30:00 UTC: 7 Mar is older, single-digit day and hour.
        let later = 1_741_530_600;
        assert_eq!(date(1_741_338_300, later), "7 Mar 2025 at 09:05");
    }
}
