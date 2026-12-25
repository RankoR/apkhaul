//! A login to the store and the requests that it allows.

use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::{
    ACCEPT_LANGUAGE, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT,
};
use reqwest::{ClientBuilder, Method, RequestBuilder, StatusCode};
use url::Url;
use url::form_urlencoded::Serializer;

use super::auth::{Account, request_auth_token};
use super::device::Device;
use super::proto::{
    AndroidCheckinRequest, AndroidCheckinResponse, Payload, Record, ResponseWrapper,
    UploadDeviceConfigRequest,
};
use super::{FORM, PLAY_SERVICES, blocked_by_page, header, hidden_header, malformed_url};
use crate::config::{Config, GOOGLE_PLAY, GooglePlayConfig, Secret};
use crate::http::{HttpClient, Response, without_alpn};
use crate::{Error, Result};

const PROTOBUF: HeaderValue = HeaderValue::from_static("application/x-protobuf");
/// Features that the client supports and experiments that it takes part in, as `gpapi` sends them.
/// Google doesn't document the content. The license is in `THIRD_PARTY_LICENSES.md`.
const ENCODED_TARGETS: &str = include_str!("encoded_targets.txt");
const PHENOTYPE: &str = include_str!("phenotype.txt");

/// The longest answer.
const MAX_ANSWER: usize = 2 << 20;

/// Where the store is.
#[derive(Clone, Debug)]
pub(super) struct Api {
    /// Must not follow redirects, because every request has credentials.
    pub(super) client: HttpClient,
    /// The same for the endpoint that signs in. According to `gpsoauth`, it answers a client that
    /// offers ALPN with `BadAuthentication`. `gpapi` turned ALPN off because of errors too.
    pub(super) sign_in: HttpClient,
    endpoint: Url,
}

/// A device that is logged in to an account.
pub(super) struct Session {
    api: Api,
    headers: HeaderMap,
}

/// What the store says to a request.
pub(super) enum Answer {
    /// It did what was asked, or explains in the message why it didn't.
    Done(Box<Payload>, Option<String>),
    /// `403 Forbidden`.
    Forbidden,
    /// `404 Not Found`, sent by the store itself and not because the address is wrong.
    NotFound,
}

/// Why something that needs a session failed.
#[derive(Debug)]
pub(super) enum Failure {
    /// Google rejects the account or the session, and asking again doesn't change that.
    Rejected(String),
    /// Anything else. It can be an [`Error::AuthRequired`] too, for example from a proxy.
    Other(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Rejected(reason) => Self::AuthRequired(reason),
            Failure::Other(error) => error,
        }
    }
}

impl Session {
    /// Registers the device, signs in, and checks that the terms of service are accepted.
    pub(super) async fn log_in(
        api: &Api,
        account: &Account,
        options: &GooglePlayConfig,
        device: &Device,
        locale: &str,
    ) -> Result<Self, Failure> {
        let checkin = check_in(api, device, locale, &options.timezone).await?;
        let device_id = checkin
            .android_id
            .filter(|id| *id != 0)
            .map(|id| format!("{id:x}"))
            .ok_or_else(|| missing("a device ID", "check-in"))?;

        let mut session = Self {
            api: api.clone(),
            headers: device_headers(device, locale)?,
        };
        session.set("x-dfe-device-id", &device_id)?;
        if let Some(token) = &checkin.device_checkin_consistency_token {
            session.set("x-dfe-device-checkin-consistency-token", token)?;
        }
        if let Account::Auth(token) = account {
            session.authorize(token)?;
        }
        let config_token = session.upload_configuration(device).await?;
        session.set("x-dfe-device-config-token", &config_token)?;
        if let Account::Aas { email, token } = account {
            let token = request_auth_token(api, device, &device_id, email, token).await?;
            session.authorize(&token)?;
        }
        let cookie = session.accepted_terms(options.accept_tos).await?;
        session.set("x-dfe-cookie", &cookie)?;
        tracing::debug!(device = device.name, "logged in to Google Play");
        Ok(session)
    }

    /// Starts to build a request with the credentials.
    pub(super) fn request(
        &self,
        method: Method,
        call: &str,
        query: &[(&str, &str)],
    ) -> Result<RequestBuilder> {
        let mut url = self.api.url(&format!("fdfe/{call}"))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let request = self.api.client.request(method, url);
        Ok(request.headers(self.headers.clone()))
    }

    pub(super) async fn send(&self, request: RequestBuilder) -> Result<Answer, Failure> {
        let refusals = [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
        ];
        let client = &self.api.client;
        let response = client
            .fetch_with_refusals(request, MAX_ANSWER, &refusals)
            .await?;
        if response.status == StatusCode::UNAUTHORIZED {
            return Err(Failure::Rejected(
                "Google Play rejects the auth token, it may have expired".into(),
            ));
        }
        blocked_by_page(&response)?;
        let is_refusal = refusals.contains(&response.status);
        if is_refusal && !content_type(&response).contains("protobuf") {
            return Err(refused(response.status).into());
        }
        match response.status {
            StatusCode::FORBIDDEN => return Ok(Answer::Forbidden),
            StatusCode::NOT_FOUND => return Ok(Answer::NotFound),
            _ => {}
        }
        let answer: ResponseWrapper = decode(&response)?;
        let message = answer.commands.and_then(|it| it.display_error_message);
        Ok(Answer::Done(
            Box::new(answer.payload.unwrap_or_default()),
            message,
        ))
    }

    /// Sends a request of the login, which the store has no reason to refuse to a valid account.
    async fn send_login(&self, request: RequestBuilder) -> Result<Box<Payload>, Failure> {
        match self.send(request).await? {
            Answer::Done(payload, _) => Ok(payload),
            Answer::Forbidden => Err(Failure::Rejected(
                "Google Play doesn't let the account or the device log in".into(),
            )),
            Answer::NotFound => Err(refused(StatusCode::NOT_FOUND).into()),
        }
    }

    async fn upload_configuration(&self, device: &Device) -> Result<String, Failure> {
        let message = UploadDeviceConfigRequest {
            device_configuration: Some(device.configuration()),
        };
        let request = self
            .request(Method::POST, "uploadDeviceConfig", &[])?
            .header(CONTENT_TYPE, PROTOBUF)
            .body(message.encode());
        let payload = self.send_login(request).await?;
        let token = payload
            .upload_device_config_response
            .and_then(|response| response.upload_device_config_token);
        Ok(token.ok_or_else(|| missing("a token", "device configuration"))?)
    }

    /// Returns the cookie for further requests, which the store hands out once the terms are
    /// accepted.
    async fn accepted_terms(&self, accept: bool) -> Result<String, Failure> {
        let mut accepted = false;
        loop {
            let payload = self
                .send_login(self.request(Method::GET, "toc", &[])?)
                .await?;
            let toc = payload
                .toc_response
                .ok_or_else(|| missing("a table of contents", "login"))?;
            if toc.tos_token.is_none() && toc.tos_content.is_none() {
                return Ok(toc.cookie.ok_or_else(|| missing("a cookie", "login"))?);
            }
            if !accept {
                return Err(Failure::Rejected(
                    "the account hasn't accepted the terms of service of Google Play: read them at \
                     https://play.google.com/about/play-terms/ and accept them in the Play Store \
                     app or by setting `accept_tos`"
                        .into(),
                ));
            }
            let token = toc
                .tos_token
                .ok_or_else(|| missing("a token to accept the terms of service", "login"))?;
            if accepted {
                return Err(Failure::Rejected(
                    "Google Play asks to accept its terms of service again, although they were \
                     just accepted"
                        .into(),
                ));
            }
            let form = [("tost", token.as_str()), ("toscme", "false")];
            let request = self
                .request(Method::POST, "acceptTos", &[])?
                .header(CONTENT_TYPE, FORM)
                .body(Serializer::new(String::new()).extend_pairs(form).finish());
            self.send_login(request).await?;
            accepted = true;
        }
    }

    fn authorize(&mut self, token: &Secret) -> Result<()> {
        self.set("authorization", &format!("Bearer {}", token.expose()))
    }

    /// Adds something that identifies the device or the account.
    fn set(&mut self, name: &'static str, value: &str) -> Result<()> {
        let value = hidden_header(name, value)?;
        self.headers.insert(HeaderName::from_static(name), value);
        Ok(())
    }
}

impl Api {
    /// `client` is the one to share the limits with.
    pub(super) fn new(
        endpoint: Url,
        builder: impl Fn() -> ClientBuilder,
        config: &Config,
        client: &HttpClient,
    ) -> Result<Self> {
        let sign_in = without_alpn(builder())?;
        Ok(Self {
            client: client.without_redirects(builder(), config, GOOGLE_PLAY)?,
            sign_in: client.without_redirects(sign_in, config, GOOGLE_PLAY)?,
            endpoint,
        })
    }

    pub(super) fn url(&self, path: &str) -> Result<Url> {
        self.endpoint.join(path).map_err(malformed_url)
    }
}

/// Registers the device. This needs no account.
async fn check_in(
    api: &Api,
    device: &Device,
    locale: &str,
    timezone: &str,
) -> Result<AndroidCheckinResponse> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs()).ok())
        .unwrap_or_default();
    let message = AndroidCheckinRequest {
        id: Some(0),
        checkin: Some(device.checkin(now)),
        locale: Some(locale.to_owned()),
        time_zone: Some(timezone.to_owned()),
        version: Some(3),
        device_configuration: Some(device.configuration()),
        fragment: Some(0),
    };
    let request = api
        .client
        .request(Method::POST, api.url("checkin")?)
        .header(USER_AGENT, header(&device.auth_user_agent())?)
        .header("app", PLAY_SERVICES)
        .header(CONTENT_TYPE, PROTOBUF)
        .body(message.encode());
    let refusals = [StatusCode::FORBIDDEN];
    let client = &api.client;
    let response = client
        .fetch_with_refusals(request, MAX_ANSWER, &refusals)
        .await?;
    blocked_by_page(&response)?;
    if refusals.contains(&response.status) {
        return Err(refused(response.status));
    }
    decode(&response)
}

/// Headers that describe the device and the client.
fn device_headers(device: &Device, locale: &str) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, header(&device.store_user_agent())?);
    headers.insert(ACCEPT_LANGUAGE, header(&locale.replace('_', "-"))?);
    for (name, value) in [
        ("x-dfe-client-id", "am-android-google"),
        ("x-dfe-content-filters", ""),
        ("x-dfe-encoded-targets", ENCODED_TARGETS.trim_ascii_end()),
        // Wi-Fi.
        ("x-dfe-network-type", "4"),
        ("x-dfe-phenotype", PHENOTYPE.trim_ascii_end()),
        ("x-dfe-request-params", "timeoutMs=4000"),
        ("x-dfe-userlanguages", locale),
        ("x-ad-id", ""),
        ("x-limit-ad-tracking-enabled", "false"),
    ] {
        headers.insert(HeaderName::from_static(name), header(value)?);
    }
    if let Some(operator) = device.sim_operator() {
        headers.insert("x-dfe-mccmcn", header(operator)?);
    }
    Ok(headers)
}

fn decode<R: Record>(response: &Response) -> Result<R> {
    R::decode(&response.body).map_err(|error| match error {
        Error::Parse(why) => Error::Parse(format!("unexpected answer from Google Play: {why}")),
        error => error,
    })
}

/// Error for a refusal that says nothing about the package or the account.
fn refused(status: StatusCode) -> Error {
    Error::Http {
        status: Some(status.as_u16()),
        message: format!("Google Play answered {status} without a reason"),
        source: None,
    }
}

fn missing(what: &str, step: &str) -> Error {
    Error::Parse(format!("Google Play answered the {step} without {what}"))
}

pub(super) fn content_type(response: &Response) -> &str {
    let value = response.headers.get(CONTENT_TYPE);
    value.and_then(|it| it.to_str().ok()).unwrap_or_default()
}
