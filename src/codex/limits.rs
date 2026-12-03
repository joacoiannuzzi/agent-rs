//! The ChatGPT plan's usage limits: how much of the short (5-hour) and long
//! (weekly) windows is used, and when each resets.
//!
//! The backend reports them in response headers on every request, the same
//! ones the Codex CLI reads (`codex-rs/codex-api/src/rate_limits.rs`):
//! `x-codex-primary-used-percent`, `x-codex-primary-window-minutes` and
//! `x-codex-primary-reset-at` (Unix seconds), and the same with `secondary`.
//! When a window runs out, the request fails with a 429 whose body has a
//! `usage_limit_reached` error saying when it resets.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;
use serde_json::Value;

/// Called with the limits whenever a response reports them.
pub type LimitsObserver = Arc<dyn Fn(RateLimits) + Send + Sync>;

/// Minutes in the windows the plans use today.
const HOUR: u64 = 60;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

/// One usage window of the plan.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitWindow {
    /// How much of the window is used, 0 to 100.
    pub used_percent: f64,
    /// How long the window is, when the backend says.
    pub window_minutes: Option<u64>,
    /// When the window starts over, as Unix seconds.
    pub resets_at: Option<i64>,
}

impl LimitWindow {
    /// How much is used, 0 to 1.
    pub fn fraction(&self) -> f32 {
        (self.used_percent / 100.0).clamp(0.0, 1.0) as f32
    }

    /// The window started over since the backend last reported it, so the
    /// percentage is out of date.
    pub fn has_reset(&self, now: i64) -> bool {
        self.resets_at.is_some_and(|at| at <= now)
    }

    /// "resets in 2h 14m", or `None` when the reset time is unknown.
    pub fn resets_in(&self, now: i64) -> Option<String> {
        self.resets_at.map(|at| resets_in(at, now))
    }
}

/// The plan's limits from the latest response. Either window can be
/// missing: some plans have only one, and the backend leaves out windows
/// with nothing to say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RateLimits {
    /// The short window, 5 hours on current plans.
    pub primary: Option<LimitWindow>,
    /// The long window, a week on current plans.
    pub secondary: Option<LimitWindow>,
}

impl RateLimits {
    /// Reads the `x-codex-*` headers of a response; `None` when they say
    /// nothing. `now` (Unix seconds) turns a relative reset into a time.
    pub fn from_headers(headers: &HeaderMap, now: i64) -> Option<Self> {
        let limits = Self {
            primary: window(headers, "primary", now),
            secondary: window(headers, "secondary", now),
        };
        (limits.primary.is_some() || limits.secondary.is_some()).then_some(limits)
    }

    /// Each window with its name ("5-hour limit", "Weekly limit"), short
    /// window first.
    pub fn windows(&self) -> Vec<(String, &LimitWindow)> {
        [
            (&self.primary, "5-hour limit"),
            (&self.secondary, "Weekly limit"),
        ]
        .into_iter()
        .filter_map(|(window, fallback)| {
            let window = window.as_ref()?;
            Some((window_name(window.window_minutes, fallback), window))
        })
        .collect()
    }

    /// The fullest window that has not reset since it was reported.
    pub fn fullest(&self, now: i64) -> Option<(String, &LimitWindow)> {
        self.windows()
            .into_iter()
            .filter(|(_, window)| !window.has_reset(now))
            .max_by(|a, b| a.1.used_percent.total_cmp(&b.1.used_percent))
    }
}

/// One window's headers, `x-codex-{which}-*`. Like the Codex CLI, a window
/// at 0% with no length or reset time counts as absent.
fn window(headers: &HeaderMap, which: &str, now: i64) -> Option<LimitWindow> {
    let header = |suffix: &str| {
        headers
            .get(format!("x-codex-{which}-{suffix}"))?
            .to_str()
            .ok()
            .map(str::trim)
    };
    let used_percent = header("used-percent")?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())?
        .clamp(0.0, 100.0);
    let window_minutes = header("window-minutes")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&m| m > 0);
    let resets_at = header("reset-at")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|&at| at > 0)
        .or_else(|| {
            // Older backends sent a countdown instead of a time. A plan with
            // a single window sends the other one as `reset-at: ""` and
            // `reset-after-seconds: 0`, which is no reset time at all.
            header("reset-after-seconds")
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|&secs| secs > 0)
                .map(|secs| now.saturating_add(secs))
        });
    let has_data = used_percent > 0.0 || window_minutes.is_some() || resets_at.is_some();
    has_data.then_some(LimitWindow {
        used_percent,
        window_minutes,
        resets_at,
    })
}

/// A window's name from its length: "5-hour limit", "Weekly limit",
/// "Daily limit". `fallback` when the length is unknown.
pub fn window_name(minutes: Option<u64>, fallback: &str) -> String {
    match minutes {
        None => fallback.to_owned(),
        Some(WEEK) => "Weekly limit".to_owned(),
        Some(DAY) => "Daily limit".to_owned(),
        Some(m) if m % DAY == 0 => format!("{}-day limit", m / DAY),
        Some(m) if m % HOUR == 0 => format!("{}-hour limit", m / HOUR),
        Some(m) => format!("{m}-minute limit"),
    }
}

/// When a window resets, from `now`: "resets in 2h 14m", "resets in under
/// a minute", or "resets now" once the time has passed.
pub fn resets_in(resets_at: i64, now: i64) -> String {
    let secs = resets_at.saturating_sub(now);
    if secs <= 0 {
        "resets now".to_owned()
    } else if secs < 60 {
        "resets in under a minute".to_owned()
    } else {
        format!("resets in {}", format_duration(secs))
    }
}

/// A span of time in its two largest units, rounded down: "3d 4h",
/// "2h 14m", "2h", "45m". Under a minute is "0m".
pub fn format_duration(secs: i64) -> String {
    let minutes = secs.max(0) / 60;
    let (days, hours, mins) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    match (days, hours, mins) {
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// A friendly message for a 429 body saying a plan limit ran out (or the
/// plan doesn't include Codex); `None` for any other error.
pub fn describe_usage_error(body: &str, now: i64) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let error = &value["error"];
    match error["type"].as_str()? {
        "usage_limit_reached" => {
            let plan = error["plan_type"]
                .as_str()
                .filter(|p| !p.is_empty() && *p != "unknown")
                .map(|p| format!("{} ", title_case(p)))
                .unwrap_or_default();
            let resets_at = error["resets_at"].as_i64().or_else(|| {
                error["resets_in_seconds"]
                    .as_i64()
                    .map(|secs| now.saturating_add(secs))
            });
            let when = match resets_at {
                Some(at) if at > now => format!("It {}.", resets_in(at, now)),
                _ => "Try again later.".to_owned(),
            };
            Some(format!("You've hit your ChatGPT {plan}usage limit. {when}"))
        }
        "usage_not_included" => {
            Some("Your ChatGPT plan doesn't include Codex. Upgrade the plan to use it.".to_owned())
        }
        _ => None,
    }
}

/// The current time as Unix seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn reads_both_windows() {
        let limits = RateLimits::from_headers(
            &headers(&[
                ("x-codex-primary-used-percent", "42.5"),
                ("x-codex-primary-window-minutes", "300"),
                ("x-codex-primary-reset-at", "1800003600"),
                ("x-codex-secondary-used-percent", "91"),
                ("x-codex-secondary-window-minutes", "10080"),
                ("x-codex-secondary-reset-at", "1800200000"),
                ("x-codex-credits-has-credits", "false"),
            ]),
            NOW,
        )
        .unwrap();
        assert_eq!(
            limits.primary,
            Some(LimitWindow {
                used_percent: 42.5,
                window_minutes: Some(300),
                resets_at: Some(1_800_003_600),
            })
        );
        let windows = limits.windows();
        assert_eq!(windows[0].0, "5-hour limit");
        assert_eq!(windows[1].0, "Weekly limit");
        assert_eq!(windows[1].1.used_percent, 91.0);
        assert_eq!(limits.fullest(NOW).unwrap().0, "Weekly limit");
    }

    /// What the backend sends for a plan with only a weekly window.
    #[test]
    fn ignores_the_unused_window_of_a_single_window_plan() {
        let limits = RateLimits::from_headers(
            &headers(&[
                ("x-codex-primary-used-percent", "1"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-secondary-window-minutes", "0"),
                ("x-codex-primary-reset-after-seconds", "581587"),
                ("x-codex-secondary-reset-after-seconds", "0"),
                ("x-codex-primary-reset-at", "1800581587"),
                ("x-codex-secondary-reset-at", ""),
            ]),
            NOW,
        )
        .unwrap();
        assert_eq!(limits.secondary, None);
        let windows = limits.windows();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].0, "Weekly limit");
        assert_eq!(windows[0].1.resets_at, Some(1_800_581_587));
    }

    #[test]
    fn no_headers_means_no_limits() {
        assert_eq!(RateLimits::from_headers(&HeaderMap::new(), NOW), None);
        // An empty window is no data either.
        assert_eq!(
            RateLimits::from_headers(&headers(&[("x-codex-primary-used-percent", "0")]), NOW),
            None
        );
    }

    #[test]
    fn partial_windows() {
        // Only a percentage: no length or reset, and the fallback name.
        let limits =
            RateLimits::from_headers(&headers(&[("x-codex-secondary-used-percent", "12")]), NOW)
                .unwrap();
        assert_eq!(limits.primary, None);
        let windows = limits.windows();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].0, "Weekly limit");
        assert_eq!(windows[0].1.resets_in(NOW), None);

        // A length or reset time without a percentage is ignored.
        assert_eq!(
            RateLimits::from_headers(
                &headers(&[
                    ("x-codex-primary-window-minutes", "300"),
                    ("x-codex-primary-reset-at", "1800003600"),
                ]),
                NOW,
            ),
            None
        );
    }

    #[test]
    fn garbage_values_are_dropped() {
        let limits = RateLimits::from_headers(
            &headers(&[
                ("x-codex-primary-used-percent", " 150 "),
                ("x-codex-primary-window-minutes", "-5"),
                ("x-codex-primary-reset-at", "soon"),
                ("x-codex-secondary-used-percent", "NaN"),
                ("x-codex-secondary-window-minutes", "10080"),
            ]),
            NOW,
        )
        .unwrap();
        let primary = limits.primary.unwrap();
        assert_eq!(primary.used_percent, 100.0);
        assert_eq!(primary.window_minutes, None);
        assert_eq!(primary.resets_at, None);
        assert_eq!(limits.secondary, None);

        assert_eq!(
            RateLimits::from_headers(&headers(&[("x-codex-primary-used-percent", "lots")]), NOW),
            None
        );
    }

    #[test]
    fn reset_countdown_header_is_a_fallback() {
        let limits = RateLimits::from_headers(
            &headers(&[
                ("x-codex-primary-used-percent", "5"),
                ("x-codex-primary-reset-after-seconds", "600"),
            ]),
            NOW,
        )
        .unwrap();
        assert_eq!(limits.primary.unwrap().resets_at, Some(NOW + 600));

        let limits = RateLimits::from_headers(
            &headers(&[
                ("x-codex-primary-used-percent", "5"),
                ("x-codex-primary-reset-at", "1800000060"),
                ("x-codex-primary-reset-after-seconds", "600"),
            ]),
            NOW,
        )
        .unwrap();
        assert_eq!(limits.primary.unwrap().resets_at, Some(NOW + 60));
    }

    #[test]
    fn fullest_skips_windows_that_have_reset() {
        let limits = RateLimits {
            primary: Some(LimitWindow {
                used_percent: 99.0,
                window_minutes: Some(300),
                resets_at: Some(NOW - 1),
            }),
            secondary: Some(LimitWindow {
                used_percent: 40.0,
                window_minutes: Some(WEEK),
                resets_at: Some(NOW + 1),
            }),
        };
        assert!(limits.primary.as_ref().unwrap().has_reset(NOW));
        assert_eq!(limits.fullest(NOW).unwrap().0, "Weekly limit");
    }

    #[test]
    fn names_windows_by_length() {
        assert_eq!(window_name(Some(300), "x"), "5-hour limit");
        assert_eq!(window_name(Some(10_080), "x"), "Weekly limit");
        assert_eq!(window_name(Some(1_440), "x"), "Daily limit");
        assert_eq!(window_name(Some(43_200), "x"), "30-day limit");
        assert_eq!(window_name(Some(90), "x"), "90-minute limit");
        assert_eq!(window_name(None, "Weekly limit"), "Weekly limit");
    }

    #[test]
    fn formats_reset_durations() {
        assert_eq!(format_duration(0), "0m");
        assert_eq!(format_duration(59), "0m");
        assert_eq!(format_duration(45 * 60), "45m");
        assert_eq!(format_duration(2 * 3600), "2h");
        assert_eq!(format_duration(2 * 3600 + 14 * 60 + 59), "2h 14m");
        assert_eq!(format_duration(3 * 86_400), "3d");
        assert_eq!(format_duration(3 * 86_400 + 4 * 3600 + 30 * 60), "3d 4h");
        assert_eq!(format_duration(-10), "0m");

        assert_eq!(resets_in(NOW + 2 * 3600 + 14 * 60, NOW), "resets in 2h 14m");
        assert_eq!(resets_in(NOW + 30, NOW), "resets in under a minute");
        assert_eq!(resets_in(NOW, NOW), "resets now");
        assert_eq!(resets_in(NOW - 100, NOW), "resets now");
    }

    #[test]
    fn describes_usage_limit_errors() {
        let body = r#"{"error":{"type":"usage_limit_reached","message":"The usage limit has been reached","plan_type":"plus","resets_at":1800008040}}"#;
        assert_eq!(
            describe_usage_error(body, NOW).unwrap(),
            "You've hit your ChatGPT Plus usage limit. It resets in 2h 14m."
        );
        let body = r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":2700}}"#;
        assert_eq!(
            describe_usage_error(body, NOW).unwrap(),
            "You've hit your ChatGPT usage limit. It resets in 45m."
        );
        let body = r#"{"error":{"type":"usage_limit_reached","resets_at":1}}"#;
        assert_eq!(
            describe_usage_error(body, NOW).unwrap(),
            "You've hit your ChatGPT usage limit. Try again later."
        );
        assert!(
            describe_usage_error(r#"{"error":{"type":"usage_not_included"}}"#, NOW)
                .unwrap()
                .contains("doesn't include Codex")
        );
        assert_eq!(
            describe_usage_error(r#"{"error":{"type":"rate_limit_exceeded"}}"#, NOW),
            None
        );
        assert_eq!(describe_usage_error("Too many requests", NOW), None);
    }
}
