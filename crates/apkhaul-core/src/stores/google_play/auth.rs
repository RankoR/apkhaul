//! Exchanges tokens at the endpoint that signs in to Google accounts.

use reqwest::header::{CONTENT_TYPE, HeaderName, USER_AGENT};
use reqwest::{ClientBuilder, Method, RequestBuilder, StatusCode};
use url::Url;
use url::form_urlencoded::Serializer;

use super::device::Device;
use super::session::{Api, Failure};
use super::{FORM, PLAY_SERVICES, blocked_by_page, endpoint, header, hidden_header};
use crate::config::{Config, GOOGLE_PLAY, GooglePlayConfig, Secret};
use crate::http::{HttpClient, Response, RetryPolicy};
use crate::{Error, Result};

const APP: HeaderName = HeaderName::from_static("app");
/// The certificate that Google signs its own apps with.
const SIGNATURE: &str = "38918a453d07199354f8b19af05ec6562ced5788";
/// An answer has a few short lines.
const MAX_ANSWER: usize = 64 << 10;

/// How Google rejects a token or an email.
const REJECTED: [StatusCode; 2] = [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN];

/// Credentials that a login starts with.
#[derive(Clone, Debug)]
pub(super) enum Account {
    /// A new auth token has to be requested.
    Aas { email: String, token: Secret },
    /// The user got an auth token elsewhere.
    Auth(Secret),
}

impl Account {
    pub(super) fn from_config(config: &GooglePlayConfig) -> Result<Self> {
        if let Some(token) = &config.aas_token {
            let email = config.email.clone().filter(|email| !email.is_empty());
            return email.map_or_else(
                || {
                    Err(Error::AuthRequired(
                        "the AAS token for Google Play needs the email of its account from the \
                         same place (GOOGLE_EMAIL, or `email` in [stores.google-play])"
                            .into(),
                    ))
                },
                |email| {
                    let token = token.clone();
                    Ok(Self::Aas { email, token })
                },
            );
        }
        config.auth_token.clone().map(Self::Auth).ok_or_else(|| {
            Error::AuthRequired(
                "Google Play needs an account: set an email and an AAS token (GOOGLE_EMAIL and \
                 GOOGLE_AAS_TOKEN, or `email` and `aas_token` in [stores.google-play]), or an auth \
                 token (GOOGLE_AUTH_TOKEN or `auth_token`)"
                    .into(),
            )
        })
    }
}

/// Exchanges the OAuth token of a browser login for an AAS token, which stays valid and can be
/// configured for [`GooglePlay`](super::GooglePlay).
///
/// The OAuth token is the `oauth_token` cookie that <https://accounts.google.com/EmbeddedSetup>
/// sets after the login. Google accepts it only once, so the request isn't repeated if it fails.
///
/// # Errors
///
/// - [`Error::AuthRequired`] if Google rejects the token or the email
/// - [`Error::Parse`] if the answer has no token
/// - [`Error::InvalidConfig`] and [`Error::Http`] if the request can't be sent or fails
pub async fn exchange_oauth_token(
    config: &Config,
    email: &str,
    oauth_token: &Secret,
) -> Result<Secret> {
    let builder = ClientBuilder::new;
    exchange_at(endpoint()?, builder, config, email, oauth_token).await
}

pub(super) async fn exchange_at(
    endpoint: Url,
    builder: impl Fn() -> ClientBuilder,
    config: &Config,
    email: &str,
    oauth_token: &Secret,
) -> Result<Secret> {
    let once = RetryPolicy {
        max_retries: 0,
        ..RetryPolicy::default()
    };
    let client = HttpClient::build(builder(), config, GOOGLE_PLAY, once)?;
    let api = Api::new(endpoint, builder, config, &client)?;
    let form = [
        ("Email", email),
        ("Token", oauth_token.expose()),
        ("service", "ac2dm"),
        ("add_account", "1"),
        ("ACCESS_TOKEN", "1"),
        ("get_accountid", "1"),
        ("droidguard_results", "null"),
        ("google_play_services_version", "19629032"),
        ("sdk_version", "28"),
        ("device_country", "us"),
        ("lang", "en"),
        ("callerPkg", PLAY_SERVICES),
        ("callerSig", SIGNATURE),
    ];
    let request = api
        .sign_in
        .request(Method::POST, api.url("auth")?)
        // The service that does this on a phone sends an empty one.
        .header(USER_AGENT, "")
        .header(APP, PLAY_SERVICES)
        .header(CONTENT_TYPE, FORM)
        .body(Serializer::new(String::new()).extend_pairs(form).finish());
    let response = api
        .sign_in
        .fetch_with_refusals(request, MAX_ANSWER, &REJECTED)
        .await?;
    Ok(token(&response, "Token", "OAuth token")?)
}

/// Requests an auth token for the store.
pub(super) async fn request_auth_token(
    api: &Api,
    device: &Device,
    device_id: &str,
    email: &str,
    aas_token: &Secret,
) -> Result<Secret, Failure> {
    let request = auth_token_request(api, device, device_id, email, aas_token)?;
    let response = api
        .sign_in
        .fetch_with_refusals(request, MAX_ANSWER, &REJECTED)
        .await?;
    token(&response, "Auth", "AAS token")
}

pub(super) fn auth_token_request(
    api: &Api,
    device: &Device,
    device_id: &str,
    email: &str,
    aas_token: &Secret,
) -> Result<RequestBuilder> {
    let form = [
        ("Email", email),
        ("Token", aas_token.expose()),
        ("androidId", device_id),
        ("app", "com.android.vending"),
        (
            "service",
            "oauth2:https://www.googleapis.com/auth/googleplay",
        ),
        ("oauth2_foreground", "1"),
        ("token_request_options", "CAA4AVAB"),
        ("check_email", "1"),
        ("system_partition", "1"),
        ("google_play_services_version", device.get("GSF.version")),
        ("sdk_version", device.sdk()),
        ("device_country", "us"),
        ("lang", "en"),
        ("client_sig", SIGNATURE),
        ("callerPkg", PLAY_SERVICES),
        ("callerSig", SIGNATURE),
    ];
    // gpapi sends the form as a query, but a token doesn't belong into a URL.
    Ok(api
        .sign_in
        .request(Method::POST, api.url("auth")?)
        .header(USER_AGENT, header(&device.auth_user_agent())?)
        .header(APP, PLAY_SERVICES)
        .header("device", hidden_header("device", device_id)?)
        .header(CONTENT_TYPE, FORM)
        .body(Serializer::new(String::new()).extend_pairs(form).finish()))
}

/// Reads a token from the `key=value` lines of an answer. Nothing of the answer may get into an error
/// except a code for the reason, because it can have other tokens.
fn token(response: &Response, name: &str, sent: &str) -> Result<Secret, Failure> {
    blocked_by_page(response)?;
    let body = String::from_utf8_lossy(&response.body);
    let value = |name: &str| {
        let mut pairs = body.lines().filter_map(|line| line.split_once('='));
        pairs.find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value))
    };
    if REJECTED.contains(&response.status) || value("Error").is_some() {
        let reason = match value("Error") {
            Some("BadAuthentication") => {
                return Err(Failure::Rejected(format!(
                    "Google rejects the {sent}: it is wrong, expired, or of another account"
                )));
            }
            // By its name, a passing problem and nothing that the user can correct.
            Some("ServiceUnavailable") => {
                return Err(Error::Http {
                    status: Some(response.status.as_u16()),
                    message: format!("Google can't check the {sent} at the moment"),
                    source: None,
                }
                .into());
            }
            // It may concern the account. We know of no list of the codes for this endpoint.
            Some(code) if code.len() <= 40 && code.bytes().all(|it| it.is_ascii_alphabetic()) => {
                format!("the account may need attention in a browser ({code})")
            }
            _ => "the account may need attention in a browser".to_owned(),
        };
        let message = format!("Google rejects the {sent}: {reason}");
        return Err(Error::AuthRequired(message).into());
    }
    let token = value(name)
        .ok_or_else(|| Error::Parse(format!("Google answered the {sent} without a new token")))?;
    let malformed = || Error::Parse(format!("Google answered the {sent} with a malformed token"));
    Ok(token.parse().map_err(|_| malformed())?)
}
