//! The APIs that the app and the website of the store use.
//!
//! They are undocumented. What is written here comes from the answers for about 20 apps on
//! 2026-12-25, compared with some of the files. Xiaomi runs two stores with different apps, and an
//! `appId` of one means another app in the other.
//!
//! # Lookup
//!
//! - China: `POST https://updateinfo.market.xiaomi.com/apm/updateinfo/v2?lo=CN` with a form. The answer
//!   has three lists. `listApp` has `packageName`, `appId`, `versionName`, and `versionCode` of what the
//!   store offers. `invalidPackage` names the packages that it doesn't have, and `support64Pkgs` those
//!   that it knows, but doesn't offer for this request. Without `showUnfitnessApp`, that was also an app
//!   that the device can't run. With it, only `com.miui.calculator` and `com.android.soundrecorder` were
//!   seen there. Maybe these are for phones of Xiaomi only, but the store doesn't say so.
//! - Elsewhere: `GET https://global.app.mi.com/intl/web/api/app?packageName=<id>&lo=<country>&la=<language>`.
//!   The answer has the same fields in `app`, which is absent if the store doesn't have the package
//!   or doesn't offer it in this country.
//!
//! # Download
//!
//! `GET https://app.market.xiaomi.com/apm/download/<appId>` with a [signature](super::signature), elsewhere
//! at `global.market.xiaomi.com` without one, because that store accepts even a wrong one. The parameters
//! are the same:
//!
//! - `lo`, `la`: country and language
//! - `cpuArchitecture`, `sdk`: main ABI and API level of the device
//! - `os`, `marketVersion`: version of the system and of the app. The store demands them. Another `os` made
//!   no difference, but with `1` as `marketVersion`, the answer has an older format without `apks`.
//! - `packageName`: demanded, but not compared with the `appId`
//! - `targetVersionCode`: another version than the newest one. Only the Chinese store heeds it, and
//!   it has only versions that it still offers to some device.
//!
//! ```json
//! {
//!   "id": 77654, "packageName": "org.example", "versionName": "1.0", "versionCode": 42,
//!   "downloadCtl": 0, "fitness": 0, "obb": [],
//!   "host": "https://h3.market.xiaomi.com/",
//!   "apks": [
//!     { "module": "main", "name": "base", "type": "base",
//!       "url": "AppStore/0d72…", "hash": "<MD5>", "size": 38737008 },
//!     { "module": "main", "name": "config.arm64_v8a", "type": "arm64-v8a", … }
//!   ]
//! }
//! ```
//!
//! - An APK that needs no others has the type `standalone` and no name.
//! - If `fitness` isn't 0, the device can't run the build, and the Chinese store says why in `filterCode`:
//!   6 is the CPU, and 7 the Android version. It names the file nevertheless. `unfitnessDesc` says the
//!   same in words, but they depend on `la`.
//! - If there is nothing to download, `id` is 0. The Chinese store says in `unfitnessDesc` if that is
//!   because it doesn't have the `targetVersionCode`. These words were Chinese with `la=en` too. The
//!   global store gives no reason.
//! - Without a valid signature, the Chinese store answers with `"downloadCtl": 3` and a note about abuse in
//!   `asscMsg`. The global one has never been seen to do that.
//!
//! `url` is relative to `host`. The URLs have no signature and didn't depend on the address of the
//! client. Neither store has a price in its answers, and both deliver every file without an account.

use std::collections::BTreeSet;

use reqwest::Method;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde::de::IgnoredAny;
use url::{Url, form_urlencoded};

use super::signature::{Nonce, sign};
use crate::http::HttpClient;
use crate::json;
use crate::model::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
};
use crate::{Error, Result};

/// Longest answer. The longest one seen has 11 KB.
const MAX_ANSWER: usize = 4 << 20;

/// Country that the website falls back to too.
pub(super) const DEFAULT_COUNTRY: &str = "ID";

/// API level that no build needs, so that none is left out.
const ANY_SDK: u32 = 1000;

const OS: &str = "OS2.0";

/// Decides about the format of the answer.
const MARKET_VERSION: &str = "40007460";

/// The value of `downloadCtl` for a request that the store takes for abuse.
const REFUSED: i64 = 3;

/// Values of `filterCode`.
const NEEDS_OTHER_CPU: i64 = 6;
const NEEDS_NEWER_ANDROID: i64 = 7;

/// Part of `unfitnessDesc` if the store doesn't have the requested version. No other field tells this.
const VERSION_IS_MISSING: &str = "下载版本";

/// Where the APIs are.
#[derive(Clone, Debug)]
pub(super) struct Endpoints {
    pub(super) china_lookup: String,
    pub(super) china_download: String,
    pub(super) global_lookup: String,
    pub(super) global_download: String,
    /// Whether files may only come over `https`. Off only for the test server.
    pub(super) is_encrypted: bool,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            china_lookup: "https://updateinfo.market.xiaomi.com/apm/updateinfo/v2?lo=CN".into(),
            china_download: "https://app.market.xiaomi.com/apm/download/".into(),
            global_lookup: "https://global.app.mi.com/intl/web/api/app".into(),
            global_download: "https://global.market.xiaomi.com/apm/download/".into(),
            is_encrypted: true,
        }
    }
}

/// One of the two stores.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Region {
    China,
    Global {
        /// Code of the country in capital letters.
        country: String,
    },
}

/// An app that a store has.
pub(super) struct Listing {
    pub(super) id: u64,
    /// The newest version for any device.
    pub(super) version_name: Option<String>,
    pub(super) version_code: i64,
}

/// What the store is asked for.
#[derive(Clone, Copy)]
pub(super) struct Request<'a> {
    pub(super) app_id: &'a PackageId,
    /// [`Listing::id`] of the app.
    pub(super) id: u64,
    pub(super) region: &'a Region,
    pub(super) language: &'a str,
    /// Main ABI of the device.
    pub(super) device: Abi,
    /// API level of the device.
    pub(super) sdk: Option<u32>,
    /// `versionCode` to get instead of the newest one. The global store ignores it.
    pub(super) version: Option<i64>,
}

/// What a store answers to a request for a device.
pub(super) enum Offer {
    Build(Build),
    /// It doesn't have [`Request::version`]. Only the Chinese store says so.
    NoSuchVersion,
    /// It names no build and no known reason for that.
    Nothing,
}

/// A build that the store has for a device.
pub(super) struct Build {
    pub(super) version_name: Option<String>,
    pub(super) version_code: i64,
    /// Why the device can't run it.
    pub(super) obstacle: Option<Obstacle>,
    /// All files, or what is wrong with their description. It doesn't matter for a build that isn't
    /// chosen.
    pub(super) artifacts: Result<Vec<DownloadArtifact>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Obstacle {
    Abi,
    Sdk,
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    endpoints: Endpoints,
}

impl Api {
    pub(super) const fn new(client: HttpClient, endpoints: Endpoints) -> Self {
        Self { client, endpoints }
    }

    pub(super) const fn client(&self) -> &HttpClient {
        &self.client
    }

    /// Looks a package up.
    pub(super) async fn find(
        &self,
        app_id: &PackageId,
        region: &Region,
        language: &str,
    ) -> Result<Listing> {
        let Region::Global { country } = region else {
            return self.find_in_china(app_id).await;
        };
        if let Some(listing) = self.find_in(country, app_id, language).await? {
            return Ok(listing);
        }
        // The answer is the same for a package that the store doesn't have at all.
        let is_elsewhere = country != DEFAULT_COUNTRY
            && self
                .find_in(DEFAULT_COUNTRY, app_id, language)
                .await?
                .is_some();
        Err(if is_elsewhere {
            Error::RegionNotAvailable {
                package: app_id.clone(),
                region: Some(country.clone()),
            }
        } else {
            Error::NotFound(app_id.clone())
        })
    }

    async fn find_in_china(&self, app_id: &PackageId) -> Result<Listing> {
        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("lo", "CN")
            .append_pair("os", OS)
            .append_pair("sdk", &ANY_SDK.to_string())
            .append_pair("cpuArchitecture", Abi::Arm64V8a.as_str())
            .append_pair("packageName", app_id.as_str())
            .append_pair("versionCode", "0")
            .append_pair("showUnfitnessApp", "true")
            .finish();
        let request = self
            .client
            .request(Method::POST, url(&self.endpoints.china_lookup)?)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form);
        let response = self.client.fetch(request, MAX_ANSWER).await?;
        let answer: Updates = parse(&response.body)?;
        let mut apps = answer.list_app.unwrap_or_default().into_iter();
        if let Some(app) = apps.find(|app| app.package_name == app_id.as_str()) {
            return app.try_into();
        }
        let missing = answer.invalid_package.unwrap_or_default();
        if missing.iter().any(|package| package == app_id.as_str()) {
            return Err(Error::NotFound(app_id.clone()));
        }
        let known = answer.support64_pkgs.unwrap_or_default();
        if known.iter().any(|package| package == app_id.as_str()) {
            return Err(Error::Unsupported(format!(
                "downloading {app_id} from Xiaomi GetApps, which knows the package, but doesn't offer it here"
            )));
        }
        Err(unexpected("neither the package nor that it is missing"))
    }

    async fn find_in(
        &self,
        country: &str,
        app_id: &PackageId,
        language: &str,
    ) -> Result<Option<Listing>> {
        let mut url = url(&self.endpoints.global_lookup)?;
        url.query_pairs_mut()
            .append_pair("packageName", app_id.as_str())
            .append_pair("lo", country)
            .append_pair("la", language);
        let request = self.client.request(Method::GET, url);
        let response = self.client.fetch(request, MAX_ANSWER).await?;
        let answer: Page = parse(&response.body)?;
        let Some(app) = answer.app else {
            return Ok(None);
        };
        if app.package_name != app_id.as_str() {
            return Err(unexpected("another package"));
        }
        app.try_into().map(Some)
    }

    /// Asks for the build that the store has for a device.
    pub(super) async fn build(&self, request: Request<'_>) -> Result<Offer> {
        let (endpoint, country) = match request.region {
            Region::China => (&self.endpoints.china_download, "CN"),
            Region::Global { country } => (&self.endpoints.global_download, country.as_str()),
        };
        let mut url = url(&format!("{endpoint}{}", request.id))?;
        url.query_pairs_mut()
            .append_pair("lo", country)
            .append_pair("la", request.language)
            .append_pair("os", OS)
            .append_pair("sdk", &request.sdk.unwrap_or(ANY_SDK).to_string())
            .append_pair("cpuArchitecture", request.device.as_str())
            .append_pair("marketVersion", MARKET_VERSION)
            .append_pair("packageName", request.app_id.as_str());
        if let Some(version) = request.version {
            url.query_pairs_mut()
                .append_pair("targetVersionCode", &version.to_string());
        }
        if *request.region == Region::China {
            sign(&mut url, &Nonce::new());
        }
        let http_request = self.client.request(Method::GET, url);
        let response = self.client.fetch(http_request, MAX_ANSWER).await?;
        let answer: Delivery = parse(&response.body)?;
        answer.into_offer(request, self.endpoints.is_encrypted)
    }
}

/// Answer to a lookup in China.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Updates {
    list_app: Option<Vec<App>>,
    invalid_package: Option<Vec<String>>,
    support64_pkgs: Option<Vec<String>>,
}

/// Answer to a lookup elsewhere.
#[derive(Deserialize)]
struct Page {
    app: Option<App>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct App {
    package_name: String,
    app_id: u64,
    version_name: Option<String>,
    version_code: i64,
}

impl TryFrom<App> for Listing {
    type Error = Error;

    fn try_from(app: App) -> Result<Self> {
        if app.app_id == 0 {
            return Err(unexpected("a package without an ID"));
        }
        Ok(Self {
            id: app.app_id,
            version_name: app.version_name.filter(|name| !name.is_empty()),
            version_code: app.version_code,
        })
    }
}

/// Answer to a download request.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delivery {
    id: u64,
    package_name: Option<String>,
    version_name: Option<String>,
    #[serde(default)]
    version_code: i64,
    #[serde(default)]
    download_ctl: i64,
    assc_msg: Option<String>,
    #[serde(default)]
    fitness: i64,
    #[serde(default)]
    filter_code: i64,
    unfitness_desc: Option<String>,
    host: Option<String>,
    apks: Option<Vec<Part>>,
    obb: Option<Vec<IgnoredAny>>,
}

/// One APK of a build.
#[derive(Deserialize)]
struct Part {
    module: Option<String>,
    name: Option<String>,
    r#type: Option<String>,
    url: Option<String>,
    hash: Option<String>,
    #[serde(default)]
    size: u64,
}

impl Delivery {
    fn into_offer(self, request: Request<'_>, is_encrypted: bool) -> Result<Offer> {
        if self.download_ctl == REFUSED || self.assc_msg.is_some_and(|note| !note.is_empty()) {
            return Err(Error::BlockedByAntiBot);
        }
        if self.id == 0 {
            let reason = self.unfitness_desc.unwrap_or_default();
            // Without a requested version, the store says the same about an unknown ID.
            let is_missing = request.version.is_some() && reason.contains(VERSION_IS_MISSING);
            return Ok(if is_missing {
                Offer::NoSuchVersion
            } else {
                Offer::Nothing
            });
        }
        if self.id != request.id || self.package_name.as_deref() != Some(request.app_id.as_str()) {
            return Err(unexpected("another package"));
        }
        if self.version_code <= 0 {
            return Err(unexpected("a build without a versionCode"));
        }
        let obstacle = match (self.fitness, self.filter_code) {
            (0, _) => None,
            (_, NEEDS_OTHER_CPU) => Some(Obstacle::Abi),
            (_, NEEDS_NEWER_ANDROID) => Some(Obstacle::Sdk),
            _ => Some(Obstacle::Unknown),
        };
        let artifacts = if self.obb.is_some_and(|files| !files.is_empty()) {
            Err(Error::Unsupported(format!(
                "{} with its expansion files, which no known answer of Xiaomi GetApps describes",
                request.app_id
            )))
        } else {
            let host = self.host.unwrap_or_default();
            artifacts(&host, self.apks.unwrap_or_default(), is_encrypted)
        };
        Ok(Offer::Build(Build {
            version_name: self.version_name.filter(|name| !name.is_empty()),
            version_code: self.version_code,
            obstacle,
            artifacts,
        }))
    }
}

/// All files of a build, the APK that the others belong to first.
fn artifacts(host: &str, parts: Vec<Part>, is_encrypted: bool) -> Result<Vec<DownloadArtifact>> {
    let (main, splits): (Vec<_>, Vec<_>) = parts.into_iter().partition(Part::is_main);
    if main.len() != 1 {
        return Err(unexpected("a build without exactly one base APK"));
    }
    let is_complete = main.iter().any(|part| part.is_type("standalone"));
    if is_complete && !splits.is_empty() {
        return Err(unexpected("a complete APK with splits"));
    }
    let mut names = BTreeSet::new();
    if !splits.iter().all(|part| names.insert(part.name.clone())) {
        return Err(unexpected("two split APKs with the same name"));
    }
    let main = main.into_iter().map(|part| (ArtifactKind::Apk, part));
    let splits = splits
        .into_iter()
        .map(|part| (ArtifactKind::SplitApk, part));
    main.chain(splits)
        .map(|(kind, part)| part.into_artifact(kind, host, is_encrypted))
        .collect()
}

impl Part {
    fn is_type(&self, name: &str) -> bool {
        self.r#type.as_deref() == Some(name)
    }

    /// Whether this is the APK that can't be missing. Other modules have a base of their own.
    fn is_main(&self) -> bool {
        let is_main_module = self.module.as_deref() == Some("main");
        is_main_module && (self.is_type("standalone") || self.is_type("base"))
    }

    /// The messages don't repeat what the store says, because it could be a URL.
    fn into_artifact(
        self,
        kind: ArtifactKind,
        host: &str,
        is_encrypted: bool,
    ) -> Result<DownloadArtifact> {
        let name = self.name.filter(|name| !name.is_empty());
        if kind == ArtifactKind::SplitApk && name.is_none() {
            return Err(unexpected("a split APK without a name"));
        }
        if self.size == 0 {
            return Err(unexpected("a file without a size"));
        }
        let md5 = Checksum::from_hex(ChecksumAlgorithm::Md5, &self.hash.unwrap_or_default())
            .map_err(|_| unexpected("a file without a valid MD5"))?;
        let path = self.url.filter(|path| !path.is_empty());
        let path = path.ok_or_else(|| unexpected("a file without a URL"))?;
        let url = file_url(host, &path).ok_or_else(|| unexpected("a malformed URL of a file"))?;
        let url = DownloadUrl::parse(url.as_str())?;
        Ok(DownloadArtifact {
            kind,
            name: name.filter(|_| kind == ArtifactKind::SplitApk),
            url: if is_encrypted { url.encrypted()? } else { url },
            size: Some(self.size),
            checksums: vec![md5],
        })
    }
}

/// Appends the path of a file to the URL that the store names as the host, which can have a path too.
///
/// Every path seen is relative to it. There is no use for one that leads elsewhere, so it is refused.
fn file_url(host: &str, path: &str) -> Option<Url> {
    let mut host = Url::parse(host).ok()?;
    if !host.path().ends_with('/') {
        host.set_path(&format!("{}/", host.path()));
    }
    let is_absolute = path.starts_with("//") || Url::parse(path).is_ok();
    let path = path.strip_prefix('/').unwrap_or(path);
    if is_absolute || path.split('/').any(|part| part == "..") {
        return None;
    }
    // `Url` knows other ways to write these, such as `%2e%2e` and a backslash.
    let url = host.join(path).ok()?;
    url.as_str().starts_with(host.as_str()).then_some(url)
}

fn parse<T: serde::de::DeserializeOwned>(answer: &[u8]) -> Result<T> {
    json::parse("answer from Xiaomi GetApps", answer)
}

fn url(url: &str) -> Result<Url> {
    Url::parse(url)
        .map_err(|error| Error::Parse(format!("malformed URL of Xiaomi GetApps: {error}")))
}

fn unexpected(what: &str) -> Error {
    Error::Parse(format!("Xiaomi GetApps describes {what}"))
}
