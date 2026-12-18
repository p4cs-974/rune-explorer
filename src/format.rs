//! Human-readable text for file size and modification date.

use rune::LocalTime;

// libc 0.2 does not expose tzset on Unix; POSIX <time.h> declares it in the linked C library.
unsafe extern "C" {
    fn tzset();
}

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

struct DateParts {
    day_number: i64,
    hour: u32,
    minute: u32,
    /// 0-based (Jan = 0).
    month: usize,
    month_day: u32,
    year: i32,
}

impl DateParts {
    fn from_local_time(t: LocalTime) -> DateParts {
        DateParts {
            day_number: day_number(&t),
            hour: t.hour,
            minute: t.minute,
            month: t.month as usize - 1,
            month_day: t.day,
            year: t.year,
        }
    }
}

/// Local calendar fields for a Unix timestamp, straight from `localtime_r` (DST rules are
/// per timestamp). Unlike `rune::LocalTime::at` this does not read TZ, stat
/// `/etc/localtime`, or take rune's shared lock, so it is cheap enough per visible row.
fn local_parts(unix_secs: i64) -> Option<DateParts> {
    let secs = libc::time_t::try_from(unix_secs).ok()?;
    // SAFETY: `libc::tm` is a plain C struct whose all-zero bytes are valid, and
    // `localtime_r` only reads `secs` and writes into `tm`, both of which outlive the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `secs` and `tm` are valid for the call; localtime_r writes only through `tm`.
    let converted = unsafe { libc::localtime_r(&secs, &mut tm) };
    if converted.is_null() {
        return None;
    }
    Some(DateParts {
        day_number: days_from_civil(
            i64::from(tm.tm_year) + 1900,
            i64::from(tm.tm_mon) + 1,
            i64::from(tm.tm_mday),
        ),
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        month: tm.tm_mon as usize,
        month_day: tm.tm_mday as u32,
        year: tm.tm_year + 1900,
    })
}

fn parts(unix_secs: i64) -> DateParts {
    local_parts(unix_secs).unwrap_or_else(|| {
        // Match rune's UTC fallback when the OS cannot convert an instant.
        DateParts::from_local_time(LocalTime::at_offset(unix_secs.saturating_mul(1000), 0))
    })
}

/// The local day a listing was loaded on, captured once per load so `date` can tell "Today"
/// and "Yesterday" apart without reading the clock or the time zone per row.
#[derive(Clone, Copy, Debug)]
pub struct Today {
    day_number: i64,
}

impl Today {
    pub fn now() -> Today {
        // SAFETY: `tzset` takes no arguments, returns nothing, and refreshes libc's time
        // zone state from TZ / /etc/localtime; libc protects its own timezone state.
        unsafe { tzset() };
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Today::at(now_secs)
    }

    pub fn at(now_secs: i64) -> Today {
        Today {
            day_number: parts(now_secs).day_number,
        }
    }
}

/// Local modification date text: "Today at 14:05", "Yesterday at 09:12",
/// or "17 Dec 2026 at 14:05". Zero means unknown ("--").
pub fn date(unix_secs: i64, today: &Today) -> String {
    if unix_secs == 0 {
        return "--".to_string();
    }
    format_parts(parts(unix_secs), today.day_number)
}

fn format_parts(then: DateParts, today_day: i64) -> String {
    let (hour, minute) = (then.hour, then.minute);
    match today_day - then.day_number {
        0 => format!("Today at {hour:02}:{minute:02}"),
        1 => format!("Yesterday at {hour:02}:{minute:02}"),
        _ => {
            let month = MONTHS[then.month];
            format!(
                "{} {month} {} at {hour:02}:{minute:02}",
                then.month_day, then.year
            )
        }
    }
}

/// The original `LocalTime`-based formatter, kept as the reference for tests and the bench.
#[cfg(test)]
fn date_between(then: LocalTime, now: LocalTime) -> String {
    format_parts(DateParts::from_local_time(then), day_number(&now))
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

    #[test]
    fn date_matches_local_time_based_formatting() {
        let old = |then: i64, now: i64| {
            date_between(LocalTime::at(then * 1000), LocalTime::at(now * 1000))
        };
        let day = |y: i64, m: i64, d: i64| days_from_civil(y, m, d) * 86_400;
        let anchors = [
            day(2023, 1, 1),
            day(2024, 3, 10) + 12 * 3600,
            day(2025, 6, 15) + 12 * 3600,
            day(2026, 12, 18) + 12 * 3600,
        ];
        for now in anchors {
            let today = Today::at(now);
            // Hourly over more than a year around each anchor hits every DST shift and
            // year boundary in the machine's local zone.
            for hours in -24 * 400i64..=48 {
                let then = now + hours * 3600;
                assert_eq!(
                    date(then, &today),
                    old(then, now),
                    "timestamp {then} relative to {now}"
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_date_rows() {
        use std::hint::black_box;
        use std::time::Instant;

        let rows = 100_000u32;
        let now = 1_767_000_000i64;
        let stamps: Vec<i64> = (0..rows)
            .map(|i| {
                let spread = (u64::from(i) * 2_654_435_761) % (800 * 86_400);
                now - 400 * 86_400 + spread as i64
            })
            .collect();

        let started = Instant::now();
        let mut old_chars = 0usize;
        for &ts in &stamps {
            let text = date_between(LocalTime::at(ts * 1000), LocalTime::at(now * 1000));
            old_chars += black_box(text).len();
        }
        let old_ms = started.elapsed().as_secs_f64() * 1000.0;

        let today = Today::at(now);
        let started = Instant::now();
        let mut new_chars = 0usize;
        for &ts in &stamps {
            let text = date(ts, &today);
            new_chars += black_box(text).len();
        }
        let new_ms = started.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(old_chars, new_chars);
        println!("bench_date_rows: old {old_ms:.1} ms, new {new_ms:.1} ms for {rows} rows");
    }
}
