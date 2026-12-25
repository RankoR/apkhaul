//! Google Play, through the private API of its Android app.
//!
//! The protocol is the one of `gpapi` 6.1.0 (<https://github.com/EFForg/rs-google-play>): a virtual
//! device registers itself and logs in to an account of the user, and what the store offers depends
//! on both. A login stays in memory only, so every run of the program registers a new device.

mod auth;
mod delivery;
mod device;
mod proto;
mod session;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use async_trait::async_trait;
use reqwest::header::HeaderValue;
use reqwest::{ClientBuilder, StatusCode};
use tokio::sync::Mutex;
use url::Url;

pub use auth::exchange_oauth_token;

use crate::config::{Config, GOOGLE_PLAY, GooglePlayConfig};
use crate::http::{HttpClient, Response};
use crate::model::{
    Abi, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo,
    VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use auth::Account;
use delivery::{Package, find_abis};
use device::{Device, Devices};
use session::{Api, Failure, Session, content_type};

const ENDPOINT: &str = "https://android.clients.google.com";
/// The app that signs in on a phone.
const PLAY_SERVICES: &str = "com.google.android.gms";
const FORM: HeaderValue = HeaderValue::from_static("application/x-www-form-urlencoded");

/// The Google Play store.
///
/// It needs an account, see [`GooglePlayConfig`]. The options come from
/// [`Config::google_play`](crate::config::Config::google_play).
///
/// - Only free apps are supported. Requesting the files of one adds it to the library of the account,
///   as an installation would.
/// - Google Play decides by the device what it offers. The ABIs and the API level of a query are
///   therefore those that the device claims to have, and a package that doesn't fit is an
///   [`Error::Unsupported`].
/// - A version can be requested only by its `versionCode`, and the country is that of the account.
/// - A package with split APKs is an [`Error::Unsupported`] if
///   [`split_apk`](GooglePlayConfig::split_apk) is off, because the base APK alone can't be
///   installed. An expansion file that is left out is logged as a warning.
/// - If Google rejects the token or the session, or the terms of service aren't accepted, every further
///   query for the same device fails with the same [`Error::AuthRequired`] and without a request. To
///   try again, create another value. Other sign-in errors are tried again with the next query, which
///   registers another device.
pub struct GooglePlay {
    /// For the files, which are on another host and need no credentials.
    client: HttpClient,
    api: Api,
    options: GooglePlayConfig,
    devices: Devices,
    logins: Mutex<Vec<Login>>,
}

/// What came of a login, and what it was for.
struct Login {
    device: Device,
    locale: String,
    /// The session, or why the store rejects the account.
    session: Result<Arc<Session>, String>,
}

impl GooglePlay {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = GOOGLE_PLAY;

    /// Sets up the store with the options in `config`. `client` is the one that
    /// [`HttpClient::for_store`] returns for `google-play`; the requests to the store share its
    /// limits.
    ///
    /// Missing credentials are an error only when they are needed.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidConfig`] if the device is unknown or malformed, or another option is
    /// - [`Error::Io`] if the device properties file can't be read
    pub fn new(config: &Config, client: HttpClient) -> Result<Self> {
        Self::build(endpoint()?, ClientBuilder::new, config, client)
    }

    fn build(
        endpoint: Url,
        builder: impl Fn() -> ClientBuilder,
        config: &Config,
        client: HttpClient,
    ) -> Result<Self> {
        let options = config.google_play.clone();
        if normalized_locale(&options.locale).is_none() {
            let locale = &options.locale;
            return Err(Error::InvalidConfig(format!("invalid locale {locale:?}")));
        }
        Ok(Self {
            api: Api::new(endpoint, builder, config, &client)?,
            client,
            devices: Devices::from_config(&options)?,
            options,
            logins: Mutex::new(Vec::new()),
        })
    }

    /// Returns a login for the device, and whether it is an old one.
    async fn log_in(&self, device: &Device, locale: &str) -> Result<(Arc<Session>, bool)> {
        let account = Account::from_config(&self.options)?;
        // Held during the login, so that parallel queries wait for one instead of making more.
        let mut logins = self.logins.lock().await;
        let known = logins
            .iter()
            .find(|login| login.device == *device && login.locale == locale);
        if let Some(login) = known {
            return match &login.session {
                Ok(session) => Ok((Arc::clone(session), true)),
                Err(reason) => Err(Error::AuthRequired(reason.clone())),
            };
        }
        let login = Session::log_in(&self.api, &account, &self.options, device, locale).await;
        let session = match login {
            Ok(session) => Ok(Arc::new(session)),
            // Each attempt registers another device, and a list of packages would make many.
            Err(Failure::Rejected(reason)) => Err(reason),
            Err(Failure::Other(error)) => return Err(error),
        };
        logins.push(Login {
            device: device.clone(),
            locale: locale.to_owned(),
            session: session.clone(),
        });
        let session = session.map_err(Error::AuthRequired)?;
        Ok((session, false))
    }

    /// Stops using a session. Without a reason, the next query logs in again.
    async fn end(&self, session: &Arc<Session>, reason: Option<String>) {
        let mut logins = self.logins.lock().await;
        let place = logins
            .iter()
            .position(|login| matches!(&login.session, Ok(it) if Arc::ptr_eq(it, session)));
        // Otherwise a parallel query was faster.
        if let Some(place) = place {
            match reason {
                Some(reason) => logins[place].session = Err(reason),
                None => drop(logins.swap_remove(place)),
            }
        }
    }

    async fn find_package(
        &self,
        app_id: &PackageId,
        version: Option<i64>,
        device: &Device,
        locale: &str,
    ) -> Result<Package> {
        loop {
            let (session, is_old) = self.log_in(device, locale).await?;
            let reason = match session.find_package(app_id, version, &self.options).await {
                Ok(package) => return Ok(package),
                Err(Failure::Rejected(reason)) => reason,
                Err(Failure::Other(error)) => return Err(error),
            };
            // Auth tokens expire, and an AAS token is what a new one can be requested with.
            if is_old && self.options.aas_token.is_some() {
                self.end(&session, None).await;
            } else {
                self.end(&session, Some(reason.clone())).await;
                return Err(Error::AuthRequired(reason));
            }
        }
    }
}

#[async_trait]
impl Store for GooglePlay {
    fn id(&self) -> &'static str {
        GOOGLE_PLAY
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TrustLevel::OfficialStore,
            list_versions: false,
            version_name: false,
            version_code: true,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported(
            "listing the versions of a package in Google Play".into(),
        ))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let version = requested_version(query)?;
        let locale = query.locale.as_ref().unwrap_or(&self.options.locale);
        let locale = normalized_locale(locale)
            .ok_or_else(|| Error::Parse(format!("invalid locale {locale:?}")))?;
        let device = self.devices.for_query(&query.abis, query.target_sdk)?;
        let package = self.find_package(app_id, version, &device, &locale).await?;

        // The device already limits what Google delivers, but nothing in the answer says so.
        let abis = find_abis(&self.client, &package.artifacts).await?;
        let runs = |abi: &Abi| abis.contains(abi) || abis.contains(&Abi::Universal);
        if !query.abis.is_empty() && !abis.is_empty() && !query.abis.iter().any(runs) {
            return Err(Error::ArchNotAvailable {
                package: app_id.clone(),
                requested: query.abis.clone(),
            });
        }
        Ok(ResolvedRelease {
            source: GOOGLE_PLAY.to_owned(),
            package_id: app_id.clone(),
            version_name: package.version_name,
            trust_level: TrustLevel::OfficialStore,
            variants: vec![ReleaseVariant {
                version_code: Some(package.version_code),
                abis,
                artifacts: package.artifacts,
            }],
        })
    }
}

/// The `versionCode` that a query pins, once it is clear that the store can answer the query.
fn requested_version(query: &ResolveQuery) -> Result<Option<i64>> {
    let unsupported = |what: &str| Err(Error::Unsupported(format!("{what} in Google Play")));
    if query.all_variants {
        return unsupported("requesting all variants of a version");
    }
    if query.region.is_some() {
        return unsupported("choosing the country, which is that of the account,");
    }
    match query.version {
        VersionQuery::Latest => Ok(None),
        VersionQuery::VersionName(_) => unsupported("requesting a version by its name"),
        VersionQuery::VersionCode(code) if code > 0 => Ok(Some(code)),
        VersionQuery::VersionCode(code) => Err(Error::Parse(format!(
            "a versionCode must be positive, not {code}"
        ))),
    }
}

/// `en_US` for `en-US` or `en_US`, or `None` for something that isn't a locale.
fn normalized_locale(locale: &str) -> Option<String> {
    let parts: Vec<_> = locale.split(['-', '_']).collect();
    let is_part = |part: &&str| {
        matches!(part.len(), 1..=8) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    let is_language =
        matches!(parts[0].len(), 2 | 3) && parts[0].bytes().all(|byte| byte.is_ascii_alphabetic());
    (is_language && parts.len() <= 4 && parts.iter().all(is_part)).then(|| parts.join("_"))
}

fn endpoint() -> Result<Url> {
    ENDPOINT.parse().map_err(malformed_url)
}

fn malformed_url(error: url::ParseError) -> Error {
    Error::Parse(format!("malformed URL of Google Play: {error}"))
}

/// A header with a value from the configuration, which must not be secret.
fn header(value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value).map_err(|_| {
        Error::InvalidConfig(format!(
            "a device property has letters that can't be sent in a header: {value:?}"
        ))
    })
}

/// A header that identifies the device or the account. An error must not repeat the value.
fn hidden_header(name: &str, value: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(value).map_err(|_| {
        Error::Parse(format!(
            "malformed value for the header {name} of Google Play"
        ))
    })?;
    value.set_sensitive(true);
    Ok(value)
}

/// Fails if a response is a web page. The store itself never answers with one, but what is in front
/// of it does if it takes the client for a bot.
fn blocked_by_page(response: &Response) -> Result<()> {
    let is_page = content_type(response).starts_with("text/html");
    if is_page && response.status != StatusCode::NOT_FOUND {
        return Err(Error::BlockedByAntiBot);
    }
    Ok(())
}
