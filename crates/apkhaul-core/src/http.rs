//! The HTTP client that all store adapters share.

mod body;
mod pace;
mod retry;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, HeaderMap, HeaderValue, RETRY_AFTER,
};
use reqwest::{Method, Request, RequestBuilder, StatusCode, redirect};
use rustls::ClientConfig;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::Url;

use crate::config::{Config, StoreConfig};
use crate::error::describe;
use crate::{Error, Result};

use body::Body;
pub(crate) use pace::Pace;
pub use retry::RetryPolicy;
pub(crate) use retry::{Failure, Retries};

const MAX_REDIRECTS: usize = 10;

/// Client for the requests of one store.
///
/// It applies the proxy, the timeouts, the concurrency limit, and the request pacing of the store
/// and repeats what fails for a passing reason. Clones share the limits.
#[derive(Clone, Debug)]
pub struct HttpClient {
    client: reqwest::Client,
    retry: RetryPolicy,
    permits: Arc<Semaphore>,
    pace: Option<Arc<Pace>>,
}

/// A response that was read completely.
#[derive(Clone, Debug)]
pub struct Response {
    /// Status: a success, `304 Not Modified`, or a refusal that the adapter wants to read.
    pub status: StatusCode,
    /// Headers.
    pub headers: HeaderMap,
    /// Body, unpacked if the server compressed it.
    pub body: Vec<u8>,
}

/// A response with a body that is still to be read. It counts against the concurrency limit.
pub(crate) struct OpenResponse {
    inner: reqwest::Response,
    _permit: OwnedSemaphorePermit,
}

/// Which part of a file a `206` response has.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ContentRange {
    /// Offset of the first byte.
    pub(crate) start: u64,
    /// Offset of the last byte.
    pub(crate) last: u64,
    /// Size of the whole file.
    pub(crate) total: u64,
}

impl HttpClient {
    /// Sets up a client with the options of a store.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the options can't be applied.
    pub fn for_store(config: &Config, store_id: &str, retry: RetryPolicy) -> Result<Self> {
        Self::build(reqwest::Client::builder(), config, store_id, retry)
    }

    pub(crate) fn build(
        builder: reqwest::ClientBuilder,
        config: &Config,
        store_id: &str,
        retry: RetryPolicy,
    ) -> Result<Self> {
        let store = config.store(store_id);
        let builder =
            set_up(builder, config, &store)?.redirect(redirect::Policy::custom(|attempt| {
                match check_redirect(attempt.previous(), attempt.url()) {
                    Ok(()) => attempt.follow(),
                    Err(reason) => attempt.error(reason),
                }
            }));
        Ok(Self {
            client: builder.build().map_err(unusable)?,
            retry,
            permits: Arc::new(Semaphore::new(store.max_concurrent_requests.get().into())),
            pace: store
                .min_request_interval_ms
                .map(|interval| Arc::new(Pace::new(Duration::from_millis(interval.get().into())))),
        })
    }

    /// Sets up a second client for requests with credentials, which shares the limits of this one.
    ///
    /// A redirect is an error for it. When reqwest follows one to another host, it repeats the body
    /// after a `307` or `308` and removes only the headers that it knows to be secret.
    pub(crate) fn without_redirects(
        &self,
        builder: reqwest::ClientBuilder,
        config: &Config,
        store_id: &str,
    ) -> Result<Self> {
        let builder = set_up(builder, config, &config.store(store_id))?;
        let builder = builder.redirect(redirect::Policy::none());
        Ok(Self {
            client: builder.build().map_err(unusable)?,
            ..self.clone()
        })
    }

    /// Starts to build a request for [`fetch`](Self::fetch).
    pub fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.client.request(method, url)
    }

    /// Sends a request and reads the response, at most `max_len` bytes of it. The server may
    /// compress it with gzip, and the limit is for the unpacked data.
    ///
    /// Network errors, `408`, `429`, and `5xx` are retried, whatever the method. A request that must
    /// not reach the store twice needs a client without retries.
    ///
    /// # Errors
    ///
    /// - [`Error::RateLimited`] for `429`
    /// - [`Error::AuthRequired`] if the proxy rejects the credentials
    /// - [`Error::BlockedByAntiBot`] for a challenge page of Cloudflare
    /// - [`Error::Http`] for any other status except a success and `304 Not Modified`, for a
    ///   failed request, and for a response that is too long or can't be unpacked
    ///
    /// What `401`, `403`, and `404` mean depends on the store, so the adapter has to translate them. In
    /// particular, only the adapter knows whether the user can have an account there.
    pub async fn fetch(&self, request: RequestBuilder, max_len: usize) -> Result<Response> {
        self.fetch_with_refusals(request, max_len, &[]).await
    }

    /// Like [`fetch`](Self::fetch), but a response with one of the statuses in `refusals` isn't an
    /// error. This is for a store that says in the body why it refuses.
    pub(crate) async fn fetch_with_refusals(
        &self,
        request: RequestBuilder,
        max_len: usize,
        refusals: &[StatusCode],
    ) -> Result<Response> {
        let request = request.build().map_err(request_failed)?;
        self.fetch_each(|| copy(&request), max_len, refusals).await
    }

    /// Like [`fetch_with_refusals`](Self::fetch_with_refusals), but `request` makes another request
    /// for each attempt, and only when it may be sent. This is for a store that rejects a signature
    /// that it has seen before or that is too old.
    pub(crate) async fn fetch_each(
        &self,
        request: impl Fn() -> Result<Request>,
        max_len: usize,
        refusals: &[StatusCode],
    ) -> Result<Response> {
        let mut retries = Retries::new(self.retry);
        loop {
            match self.try_fetch(&request, max_len, refusals).await {
                Ok(response) => return Ok(response),
                Err(failure) => retries.wait_after(failure).await?,
            }
        }
    }

    async fn try_fetch(
        &self,
        request: impl Fn() -> Result<Request>,
        max_len: usize,
        refusals: &[StatusCode],
    ) -> Result<Response, Failure> {
        let request = || {
            let mut request = request()?;
            let encoding = request.headers_mut().entry(ACCEPT_ENCODING);
            encoding.or_insert(HeaderValue::from_static("gzip"));
            Ok(request)
        };
        let mut response = self.send_with_refusals(request, refusals).await?;
        let status = response.status();
        let too_long = || Error::Http {
            status: Some(status.as_u16()),
            message: format!("the response is longer than {max_len} bytes"),
            source: None,
        };
        let is_gzip = match response.headers().get(CONTENT_ENCODING) {
            // It describes a body that isn't sent.
            Some(_) if status == StatusCode::NOT_MODIFIED => false,
            Some(encoding) if encoding.as_bytes().eq_ignore_ascii_case(b"gzip") => true,
            _ => {
                response.check_not_compressed()?;
                false
            }
        };
        let unreadable = |error: std::io::Error| match error.kind() {
            std::io::ErrorKind::FileTooLarge => too_long(),
            _ => Error::Http {
                status: Some(status.as_u16()),
                message: "the response is compressed, but damaged".into(),
                source: Some(error.into()),
            },
        };
        // Data that can't be compressed gets a little longer. Without this limit, a body of empty
        // gzip members would never end.
        let max_received = if is_gzip {
            max_len.saturating_add(max_len / 8 + 64)
        } else {
            max_len
        };
        let len = response.content_length().map(usize::try_from);
        if len.is_some_and(|len| len.map_or(true, |len| len > max_received)) {
            return Err(too_long().into());
        }
        let mut left = max_received;
        let mut body = Body::new(is_gzip, max_len);
        while let Some(chunk) = response.chunk().await? {
            let chunk = chunk.as_ref();
            left = left.checked_sub(chunk.len()).ok_or_else(too_long)?;
            body.push(chunk).map_err(unreadable)?;
        }
        Ok(Response {
            status,
            headers: response.headers().clone(),
            body: match body {
                // Answers to `HEAD` say how a body would be compressed, but have none.
                _ if left == max_received => Vec::new(),
                body => body.finish().map_err(unreadable)?,
            },
        })
    }

    pub(crate) const fn retry_policy(&self) -> RetryPolicy {
        self.retry
    }

    /// Sends a request once and checks the status.
    pub(crate) async fn send(&self, request: Request) -> Result<OpenResponse, Failure> {
        self.send_with_refusals(|| Ok(request), &[]).await
    }

    async fn send_with_refusals(
        &self,
        request: impl FnOnce() -> Result<Request>,
        refusals: &[StatusCode],
    ) -> Result<OpenResponse, Failure> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| Error::Unsupported("a request on a closed client".into()))?;
        if let Some(pace) = &self.pace {
            pace.wait().await;
        }
        // Not before, because a signature gets old while the request waits for its turn.
        let request = request()?;
        let response = self.client.execute(request).await.map_err(|error| {
            if is_rejected_by_proxy(&error) {
                return proxy_auth_required().into();
            }
            // Neither a malformed request nor a rejected redirect gets better with time.
            let transient = !error.is_builder() && !error.is_redirect();
            Failure::new(request_failed(error), transient)
        })?;
        match status_error(&response) {
            Some(failure) if !refusals.contains(&response.status()) => Err(failure),
            _ => Ok(OpenResponse {
                inner: response,
                _permit: permit,
            }),
        }
    }
}

impl OpenResponse {
    pub(crate) fn status(&self) -> StatusCode {
        self.inner.status()
    }

    pub(crate) fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    pub(crate) fn content_length(&self) -> Option<u64> {
        self.inner.content_length()
    }

    /// The `Content-Range`, if it is a valid one that names the size of the file.
    pub(crate) fn content_range(&self) -> Option<ContentRange> {
        let range = self.headers().get(CONTENT_RANGE)?.to_str().ok()?;
        let (range, total) = range.strip_prefix("bytes ")?.split_once('/')?;
        let (start, last) = range.split_once('-')?;
        let (start, last, total) = (start.parse().ok()?, last.parse().ok()?, total.parse().ok()?);
        (start <= last && last < total).then_some(ContentRange { start, last, total })
    }

    /// Fails if the body isn't the file as it is, although that was requested.
    pub(crate) fn check_not_compressed(&self) -> Result<()> {
        match self.headers().get(CONTENT_ENCODING) {
            Some(encoding) if encoding != "identity" => {
                Err(self.unexpected("compressed the file in transit"))
            }
            _ => Ok(()),
        }
    }

    /// Error about what the server did in this response.
    pub(crate) fn unexpected(&self, what: &str) -> Error {
        Error::Http {
            status: Some(self.status().as_u16()),
            message: format!("the server {what}"),
            source: None,
        }
    }

    /// Next part of the body. A body that ends before `Content-Length` is a transient failure.
    pub(crate) async fn chunk(&mut self) -> Result<Option<impl AsRef<[u8]> + use<>>, Failure> {
        self.inner.chunk().await.map_err(|error| {
            let error = Error::Http {
                status: Some(self.inner.status().as_u16()),
                message: "the response broke off".into(),
                source: Some(error.without_url().into()),
            };
            Failure::new(error, true)
        })
    }
}

/// Makes a client connect without ALPN, and therefore with HTTP/1.1, for a server that turns away
/// clients that offer it.
pub(crate) fn without_alpn(builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
    // Apart from ALPN, which reqwest can't switch off, this is what it sets up itself.
    let provider = CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(aws_lc_rs::default_provider()));
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map_err(|error| Error::InvalidConfig(format!("can't set up TLS: {error}")))?
        .with_no_client_auth();
    Ok(builder.tls_backend_preconfigured(tls))
}

/// Applies the options that don't depend on what the client is for.
fn set_up(
    builder: reqwest::ClientBuilder,
    config: &Config,
    store: &StoreConfig,
) -> Result<reqwest::ClientBuilder> {
    let user_agent = HeaderValue::from_str(&config.network.user_agent)
        .map_err(|_| Error::InvalidConfig("the user agent isn't a valid header".into()))?;
    let builder = builder
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(
            config.network.connect_timeout_secs.get(),
        ))
        .read_timeout(Duration::from_secs(config.network.read_timeout_secs.get()))
        // Another crate can turn on these features of reqwest, and then it would unpack every response itself
        // and hide that it was compressed. A file has to arrive as it is, and `Body` has the limits.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        // A download URL is often signed, and the next host must not learn it.
        .referer(false);
    let Some(proxy) = &store.proxy else {
        return Ok(builder);
    };
    let proxy = reqwest::Proxy::all(proxy.expose().clone()).map_err(unusable)?;
    Ok(builder.proxy(proxy))
}

fn status_error(response: &reqwest::Response) -> Option<Failure> {
    let status = response.status();
    let headers = response.headers();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return None;
    }
    // https://developers.cloudflare.com/cloudflare-challenges/challenge-types/challenge-pages/detect-response/
    if headers
        .get("cf-mitigated")
        .is_some_and(|value| value == "challenge")
    {
        return Some(Error::BlockedByAntiBot.into());
    }
    let retry_after = headers.get(RETRY_AFTER).and_then(retry::parse_retry_after);
    let origin = response.url().origin().ascii_serialization();
    let error = match status {
        StatusCode::TOO_MANY_REQUESTS => Error::RateLimited { retry_after },
        _ if is_from_proxy(status, response.url()) => proxy_auth_required(),
        _ => Error::Http {
            status: Some(status.as_u16()),
            message: format!("{origin} answered {status}"),
            source: None,
        },
    };
    let transient = status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        );
    Some(Failure::new(error, transient).retry_after(retry_after))
}

/// Whether the proxy wants other credentials. Over https, only the server itself can answer a request, so
/// that is an error of the store: the proxy would have refused the tunnel.
fn is_from_proxy(status: StatusCode, url: &Url) -> bool {
    status == StatusCode::PROXY_AUTHENTICATION_REQUIRED && url.scheme() == "http"
}

fn check_redirect(previous: &[Url], next: &Url) -> Result<(), &'static str> {
    if previous.len() > MAX_REDIRECTS {
        return Err("too many redirects");
    }
    if next.scheme() != "https" && previous.iter().any(|url| url.scheme() == "https") {
        return Err("redirect from https to an unencrypted connection");
    }
    Ok(())
}

pub(crate) fn copy(request: &Request) -> Result<Request> {
    request.try_clone().ok_or_else(|| {
        Error::Unsupported("a request with a body that can be sent only once".into())
    })
}

pub(crate) fn request_failed(error: reqwest::Error) -> Error {
    let origin = error.url().map_or_else(
        || "the server".to_owned(),
        |url| url.origin().ascii_serialization(),
    );
    Error::Http {
        status: None,
        message: format!("the request to {origin} failed"),
        source: Some(error.without_url().into()),
    }
}

/// Whether the proxy answered `407` to the request for a tunnel, or a SOCKS5 proxy didn't accept the
/// credentials. The types of these errors are private to hyper-util, so only the messages tell.
fn is_rejected_by_proxy(error: &reqwest::Error) -> bool {
    const MESSAGES: [&str; 3] = [
        "tunnel error: proxy authorization required",
        "SOCKS error: credentials not accepted",
        "SOCKS error: server does not support user/pass authentication",
    ];
    let reason = describe(error);
    error.is_connect() && MESSAGES.iter().any(|message| reason.contains(message))
}

fn proxy_auth_required() -> Error {
    Error::AuthRequired("the proxy needs other credentials".into())
}

fn unusable(error: reqwest::Error) -> Error {
    let reason = describe(&error.without_url());
    Error::InvalidConfig(format!("can't set up the HTTP client: {reason}"))
}
