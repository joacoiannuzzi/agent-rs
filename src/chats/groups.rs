//! Groups chats by when they were last used, for the sidebar.

use chrono::{DateTime, Datelike, Local, NaiveDate};

use super::Chat;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A sidebar section for chats last used around the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateGroup {
    Today,
    Yesterday,
    /// 2 to 7 days ago.
    Previous7Days,
    /// 8 to 30 days ago.
    Previous30Days,
    /// Earlier this year.
    Month {
        year: i32,
        month: u32,
    },
    /// An earlier year.
    Year(i32),
}

impl DateGroup {
    /// The group for a chat last used on `day`, seen on `today`.
    /// Days in the future (a clock that moved back) count as today.
    pub fn of(day: NaiveDate, today: NaiveDate) -> Self {
        match (today - day).num_days() {
            ..=0 => Self::Today,
            1 => Self::Yesterday,
            2..=7 => Self::Previous7Days,
            8..=30 => Self::Previous30Days,
            _ if day.year() == today.year() => Self::Month {
                year: day.year(),
                month: day.month(),
            },
            _ => Self::Year(day.year()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Today => "Today".into(),
            Self::Yesterday => "Yesterday".into(),
            Self::Previous7Days => "Previous 7 days".into(),
            Self::Previous30Days => "Previous 30 days".into(),
            Self::Month { year, month } => {
                let name = MONTHS.get(*month as usize - 1).unwrap_or(&"");
                format!("{name} {year}")
            }
            Self::Year(year) => year.to_string(),
        }
    }
}

/// Splits `chats` into date groups by `updated_at`, in the order the groups
/// first appear (newest first when `chats` is sorted newest first). `day_of`
/// turns a Unix timestamp into a calendar day.
pub fn group_by_date<'a>(
    chats: impl IntoIterator<Item = &'a Chat>,
    today: NaiveDate,
    day_of: impl Fn(u64) -> NaiveDate,
) -> Vec<(DateGroup, Vec<&'a Chat>)> {
    let mut groups: Vec<(DateGroup, Vec<&Chat>)> = Vec::new();
    for chat in chats {
        let group = DateGroup::of(day_of(chat.updated_at), today);
        match groups.iter_mut().find(|(g, _)| *g == group) {
            Some((_, members)) => members.push(chat),
            None => groups.push((group, vec![chat])),
        }
    }
    groups
}

/// The local calendar day of a Unix timestamp.
pub fn local_day(timestamp: u64) -> NaiveDate {
    let secs = i64::try_from(timestamp).unwrap_or(i64::MAX);
    DateTime::from_timestamp(secs, 0)
        .unwrap_or_default()
        .with_timezone(&Local)
        .date_naive()
}

/// Today's local calendar day.
pub fn local_today() -> NaiveDate {
    Local::now().date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::Chats;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn buckets_days() {
        let today = day(2026, 12, 3);
        let group = |d| DateGroup::of(d, today);
        assert_eq!(group(day(2026, 12, 4)), DateGroup::Today);
        assert_eq!(group(today), DateGroup::Today);
        assert_eq!(group(day(2026, 12, 2)), DateGroup::Yesterday);
        assert_eq!(group(day(2026, 12, 1)), DateGroup::Previous7Days);
        assert_eq!(group(day(2026, 11, 26)), DateGroup::Previous7Days);
        assert_eq!(group(day(2026, 11, 25)), DateGroup::Previous30Days);
        assert_eq!(group(day(2026, 11, 3)), DateGroup::Previous30Days);
        assert_eq!(
            group(day(2026, 11, 2)),
            DateGroup::Month {
                year: 2026,
                month: 11
            }
        );
        assert_eq!(
            group(day(2026, 3, 15)),
            DateGroup::Month {
                year: 2026,
                month: 3
            }
        );
        assert_eq!(group(day(2025, 12, 31)), DateGroup::Year(2025));
        // Early in the year, last December is still within 30 days.
        assert_eq!(
            DateGroup::of(day(2025, 12, 20), day(2026, 1, 2)),
            DateGroup::Previous30Days
        );
    }

    #[test]
    fn labels_groups() {
        assert_eq!(DateGroup::Today.label(), "Today");
        assert_eq!(DateGroup::Previous7Days.label(), "Previous 7 days");
        assert_eq!(
            DateGroup::Month {
                year: 2026,
                month: 3
            }
            .label(),
            "March 2026"
        );
        assert_eq!(DateGroup::Year(2024).label(), "2024");
    }

    #[test]
    fn groups_chats_in_order() {
        const DAY: u64 = 86_400;
        // Timestamps count whole days from 2026-01-01 (UTC), so days are easy to read.
        let jan1 = 1_767_225_600;
        let day_of = |ts: u64| day(2026, 1, 1) + chrono::Days::new((ts - jan1) / DAY);
        let today = day(2026, 3, 10);

        let (mut chats, _) = Chats::load(None);
        for (title, days) in [
            ("old", 5),
            ("week", 64),
            ("yesterday", 67),
            ("today-a", 68),
            ("today-b", 68),
        ] {
            let id = chats.create(title);
            chats.get_mut(&id).unwrap().updated_at = jan1 + days * DAY;
        }
        let groups = group_by_date(chats.iter(), today, day_of);
        let summary: Vec<(DateGroup, Vec<&str>)> = groups
            .iter()
            .map(|(g, cs)| (*g, cs.iter().map(|c| c.title.as_str()).collect()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (DateGroup::Today, vec!["today-b", "today-a"]),
                (DateGroup::Yesterday, vec!["yesterday"]),
                (DateGroup::Previous7Days, vec!["week"]),
                (
                    DateGroup::Month {
                        year: 2026,
                        month: 1
                    },
                    vec!["old"]
                ),
            ]
        );
        assert!(group_by_date(std::iter::empty(), today, day_of).is_empty());
    }
}
