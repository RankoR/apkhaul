#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use playhound::{AppDetails, AppRequest, Client, ErrorKind, Locale, Proxy};

use super::SignerLookup;
use crate::config::{Config, GOOGLE_PLAY};
use crate::http::{Failure, Pace, Retries, RetryPolicy};
use crate::model::{Checksum, ChecksumAlgorithm, PackageId};
use crate::{Error, Result};

/// Countries to ask, one after another. No country has all apps. Of 103 popular ones that the first
/// country didn't have, the others had 101.
const COUNTRIES: [&str; 3] = ["us", "de", "in"];

/// Longest answer. One about an app is far shorter.
const MAX_LEN: usize = 4 * 1024 * 1024;

/// Somebody waits for the package, so a server that wants a longer pause counts as one that fails.
const RETRY: RetryPolicy = RetryPolicy {
    max_retries: 2,
    base_delay: Duration::from_millis(500),
    max_delay: Duration::from_secs(5),
};

/// Limit of a lookup if the last one took longer to fail. Where Google is blocked, every package of a list
/// would wait for the whole limit otherwise. Normally, an answer comes within a second.
const SHORT_LIMIT: Duration = Duration::from_secs(10);

/// One of this many lookups in a row has the whole limit nevertheless, because a slow connection may need it.
const WHOLE_LIMIT_EVERY: u32 = 5;

/// Reads the signers from the public listings on Google Play, without an account.
///
/// The requests are those of the website. They have the proxy and the
/// [interval](crate::config::StoreConfig::min_request_interval_ms) of the store `google-play` and the shared
/// timeouts, but not the configured user agent.
///
/// The requests for an app together take no longer than the two timeouts. If they took 10 seconds or more to
/// fail, those for the next four apps have only 10 seconds, unless one gets an answer or fails faster. The
/// pauses between requests don't count.
#[derive(Debug)]
pub struct GooglePlaySigners {
    client: Client,
    countries: Vec<Locale>,
    retry: RetryPolicy,
    pace: Option<Pace>,
    /// How long the requests for an app may take, and how long after a lookup that took longer to fail.
    limit: Duration,
    short_limit: Duration,
    /// How many lookups in a row took longer than the short limit to fail.
    slow_failures: AtomicU32,
}

impl GooglePlaySigners {
    /// Sets up the client without a request.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the options for the network can't be applied.
    pub fn new(config: &Config) -> Result<Self> {
        Self::build(config, RETRY)
    }

    fn build(config: &Config, retry: RetryPolicy) -> Result<Self> {
        let store = config.store(GOOGLE_PLAY);
        let connect_timeout = Duration::from_secs(config.network.connect_timeout_secs.get());
        let read_timeout = Duration::from_secs(config.network.read_timeout_secs.get());
        let limit = connect_timeout.saturating_add(read_timeout);
        let mut client = Client::builder()
            .connect_timeout(connect_timeout)
            .request_timeout(limit)
            .max_response_bytes(MAX_LEN);
        let interval = store.min_request_interval_ms;
        let interval = interval.map(|it| Duration::from_millis(it.get().into()));
        if let Some(interval) = interval {
            // For the website, which the client asks by itself if Google refuses to list the details.
            client = client.request_interval(interval);
        }
        if let Some(proxy) = &store.proxy {
            client = client.proxy(Proxy::all(proxy.expose()).map_err(unusable)?);
        }
        let countries = COUNTRIES.map(|country| Locale::new("en", country));
        Ok(Self {
            client: client.build().map_err(unusable)?,
            countries: countries
                .into_iter()
                .collect::<playhound::Result<_>>()
                .map_err(unusable)?,
            retry,
            pace: interval.map(Pace::new),
            limit,
            short_limit: SHORT_LIMIT,
            slow_failures: AtomicU32::new(0),
        })
    }

    /// Finds the app with `ask`, which asks one country.
    async fn look_up<F>(
        &self,
        package: &PackageId,
        ask: impl Fn(Locale) -> F + Send,
    ) -> Result<Vec<Checksum>>
    where
        F: Future<Output = playhound::Result<AppDetails>> + Send,
    {
        let slow_failures = self.slow_failures.load(Ordering::Relaxed);
        let limit = if slow_failures.is_multiple_of(WHOLE_LIMIT_EVERY) {
            self.limit
        } else {
            self.limit.min(self.short_limit)
        };
        let mut used = Duration::ZERO;
        let answer = self.ask_countries(ask, limit, &mut used).await;
        let is_slow = answer.is_err() && used >= self.short_limit;
        let slow_failures = if is_slow {
            slow_failures.wrapping_add(1)
        } else {
            0
        };
        self.slow_failures.store(slow_failures, Ordering::Relaxed);
        let app = answer?.ok_or_else(|| Error::NotFound(package.clone()))?;
        certificates(&app)
    }

    /// Asks one country after another and adds up the time that the requests take. `None` means that no
    /// country has the app.
    async fn ask_countries<F>(
        &self,
        ask: impl Fn(Locale) -> F + Send,
        limit: Duration,
        used: &mut Duration,
    ) -> Result<Option<AppDetails>>
    where
        F: Future<Output = playhound::Result<AppDetails>> + Send,
    {
        for country in &self.countries {
            let mut retries = Retries::new(self.retry);
            loop {
                if let Some(pace) = &self.pace {
                    pace.wait().await;
                }
                let start = Instant::now();
                let left = limit.saturating_sub(*used);
                let answer = tokio::time::timeout(left, ask(country.clone())).await;
                *used += start.elapsed();
                match answer {
                    Ok(Ok(app)) if app.from_web_page => {
                        retries.wait_after(refused_details()).await?;
                    }
                    Ok(Ok(app)) => return Ok(Some(app)),
                    Ok(Err(error)) if error.kind() == ErrorKind::NotFound => break,
                    Ok(Err(error)) => retries.wait_after(failure(error)).await?,
                    Err(_) => {
                        return Err(Error::Http {
                            status: None,
                            message: format!("Google Play didn't answer within {limit:?}"),
                            source: None,
                        });
                    }
                }
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl SignerLookup for GooglePlaySigners {
    async fn signers(&self, package: &PackageId) -> Result<Vec<Checksum>> {
        let ask = |country| {
            let request = AppRequest::new(package.as_str()).locale(country);
            self.client.app(request)
        };
        self.look_up(package, ask).await
    }
}

/// What an answer says. Every app has a signer, so an answer without one is a format that nobody here
/// knows, and not an app without a known signer.
fn certificates(app: &AppDetails) -> Result<Vec<Checksum>> {
    let certificates = app.signing_certificates.as_deref().unwrap_or_default();
    if certificates.is_empty() {
        return Err(Error::Parse(
            "Google Play has the app, but its answer has no signer that can be read".into(),
        ));
    }
    let certificates = certificates.iter();
    certificates
        .map(|it| Checksum::from_hex(ChecksumAlgorithm::Sha256, &it.sha256))
        .collect()
}

/// The error for an answer that is only the page of the website, which never has a signer.
fn refused_details() -> Failure {
    let error = Error::Http {
        status: None,
        message: "Google Play has the app, but refused the request for its signer".into(),
        source: None,
    };
    Failure::new(error, true)
}

/// What an error of `playhound` means, and whether the same request can succeed later.
fn failure(error: playhound::Error) -> Failure {
    match error {
        playhound::Error::RateLimited { retry_after } => {
            Failure::new(Error::RateLimited { retry_after }, true).retry_after(retry_after)
        }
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

fn unusable(error: playhound::Error) -> Error {
    Error::InvalidConfig(format!("can't set up the client for Google Play: {error}"))
}
