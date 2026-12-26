//! What the Uptodown API wants to know about the client: a token and a registered device.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::hmac;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use tokio::sync::Mutex;
use url::Url;
use url::form_urlencoded::Serializer;

use super::device::Device;
use super::installation::Installation;
use crate::config::Secret;
use crate::http::{HttpClient, Response, Retries};
use crate::json;
use crate::{Error, Result};

/// Key that the app signs its request for a token with. It is in every copy of the app and in the
/// source code of several other clients, so it is neither secret nor of a certain user.
const KEY: &str = "MDGMXUMdvHJBG/vjdFgmqX6LUdy7ecfwvYNd0gyfOCs=";

/// Version of the app that the requests claim to come from. The store turns away old ones: 7.07 with
/// 7.45 as the current one.
pub(super) const CLIENT_VERSION: &str = "745";

/// The same version as a device names it.
pub(super) const CLIENT: &str = "Uptodown App Store v.7.45 (745)";

/// Android, in the numbering of the store.
const PLATFORM: &str = "13";

const FORM: HeaderValue = HeaderValue::from_static("application/x-www-form-urlencoded");

/// Longest answer. 500 files take about 200 kB. In memory, short values take many times their length.
const MAX_ANSWER: usize = 1 << 20;

/// How often a device is registered, once for each query, before apkhaul gives up because the store
/// never knows it.
const MAX_REGISTRATIONS: usize = 2;

/// What the store answers to a client that is too old. Cloudflare has another meaning for this
/// status, but the API isn't behind it.
const OUTDATED: u16 = 526;

/// A login of the app without an account.
///
/// The store gives a token for half an hour to a client that signs the time with [`KEY`]. An invalid
/// or expired token is a `401`. The token stays in memory only.
#[derive(Debug)]
pub(super) struct Session {
    /// Follows no redirect, so that neither the signature nor the token gets to another host.
    client: HttpClient,
    endpoints: Endpoints,
    token: Mutex<Option<Secret>>,
    /// Each device has a lock of its own, so that a slow registration holds up only queries for the
    /// same one.
    devices: Mutex<HashMap<Device, Arc<Mutex<Registrations>>>>,
    installation: Installation,
    /// Set as soon as the user has been warned.
    warning: OnceLock<()>,
}

#[derive(Clone, Debug)]
pub(super) struct Endpoints {
    pub(super) api: Url,
    /// Where devices are registered.
    pub(super) tracker: Url,
}

/// Registrations of a device by this session.
#[derive(Debug, Default)]
struct Registrations {
    total: usize,
    /// Those since the store last knew the device.
    in_vain: usize,
}

/// Why there is no data in an answer.
#[derive(Debug)]
pub(super) enum Refused {
    /// The store names a reason.
    Because { status: u16, code: i64 },
    /// The answer can't be used.
    Unclear(Error),
}

#[derive(Deserialize)]
struct Answer<T> {
    success: i64,
    data: Option<T>,
}

#[derive(Deserialize)]
struct Refusal {
    #[serde(rename = "errorCode")]
    code: i64,
}

#[derive(Deserialize)]
struct Token {
    token: Secret,
}

impl Endpoints {
    pub(super) fn new() -> Result<Self> {
        let parse = |url: &str| {
            Url::parse(url).map_err(|error| {
                Error::Parse(format!("malformed URL of the Uptodown API: {error}"))
            })
        };
        Ok(Self {
            api: parse("https://www.uptodown.app/eapi")?,
            tracker: parse("https://t.uptodown.app/eapi")?,
        })
    }
}

impl Session {
    /// `client` must not follow redirects.
    pub(super) fn new(
        client: HttpClient,
        endpoints: Endpoints,
        installation: Installation,
    ) -> Self {
        Self {
            client,
            endpoints,
            token: Mutex::default(),
            devices: Mutex::default(),
            installation,
            warning: OnceLock::new(),
        }
    }

    /// Requests something from the API. The path must not be empty.
    pub(super) async fn get(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Response> {
        let mut url = join(&self.endpoints.api, path)?;
        url.query_pairs_mut().extend_pairs(query);
        self.send(|| self.request(Method::GET, url.clone())).await
    }

    /// The name of the device in requests.
    pub(super) async fn identifier(&self, device: &Device) -> Result<String> {
        self.installation.identify(device).await
    }

    /// Counts how often something is repeated, with the limits of the client.
    pub(super) const fn retries(&self) -> Retries {
        Retries::new(self.client.retry_policy())
    }

    /// How often the device was registered. If it is being registered, this waits for the end.
    pub(super) async fn registrations(&self, device: &Device) -> usize {
        self.device(device).await.lock().await.total
    }

    /// Registers a device that the store doesn't know, unless a parallel query has done that since there
    /// were `known` registrations.
    ///
    /// A failure is remembered until the store knows the device again, because each query would add
    /// to the registrations otherwise.
    pub(super) async fn register(&self, device: &Device, known: usize) -> Result<()> {
        let registrations = self.device(device).await;
        let mut registrations = registrations.lock().await;
        if registrations.total != known {
            return Ok(());
        }
        if registrations.in_vain >= MAX_REGISTRATIONS {
            return Err(device_unknown());
        }
        let description = device.describe(&self.identifier(device).await?);
        tracing::debug!(sdk = device.sdk, abis = ?device.abis, "registers a device at Uptodown");
        let url = join(&self.endpoints.tracker, &["v2", "tracker", "device"])?;
        let body = form(&[("device", &description.to_string())]);
        let answer = self
            .send(|| {
                self.request(Method::POST, url.clone())
                    .header(CONTENT_TYPE, FORM)
                    .body(body.clone())
            })
            .await?;
        registrations.total += 1;
        registrations.in_vain += 1;
        data::<IgnoredAny>(&answer).map(|_| ()).map_err(|refused| {
            if matches!(refused, Refused::Because { .. }) {
                // It would refuse the same description again.
                registrations.in_vain = MAX_REGISTRATIONS;
            }
            refused.into()
        })
    }

    /// Notes that the store knows the device.
    pub(super) async fn is_known(&self, device: &Device) {
        self.device(device).await.lock().await.in_vain = 0;
    }

    async fn device(&self, device: &Device) -> Arc<Mutex<Registrations>> {
        let mut devices = self.devices.lock().await;
        Arc::clone(devices.entry(device.clone()).or_default())
    }

    /// Sends a request with the token. If the store refuses it, there is a second try with a new one.
    async fn send(&self, request: impl Fn() -> RequestBuilder) -> Result<Response> {
        let mut refused = None;
        for _ in 0..2 {
            let token = self.token(refused.as_ref()).await?;
            let answer = self.fetch(authorized(request(), &token)?).await?;
            if answer.status != StatusCode::UNAUTHORIZED {
                return Ok(answer);
            }
            refused = Some(token);
        }
        Err(unauthorized(
            "Uptodown refuses the token that it has just given to apkhaul",
        ))
    }

    /// The token, which is requested if there is none except the one that was `refused`.
    async fn token(&self, refused: Option<&Secret>) -> Result<Secret> {
        // Held during the request, so that parallel queries wait for one token.
        let mut token = self.token.lock().await;
        if let Some(token) = token.as_ref().filter(|token| Some(*token) != refused) {
            return Ok(token.clone());
        }
        let new = self.request_token().await?;
        *token = Some(new.clone());
        Ok(new)
    }

    async fn request_token(&self) -> Result<Secret> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |time| time.as_secs()).to_string();
        // Unlike that of a device, it is new each time: a second token for the same one could end the
        // first.
        let id = format!("{:016x}", fastrand::u64(..));
        let mut url = join(&self.endpoints.api, &["auth", "token"])?;
        url.query_pairs_mut().append_pair("identifier", &id);
        let body = form(&[
            ("identifier", &id),
            ("id_plataforma", PLATFORM),
            ("lang", "en"),
            ("unixtime", &now),
            ("hmac", &signature(&now)),
        ]);
        let request = self
            .request(Method::POST, url)
            .header(CONTENT_TYPE, FORM)
            .body(body);
        let answer = self.fetch(request).await?;
        match answer.status {
            StatusCode::UNAUTHORIZED => Err(unauthorized(
                "Uptodown refuses the signature of apkhaul, which needs an update for this store",
            )),
            status if status.is_success() => {
                Ok(json::parse::<Token>("token from Uptodown", &answer.body)?.token)
            }
            _ => Err(refusal(&answer).into()),
        }
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.client
            .request(method, url)
            .header("Identificador", "Uptodown_Android")
            .header("Identificador-Version", CLIENT_VERSION)
    }

    async fn fetch(&self, request: RequestBuilder) -> Result<Response> {
        // Parallel queries wait here, so that none of them is faster than the warning.
        self.warning.get_or_init(|| {
            tracing::warn!(
                "the terms of Uptodown forbid downloads by programs like apkhaul, which also \
                 registers made-up devices there: using this store is at your own risk"
            );
        });
        let mut refusals = vec![
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::NOT_FOUND,
        ];
        refusals.extend(StatusCode::from_u16(OUTDATED));
        let client = &self.client;
        let answer = client
            .fetch_with_refusals(request, MAX_ANSWER, &refusals)
            .await?;
        if answer.status.as_u16() == OUTDATED {
            return Err(Error::Http {
                status: Some(OUTDATED),
                message:
                    "Uptodown accepts only newer clients, so apkhaul needs an update for this \
                          store"
                        .into(),
                source: None,
            });
        }
        Ok(answer)
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Self {
        Self::Unclear(error)
    }
}

impl From<Refused> for Error {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Because { status, code } => Self::Http {
                status: Some(status),
                message: format!("Uptodown refuses the request with the error {code}"),
                source: None,
            },
            Refused::Unclear(error) => error,
        }
    }
}

/// Reads the data of an answer. There may be none, which means different things.
pub(super) fn data<T: DeserializeOwned>(answer: &Response) -> Result<Option<T>, Refused> {
    if !answer.status.is_success() {
        return Err(refusal(answer));
    }
    // The data of a failure could be anything.
    let state: Answer<IgnoredAny> = json::parse(ANSWER, &answer.body)?;
    if state.success != 1 {
        return Err(refusal(answer));
    }
    Ok(json::parse::<Answer<T>>(ANSWER, &answer.body)?.data)
}

const ANSWER: &str = "answer from Uptodown";

/// This isn't an [`Error::AuthRequired`], because the user has no account here that they could correct.
fn unauthorized(message: &str) -> Error {
    Error::Http {
        status: Some(StatusCode::UNAUTHORIZED.as_u16()),
        message: message.to_owned(),
        source: None,
    }
}

/// The reason for a refusal. The text of the store isn't repeated, only its number.
fn refusal(answer: &Response) -> Refused {
    let status = answer.status.as_u16();
    match json::parse::<Refusal>(ANSWER, &answer.body) {
        Ok(Refusal { code }) => Refused::Because { status, code },
        Err(_) => Refused::Unclear(Error::Http {
            status: Some(status),
            message: format!("Uptodown answers {} without a known reason", answer.status),
            source: None,
        }),
    }
}

pub(super) fn device_unknown() -> Error {
    Error::Http {
        status: Some(StatusCode::NOT_FOUND.as_u16()),
        message:
            "Uptodown doesn't know the made-up device for this query: it refused the device, or \
                  it learns late of it and a later try can work"
                .into(),
        source: None,
    }
}

/// Adds the token in a way that keeps it out of the `Debug` output of the request.
pub(super) fn authorized(request: RequestBuilder, token: &Secret) -> Result<RequestBuilder> {
    // The type of the token admits only what is valid in a header.
    let mut header = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| Error::Parse("malformed token from Uptodown".into()))?;
    header.set_sensitive(true);
    Ok(request.header(AUTHORIZATION, header))
}

fn join(base: &Url, path: &[&str]) -> Result<Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| Error::Parse("malformed URL of the Uptodown API".into()))?
        .extend(path);
    Ok(url)
}

fn form(fields: &[(&str, &str)]) -> String {
    Serializer::new(String::new()).extend_pairs(fields).finish()
}

pub(super) fn signature(time: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, KEY.as_bytes());
    hex(hmac::sign(&key, time.as_bytes()).as_ref())
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
