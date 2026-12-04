//! Trying model requests again when they fail for reasons that pass: the
//! connection failing or dropping before any output, the server erroring
//! (5xx), or the server asking to slow down (a 429 that isn't a plan usage
//! limit). Waits grow exponentially with some jitter, and a `Retry-After`
//! header sets the wait when the server sends one. Plan usage limits, bad
//! requests and sign-in problems fail at once.

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::HeaderMap;

use super::client::ApiError;
use super::limits;
use crate::auth::AuthError;

/// The longest `Retry-After` the client waits for. A server asking for
/// longer is not retried: the user is better off seeing the error.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// How many times a request is tried and how long to wait in between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetryPolicy {
    /// Tries in all, the first one included.
    pub max_attempts: u32,
    /// The wait after the first failure; each later wait doubles.
    pub base_delay: Duration,
    /// The longest wait between two tries.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(10),
        }
    }
}

impl RetryPolicy {
    /// The wait after try `attempt` failed (1 for the first try), scaled by
    /// `jitter` (around 1.0) and capped at `max_delay`.
    pub fn backoff(&self, attempt: u32, jitter: f64) -> Duration {
        let doublings = attempt.saturating_sub(1).min(20);
        let delay = self
            .base_delay
            .saturating_mul(1 << doublings)
            .min(self.max_delay);
        delay.mul_f64(jitter.clamp(0.5, 1.5)).min(self.max_delay)
    }
}

/// Whether and when a failed try may be repeated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Retry {
    /// Trying again can't help.
    Never,
    /// Try again after the policy's backoff.
    Backoff,
    /// Try again after the wait the server asked for.
    After(Duration),
}

/// A failed try: the error to report if no other try follows, and whether
/// one may.
#[derive(Debug)]
pub struct Failure {
    pub error: ApiError,
    pub retry: Retry,
}

impl Failure {
    /// A failure that trying again can't fix.
    pub fn fatal(error: ApiError) -> Self {
        Self {
            error,
            retry: Retry::Never,
        }
    }

    /// A failure that may pass, retried after the usual backoff.
    pub fn transient(error: ApiError) -> Self {
        Self {
            error,
            retry: Retry::Backoff,
        }
    }
}

impl From<AuthError> for Failure {
    fn from(err: AuthError) -> Self {
        Self::fatal(err.into())
    }
}

/// The next try, as announced to the user before waiting for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// The number of the coming try; the first try is 1.
    pub attempt: u32,
    /// Tries in all.
    pub of: u32,
    /// How long to wait before it.
    pub delay: Duration,
    /// Why the last try failed.
    pub reason: String,
}

/// Counts the tries of one request and decides whether another follows.
pub struct Attempts {
    policy: RetryPolicy,
    failed: u32,
}

impl Attempts {
    pub fn new(policy: RetryPolicy) -> Self {
        Self { policy, failed: 0 }
    }

    /// After a failed try: the next try and the wait before it, or the
    /// error to give up with.
    pub fn next(&mut self, failure: Failure) -> Result<Pending, ApiError> {
        self.next_with_jitter(failure, jitter())
    }

    fn next_with_jitter(&mut self, failure: Failure, jitter: f64) -> Result<Pending, ApiError> {
        self.failed += 1;
        if self.failed >= self.policy.max_attempts {
            return Err(failure.error);
        }
        let delay = match failure.retry {
            Retry::Never => return Err(failure.error),
            Retry::Backoff => self.policy.backoff(self.failed, jitter),
            Retry::After(delay) => delay,
        };
        let reason = match failure.error {
            ApiError::SignedOut(reason) | ApiError::Message(reason) => reason,
        };
        Ok(Pending {
            attempt: self.failed + 1,
            of: self.policy.max_attempts,
            delay,
            reason,
        })
    }
}

/// Whether a request that failed with `status` may be tried again: server
/// errors and 429s may, unless the 429's `body` says a plan usage limit
/// ran out. `now` is Unix seconds, for a `Retry-After` date.
pub fn retry_for_status(status: StatusCode, headers: &HeaderMap, body: &str, now: i64) -> Retry {
    let transient = status.is_server_error()
        || (status == StatusCode::TOO_MANY_REQUESTS
            && limits::describe_usage_error(body, now).is_none());
    if !transient {
        return Retry::Never;
    }
    match retry_after(headers, now) {
        Some(wait) if wait > MAX_RETRY_AFTER => Retry::Never,
        Some(wait) => Retry::After(wait),
        None => Retry::Backoff,
    }
}

/// Whether a request that could not be sent may be tried again: anything
/// but a request the client could not build or a redirect loop.
pub fn retry_send_error(error: &reqwest::Error) -> Retry {
    if error.is_builder() || error.is_redirect() {
        Retry::Never
    } else {
        Retry::Backoff
    }
}

/// The wait a response asks for: `retry-after-ms`, or `Retry-After` in
/// seconds or as an HTTP date. `None` when neither is there or readable.
pub fn retry_after(headers: &HeaderMap, now: i64) -> Option<Duration> {
    let header = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    if let Some(ms) = header("retry-after-ms").and_then(|v| v.parse::<f64>().ok())
        && ms.is_finite()
        && ms >= 0.0
    {
        return Some(Duration::from_secs_f64(ms.min(1e9) / 1000.0));
    }
    parse_retry_after(header("retry-after")?, now)
}

/// A `Retry-After` value: seconds, or an HTTP date (a date already past
/// means no wait).
fn parse_retry_after(value: &str, now: i64) -> Option<Duration> {
    if let Ok(secs) = value.parse::<f64>() {
        return (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(1e9)));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value)
        .ok()?
        .timestamp();
    let secs = u64::try_from(at.saturating_sub(now)).unwrap_or(0);
    Some(Duration::from_secs(secs))
}

/// A random factor between 0.8 and 1.2, so clients that failed together
/// don't all come back at the same moment.
fn jitter() -> f64 {
    let mut buf = [0u8; 4];
    match getrandom::fill(&mut buf) {
        Ok(()) => 0.8 + 0.4 * f64::from(u32::from_le_bytes(buf)) / f64::from(u32::MAX),
        Err(_) => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    const NOW: i64 = 1_445_412_480; // Wed, 21 Oct 2015 07:28:00 GMT

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn backs_off_exponentially_up_to_the_cap() {
        let policy = RetryPolicy::default();
        let waits: Vec<Duration> = (1..=7).map(|n| policy.backoff(n, 1.0)).collect();
        assert_eq!(
            waits,
            [
                ms(500),
                ms(1000),
                ms(2000),
                ms(4000),
                ms(8000),
                ms(10_000),
                ms(10_000)
            ]
        );
        // Jitter scales the wait but never past the cap.
        assert_eq!(policy.backoff(2, 0.8), ms(800));
        assert_eq!(policy.backoff(2, 1.2), ms(1200));
        assert_eq!(policy.backoff(5, 1.2), ms(9600));
        assert_eq!(policy.backoff(6, 1.2), ms(10_000));
        assert_eq!(policy.backoff(u32::MAX, 1.0), ms(10_000));
    }

    #[test]
    fn jitter_stays_near_one() {
        for _ in 0..100 {
            let j = jitter();
            assert!((0.8..=1.2).contains(&j), "{j}");
        }
    }

    #[test]
    fn counts_attempts_until_the_policy_runs_out() {
        let mut attempts = Attempts::new(RetryPolicy::default());
        let fail = || Failure::transient(ApiError::Message("Connection lost".into()));
        let pending: Vec<(u32, Duration)> = (0..4)
            .map(|_| {
                let p = attempts.next_with_jitter(fail(), 1.0).unwrap();
                (p.attempt, p.delay)
            })
            .collect();
        assert_eq!(
            pending,
            [(2, ms(500)), (3, ms(1000)), (4, ms(2000)), (5, ms(4000))]
        );
        // The fifth try was the last.
        match attempts.next_with_jitter(fail(), 1.0) {
            Err(ApiError::Message(error)) => assert_eq!(error, "Connection lost"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn waits_as_asked_and_gives_up_on_fatal_failures() {
        let mut attempts = Attempts::new(RetryPolicy::default());
        let asked = Failure {
            error: ApiError::Message("Overloaded (HTTP 503)".into()),
            retry: Retry::After(ms(3000)),
        };
        let pending = attempts.next_with_jitter(asked, 1.0).unwrap();
        assert_eq!(
            pending,
            Pending {
                attempt: 2,
                of: 5,
                delay: ms(3000),
                reason: "Overloaded (HTTP 503)".into(),
            }
        );
        let fatal = Failure::fatal(ApiError::SignedOut("Sign in again.".into()));
        assert!(matches!(
            attempts.next_with_jitter(fatal, 1.0),
            Err(ApiError::SignedOut(_))
        ));
    }

    #[test]
    fn retries_server_errors_and_rate_limits_but_not_plan_limits() {
        let none = HeaderMap::new();
        let retry = |status: u16, body: &str| {
            retry_for_status(StatusCode::from_u16(status).unwrap(), &none, body, NOW)
        };
        for status in [500, 502, 503, 504] {
            assert_eq!(retry(status, ""), Retry::Backoff, "{status}");
        }
        assert_eq!(
            retry(429, r#"{"error":{"type":"rate_limit_exceeded"}}"#),
            Retry::Backoff
        );
        assert_eq!(retry(429, "Too many requests"), Retry::Backoff);
        assert_eq!(
            retry(429, r#"{"error":{"type":"usage_limit_reached"}}"#),
            Retry::Never
        );
        assert_eq!(
            retry(429, r#"{"error":{"type":"usage_not_included"}}"#),
            Retry::Never
        );
        for status in [400, 401, 403, 404, 422] {
            assert_eq!(retry(status, ""), Retry::Never, "{status}");
        }
    }

    #[test]
    fn honors_retry_after_within_the_cap() {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        let wait =
            |pairs: &[(&'static str, &str)]| retry_for_status(status, &headers(pairs), "", NOW);
        assert_eq!(
            wait(&[("retry-after", "7")]),
            Retry::After(Duration::from_secs(7))
        );
        assert_eq!(
            wait(&[("retry-after", "60")]),
            Retry::After(MAX_RETRY_AFTER)
        );
        assert_eq!(wait(&[("retry-after", "3600")]), Retry::Never);
        assert_eq!(wait(&[("retry-after", "soon")]), Retry::Backoff);
    }

    #[test]
    fn reads_retry_after_seconds_dates_and_milliseconds() {
        let after = |pairs: &[(&'static str, &str)]| retry_after(&headers(pairs), NOW);
        assert_eq!(after(&[("retry-after", "0")]), Some(Duration::ZERO));
        assert_eq!(after(&[("retry-after", " 12 ")]), Some(ms(12_000)));
        assert_eq!(after(&[("retry-after", "1.5")]), Some(ms(1500)));
        assert_eq!(
            after(&[("retry-after", "Wed, 21 Oct 2015 07:28:30 GMT")]),
            Some(ms(30_000))
        );
        // A date already past means no wait.
        assert_eq!(
            after(&[("retry-after", "Wed, 21 Oct 2015 07:20:00 GMT")]),
            Some(Duration::ZERO)
        );
        assert_eq!(
            after(&[("retry-after-ms", "250"), ("retry-after", "9")]),
            Some(ms(250))
        );
        assert_eq!(after(&[("retry-after", "-3")]), None);
        assert_eq!(after(&[("retry-after", "tomorrow")]), None);
        assert_eq!(after(&[]), None);
    }
}
