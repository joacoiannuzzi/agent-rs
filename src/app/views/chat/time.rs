//! Message timestamps, in local time.

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};

/// A Unix time as "Today 14:32", "Yesterday 09:05", "Mar 3, 14:32", or
/// "Mar 3, 2024, 14:32" outside this year. Empty for 0 (no timestamp).
pub fn short(unix: u64) -> String {
    local(unix).map_or_else(String::new, |time| {
        describe(time, Local::now().date_naive())
    })
}

/// A Unix time in full, for a tooltip: "Tuesday, March 3, 2026 at 14:32".
pub fn long(unix: u64) -> String {
    local(unix).map_or_else(String::new, |time| {
        time.format("%A, %B %-d, %Y at %H:%M").to_string()
    })
}

fn local(unix: u64) -> Option<NaiveDateTime> {
    if unix == 0 {
        return None;
    }
    let time = Local.timestamp_opt(i64::try_from(unix).ok()?, 0).single()?;
    Some(time.naive_local())
}

/// `time` relative to `today`.
fn describe(time: NaiveDateTime, today: NaiveDate) -> String {
    let date = time.date();
    let clock = time.format("%H:%M");
    if date == today {
        format!("Today {clock}")
    } else if today.pred_opt() == Some(date) {
        format!("Yesterday {clock}")
    } else if date.year() == today.year() {
        format!("{}, {clock}", time.format("%b %-d"))
    } else {
        format!("{}, {clock}", time.format("%b %-d, %Y"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
    }

    #[test]
    fn describes_times_relative_to_today() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        assert_eq!(describe(at(2026, 3, 10, 14, 32), today), "Today 14:32");
        assert_eq!(describe(at(2026, 3, 9, 9, 5), today), "Yesterday 09:05");
        assert_eq!(describe(at(2026, 3, 3, 14, 32), today), "Mar 3, 14:32");
        assert_eq!(
            describe(at(2025, 12, 31, 23, 59), today),
            "Dec 31, 2025, 23:59"
        );
        // Yesterday across a year boundary.
        let new_year = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert_eq!(
            describe(at(2025, 12, 31, 8, 0), new_year),
            "Yesterday 08:00"
        );
    }

    #[test]
    fn missing_timestamps_are_blank() {
        assert_eq!(short(0), "");
        assert_eq!(long(0), "");
        assert!(!short(1_700_000_000).is_empty());
        assert!(long(1_700_000_000).contains("2023"));
    }
}
