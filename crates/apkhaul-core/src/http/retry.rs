use std::time::{Duration, SystemTime};

use reqwest::header::HeaderValue;

use crate::{Error, Result};

/// How often and how fast a request is repeated after a transient failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetryPolicy {
    /// Repetitions after the first attempt.
    pub max_retries: u32,
    /// Pause before the first repetition. It doubles with every further one.
    pub base_delay: Duration,
    /// Longest pause. If the server asks for more, the request fails at once.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    /// Pause before the repetition with this number, counted from 0. The random part keeps clients
    /// that failed together from coming back together.
    pub(super) fn backoff(&self, retry: u32) -> Duration {
        let full = self
            .base_delay
            .saturating_mul(2_u32.saturating_pow(retry))
            .min(self.max_delay);
        full.mul_f64(0.5 + fastrand::f64() / 2.0)
    }
}

/// An error and whether to try again.
#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) error: Error,
    transient: bool,
    retry_after: Option<Duration>,
}

impl Failure {
    pub(crate) const fn new(error: Error, transient: bool) -> Self {
        Self {
            error,
            transient,
            retry_after: None,
        }
    }

    /// Whether the server rejects the requested range.
    pub(crate) const fn is_range_not_satisfiable(&self) -> bool {
        matches!(
            self.error,
            Error::Http {
                status: Some(416),
                ..
            }
        )
    }

    pub(super) fn retry_after(self, retry_after: Option<Duration>) -> Self {
        Self {
            retry_after,
            ..self
        }
    }
}

/// Errors are permanent unless the place where they occur knows better.
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::new(error, false)
    }
}

/// Counts the failures of one operation.
#[derive(Debug)]
pub(crate) struct Retries {
    policy: RetryPolicy,
    used: u32,
}

impl Retries {
    pub(crate) const fn new(policy: RetryPolicy) -> Self {
        Self { policy, used: 0 }
    }

    /// Starts to count anew, because the operation got ahead.
    pub(crate) const fn reset(&mut self) {
        self.used = 0;
    }

    /// Waits until the next attempt is due, or returns the error if there must not be one.
    pub(crate) async fn wait_after(&mut self, failure: Failure) -> Result<()> {
        if !failure.transient || self.used >= self.policy.max_retries {
            return Err(failure.error);
        }
        let delay = match failure.retry_after {
            Some(delay) if delay > self.policy.max_delay => return Err(failure.error),
            Some(delay) => delay,
            None => self.policy.backoff(self.used),
        };
        self.used += 1;
        tracing::debug!(error = %failure.error, ?delay, retry = self.used, "retrying");
        tokio::time::sleep(delay).await;
        Ok(())
    }
}

/// Reads `Retry-After`: a number of seconds or a date.
pub(super) fn parse_retry_after(value: &HeaderValue) -> Option<Duration> {
    let value = value.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(
        date.duration_since(SystemTime::now())
            .unwrap_or(Duration::ZERO),
    )
}
