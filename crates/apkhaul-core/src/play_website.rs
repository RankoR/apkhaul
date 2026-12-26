//! What everything that reads the website of Google Play has in common.
//!
//! The requests need no account. They have the proxy and the
//! [interval](crate::config::StoreConfig::min_request_interval_ms) of the store `google-play` and the shared
//! timeouts, but not the configured user agent.

use std::time::Duration;

use playhound::{Client, Proxy};

use crate::config::{Config, GOOGLE_PLAY};
use crate::http::{Failure, RetryPolicy};
use crate::{Error, Result};

/// Longest answer. A page of search results has less than 1 MB, and an app has far less.
const MAX_LEN: usize = 4 * 1024 * 1024;

/// Somebody waits for the answer, so a server that wants a longer pause counts as one that fails.
pub(crate) const RETRY: RetryPolicy = RetryPolicy {
    max_retries: 2,
    base_delay: Duration::from_millis(500),
    max_delay: Duration::from_secs(5),
};

/// Sets up the client without a request. It repeats nothing by itself.
///
/// # Errors
///
/// [`Error::InvalidConfig`] if the options for the network can't be applied.
pub(crate) fn client(config: &Config) -> Result<Client> {
    let mut client = Client::builder()
        .connect_timeout(connect_timeout(config))
        .request_timeout(time_limit(config))
        .max_response_bytes(MAX_LEN);
    if let Some(interval) = interval(config) {
        client = client.request_interval(interval);
    }
    if let Some(proxy) = &config.store(GOOGLE_PLAY).proxy {
        client = client.proxy(Proxy::all(proxy.expose()).map_err(unusable)?);
    }
    client.build().map_err(unusable)
}

fn connect_timeout(config: &Config) -> Duration {
    Duration::from_secs(config.network.connect_timeout_secs.get())
}

/// How long a request may take: the two timeouts together.
pub(crate) fn time_limit(config: &Config) -> Duration {
    let read_timeout = Duration::from_secs(config.network.read_timeout_secs.get());
    connect_timeout(config).saturating_add(read_timeout)
}

/// Shortest pause between the starts of two requests.
pub(crate) fn interval(config: &Config) -> Option<Duration> {
    let interval = config.store(GOOGLE_PLAY).min_request_interval_ms;
    interval.map(|it| Duration::from_millis(it.get().into()))
}

/// What an error of `playhound` means, and whether the same request can succeed later.
pub(crate) fn failure(error: playhound::Error) -> Failure {
    match error {
        playhound::Error::RateLimited { retry_after } => {
            Failure::new(Error::RateLimited { retry_after }, true).retry_after(retry_after)
        }
        playhound::Error::Blocked => Error::BlockedByAntiBot.into(),
        playhound::Error::HttpStatus { status } => {
            let error = Error::Http {
                status: Some(status),
                message: format!("Google Play answered {status}"),
                source: None,
            };
            Failure::new(error, status >= 500)
        }
        playhound::Error::Transport { .. } => {
            let error = Error::Http {
                status: None,
                message: "the request to Google Play failed".into(),
                source: Some(error.into()),
            };
            Failure::new(error, true)
        }
        error => Error::Parse(format!("can't read the answer of Google Play: {error}")).into(),
    }
}

pub(crate) fn unusable(error: playhound::Error) -> Error {
    Error::InvalidConfig(format!("can't set up the client for Google Play: {error}"))
}
