//! The API of the TapTap app.
//!
//! It is undocumented. What is written here comes from its answers on 2026-12-25, requested from outside
//! China and compared with some of the files. The host for other countries, its version code, the paths,
//! and the parameters are those in the official app `com.taptap.global` 3.56.9. That this host accepts
//! the signature was found out by trial. The host for China, the signature, and its key are known from
//! open-source clients, and the version code for China is that of AppMarket:
//!
//! - [TaptapDownload](https://github.com/7aGiven/TaptapDownload) (GPL-3.0)
//! - [phigros-taptap-downloader](https://github.com/2doright/phigros-taptap-downloader)
//!   (GPL-3.0-or-later)
//! - [PhiInfo](https://github.com/yt6983138/PhiInfo) (AGPL-3.0)
//! - [AppMarket](https://github.com/HSSkyBoy/AppMarket) (Apache-2.0)
//!
//! # Requests
//!
//! There are two stores with the same API, one for China and one for all other countries. Every request
//! has the parameter `X-UA` in the URL, which describes the client. An old version code there is
//! rejected. The real apps also name a device and a user, but the store doesn't need that.
//!
//! Three of the four requests are signed: [`sign`] adds the time, a nonce, and an MD5 over all
//! parameters and a constant key. The store accepts a signature only once, and it was still good after 10
//! minutes, but not after 15.
//!
//! | Request | Parameters | Signed | `data` of the answer |
//! | --- | --- | --- | --- |
//! | `POST /app/v1/mini-multi-get` | `identifiers` | yes | `list` with a page, or empty |
//! | `POST /apk/v1/detail` | `id` | yes | a build that is an APK |
//! | `GET /i/app/v5/detail` | `identifier` | no | `app` with a build of split APKs |
//! | `GET /aab/v1/detail-with-device` | `id`, `abi` | yes | the same for an ABI, or only its ID |
//!
//! The last two are for games that the developer uploaded as an app bundle. Only the store for other
//! countries is known to have them.
//!
//! # Answers
//!
//! ```text
//! {
//!   "success": true,
//!   "data": {
//!     "list": [{
//!       "identifier": "<package>",
//!       "button_flag": 1,                   what the button of the page does, see `Page::check`
//!       "price": {
//!         "taptap_current": ""              text like "¥12" if it isn't free
//!       },
//!       "uri": { "google_play": "…" },
//!       "download": {                       missing for app bundles and without a file
//!         "apk_id": 1097269,
//!         "apk": {
//!           "name": "<package>-<versionCode>.apk",
//!           "version_code": 87,
//!           "version_name": "3.65",
//!           "size": 2876311,
//!           "md5": "…"
//!         },
//!         "obbs": [{ "name": "main.87.<package>.obb", "size": …, "md5": "…" }],
//!         "api_level": 21                   the lowest one that the build runs on
//!       }
//!     }]
//!   }
//! }
//! ```
//!
//! - The page of a paid game describes its file too, and so does the one of a trial version.
//! - A package name in the wrong case finds the page as well.
//! - The answers with the URLs of the files have `download` in each file, and otherwise the same as
//!   `download` here. App bundles have `aab_id` instead of `apk_id`, and `splits` with names like
//!   `<package>-<versionCode>.config.arm64_v8a.apk`. They had the same files as the page before, which
//!   isn't for a certain ABI.
//! - `native_code` isn't used, because it can be incomplete: for one game it leaves out the x86 code that
//!   the file has.
//!
//! A refusal has the status 400, 403, or 404, `"success": false`, and an error code like
//! `invalid_request` as `data.error`. That a missing login has the code `access_denied` or
//! `insufficient_scope` is what the documentation for developers says; no request needed one.

use std::collections::{BTreeSet, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest as _, Md5};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::{Url, form_urlencoded};

use crate::archive::split_for_abi;
use crate::config::TapTapRegion;
use crate::http::{HttpClient, Response, request_failed};
use crate::json;
use crate::model::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
    normalized_locale,
};
use crate::{Error, Result};

/// Key of the signature. It is public and the same for every client, so it is no secret of a user.
const KEY: &str = "PeCkE6Fu0B10Vm9BKfPfANwCUAn5POcs";

/// Longest answer. The longest one seen has 36 KB.
const MAX_ANSWER: usize = 1 << 20;

const FORM: HeaderValue = HeaderValue::from_static("application/x-www-form-urlencoded");

const REFUSALS: [StatusCode; 3] = [
    StatusCode::BAD_REQUEST,
    StatusCode::FORBIDDEN,
    StatusCode::NOT_FOUND,
];

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    /// Address of the store for China.
    pub(super) cn: String,
    /// Address of the store for all other countries.
    pub(super) global: String,
    /// Rejects the URL of a file if the connection wouldn't be encrypted.
    pub(super) secure: fn(DownloadUrl) -> Result<DownloadUrl>,
    /// The clock that the signatures are made with.
    pub(super) now: fn() -> SystemTime,
}

/// One of the two stores, asked in one language.
pub(super) struct Shop<'a> {
    api: &'a Api,
    region: TapTapRegion,
    /// Value of the parameter `X-UA`.
    client_info: String,
}

/// What the store offers for a package.
pub(super) enum Offer {
    /// An APK, perhaps with expansion files.
    Apk(Build),
    /// A base APK with splits, which depend on the device.
    Bundle(Build),
}

/// The version that the store has.
#[derive(Debug)]
pub(super) struct Build {
    id: Id,
    pub(super) version_name: Option<String>,
    pub(super) version_code: i64,
    /// Lowest API level it runs on, if the store names it.
    pub(super) min_sdk: Option<u32>,
    files: Vec<File>,
}

/// What the store answers to a request for the files of an app bundle.
#[derive(Debug)]
pub(super) enum Delivery {
    Files(Vec<DownloadArtifact>),
    /// There are none for this ABI.
    NoBuild,
    /// They belong to another build than the one that the store described before.
    Changed,
}

/// The store numbers APKs and app bundles separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Id {
    Apk(i64),
    Bundle(i64),
}

#[derive(Clone, Debug)]
struct File {
    kind: ArtifactKind,
    name: Option<String>,
    size: u64,
    md5: Checksum,
    url: Option<DownloadUrl>,
}

#[derive(Deserialize)]
struct Status {
    success: bool,
}

#[derive(Deserialize)]
struct Answer<T> {
    data: T,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
    alert: Option<Alert>,
}

/// A dialog for the user of the app.
#[derive(Deserialize)]
struct Alert {
    ok: Option<AlertButton>,
}

#[derive(Deserialize)]
struct AlertButton {
    uri: Option<String>,
}

#[derive(Deserialize)]
struct List<T> {
    list: Vec<T>,
}

#[derive(Deserialize)]
struct App<T> {
    app: T,
}

/// Whether the store offers a game. This is read before the rest, which can be missing or meaningless
/// if it doesn't.
#[derive(Deserialize)]
struct Page {
    identifier: String,
    button_flag: i64,
    price: Price,
    uri: Option<Links>,
}

#[derive(Deserialize)]
struct Price {
    taptap_current: String,
}

#[derive(Deserialize)]
struct Links {
    google_play: Option<String>,
}

/// The page of a game that was uploaded as an app bundle.
#[derive(Deserialize)]
struct BundlePage {
    identifier: String,
    price: Price,
}

#[derive(Deserialize)]
struct WithDownload {
    download: Option<Description>,
}

/// How each of the answers describes a build.
#[derive(Default, Deserialize)]
struct Description {
    apk_id: Option<i64>,
    aab_id: Option<i64>,
    apk: Option<ApkDescription>,
    splits: Option<Vec<FileDescription>>,
    obbs: Option<Vec<FileDescription>>,
    api_level: Option<u32>,
}

#[derive(Deserialize)]
struct ApkDescription {
    version_code: i64,
    version_name: String,
    size: u64,
    md5: String,
    download: Option<String>,
}

#[derive(Deserialize)]
struct FileDescription {
    name: String,
    size: u64,
    md5: String,
    download: Option<String>,
}

impl Api {
    pub(super) fn new(client: HttpClient) -> Self {
        Self {
            client,
            cn: "https://api.taptapdada.com".to_owned(),
            global: "https://api.tap.io".to_owned(),
            secure: encrypted,
            now: SystemTime::now,
        }
    }

    pub(super) const fn client(&self) -> &HttpClient {
        &self.client
    }

    /// Chooses a store, and the language of what it says.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if the locale is malformed.
    pub(super) fn shop(&self, region: TapTapRegion, locale: Option<&str>) -> Result<Shop<'_>> {
        let (version, country, language) = match region {
            TapTapRegion::Global => (356_091_000, "US", "en_US"),
            TapTapRegion::Cn => (296_121_001, "CN", "zh_CN"),
        };
        let language = match locale {
            None => language.to_owned(),
            Some(locale) => normalized_locale(locale)
                .ok_or_else(|| Error::Parse(format!("invalid locale {locale:?}")))?,
        };
        Ok(Shop {
            api: self,
            region,
            client_info: format!("V=1&PN=TapTap&VN_CODE={version}&LOC={country}&LANG={language}"),
        })
    }
}

impl Shop<'_> {
    /// What the store offers for a package, or `None` if it changed that between two requests.
    ///
    /// # Errors
    ///
    /// - [`Error::NotFound`] if it has no page
    /// - [`Error::Unsupported`] if the game isn't free or has no file
    pub(super) async fn offer(&self, app_id: &PackageId) -> Result<Option<Offer>> {
        let parameters = [("identifiers", app_id.as_str())];
        let path = "/app/v1/mini-multi-get";
        let answer = self.signed(Method::POST, path, &parameters).await?;
        // For an unknown package, the list is empty.
        let answer = answer.ok_or_else(|| {
            let what =
                "doesn't have its list of games anymore, so apkhaul needs an update for TapTap";
            refused(StatusCode::NOT_FOUND, what)
        })?;
        let pages: List<Page> = data(&answer)?;
        let at = position(&pages.list, app_id)?;
        let page = &pages.list[at];
        for page in &pages.list {
            // There is no reason for a second one, but then the first one alone proves nothing.
            if page.identifier == app_id.as_str() {
                page.check(app_id)?;
            }
        }

        let mut pages: List<WithDownload> = data(&answer)?;
        let description = pages.list.swap_remove(at).download.unwrap_or_default();
        if description.apk_id.is_some() {
            let build = self.build(description, app_id)?;
            return Ok(Some(Offer::Apk(build)));
        }
        if self.region == TapTapRegion::Cn {
            return Err(page.without_file(app_id));
        }

        let Some(answer) = self.bundle_page(app_id).await? else {
            return Ok(None);
        };
        let App { app } = data::<App<BundlePage>>(&answer)?;
        if app.identifier != app_id.as_str() {
            return Err(malformed("is about another package"));
        }
        check_free(app_id, &app.price)?;
        let App { app } = data::<App<WithDownload>>(&answer)?;
        let description = app.download.unwrap_or_default();
        if description.apk_id.is_some() {
            return Ok(None);
        }
        if description.aab_id.is_none() {
            return Err(page.without_file(app_id));
        }
        let build = self.build(description, app_id)?;
        Ok(Some(Offer::Bundle(build)))
    }

    /// The files of an APK that the store offers, the APK first, or `None` if the store has another
    /// build by now.
    pub(super) async fn apk(
        &self,
        app_id: &PackageId,
        build: &Build,
    ) -> Result<Option<Vec<DownloadArtifact>>> {
        let id = build.id.number().to_string();
        let parameters = [("id", id.as_str())];
        let answer = self.signed(Method::POST, "/apk/v1/detail", &parameters);
        let Some(answer) = answer.await? else {
            return Ok(None);
        };
        self.build(data(&answer)?, app_id)?.into_artifacts(build)
    }

    /// The files of an app bundle for an ABI. The store decides about languages and densities.
    pub(super) async fn bundle(
        &self,
        app_id: &PackageId,
        build: &Build,
        abi: Abi,
    ) -> Result<Delivery> {
        let id = build.id.number().to_string();
        // A build without native code is the same for every ABI, and the store knows no name for all.
        let abi = match abi {
            Abi::Universal => Abi::Arm64V8a,
            abi => abi,
        };
        let parameters = [("id", id.as_str()), ("abi", abi.as_str())];
        let answer = self.signed(Method::GET, "/aab/v1/detail-with-device", &parameters);
        let Some(answer) = answer.await? else {
            return Ok(Delivery::Changed);
        };
        let description: Description = data(&answer)?;
        if description.has_no_files() {
            return Ok(if description.id()? == build.id {
                Delivery::NoBuild
            } else {
                Delivery::Changed
            });
        }
        let delivered = self.build(description, app_id)?;
        // Each module with native code has a split for each ABI. Without the right one, the rest looks
        // like a game that has none and runs everywhere.
        let has_code = |build: &Build| !build.modules_for(|it| it == abi).is_empty();
        let has_no_code = !has_code(&delivered) && !has_code(build);
        let is_complete = delivered
            .modules_for(|it| it == abi)
            .is_superset(&build.modules_for(|_| true));
        Ok(match delivered.into_artifacts(build)? {
            Some(artifacts) if is_complete => Delivery::Files(artifacts),
            Some(_) if has_no_code => {
                tracing::debug!(%app_id, %abi, "the store sent no split for the ABI");
                Delivery::NoBuild
            }
            _ => Delivery::Changed,
        })
    }

    /// The page with the app bundle of a game, which is the only answer that names its ID.
    async fn bundle_page(&self, app_id: &PackageId) -> Result<Option<Vec<u8>>> {
        let mut url = self.url("/i/app/v5/detail")?;
        url.query_pairs_mut()
            .append_pair("identifier", app_id.as_str());
        let client = &self.api.client;
        let request = client.request(Method::GET, url);
        let response = client.fetch_with_refusals(request, MAX_ANSWER, &REFUSALS);
        read(response.await?)
    }

    /// Sends a signed request. Each attempt has a signature of its own, because the store doesn't
    /// accept one twice.
    async fn signed(
        &self,
        method: Method,
        path: &str,
        parameters: &[(&str, &str)],
    ) -> Result<Option<Vec<u8>>> {
        let client = &self.api.client;
        let request = || {
            let since_epoch = (self.api.now)().duration_since(UNIX_EPOCH);
            // The store tells better than an error here that the clock is wrong.
            let time = since_epoch.unwrap_or_default().as_secs();
            let parameters = sign(&self.client_info, parameters, time, &nonce());
            let mut url = self.url(path)?;
            let request = if method == Method::POST {
                let form = form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(&parameters)
                    .finish();
                let request = client.request(Method::POST, url);
                request.header(CONTENT_TYPE, FORM).body(form)
            } else {
                url.query_pairs_mut().extend_pairs(&parameters);
                client.request(method.clone(), url)
            };
            request.build().map_err(request_failed)
        };
        read(client.fetch_each(request, MAX_ANSWER, &REFUSALS).await?)
    }

    fn url(&self, path: &str) -> Result<Url> {
        let host = match self.region {
            TapTapRegion::Global => &self.api.global,
            TapTapRegion::Cn => &self.api.cn,
        };
        let mut url = Url::parse(&format!("{host}{path}"))
            .map_err(|error| Error::Parse(format!("malformed URL of the TapTap API: {error}")))?;
        url.query_pairs_mut().append_pair("X-UA", &self.client_info);
        Ok(url)
    }

    fn build(&self, description: Description, app_id: &PackageId) -> Result<Build> {
        description.into_build(app_id, self.api.secure)
    }
}

/// Reads an answer. It is `None` if the store doesn't have what the request is about.
fn read(response: Response) -> Result<Option<Vec<u8>>> {
    let status = response.status;
    // The API itself never sends one.
    if is_web_page(&response) && status != StatusCode::NOT_FOUND {
        return Err(Error::BlockedByAntiBot);
    }
    if status.is_success() {
        let Status { success } = parse(&response.body)?;
        if success {
            return Ok(Some(response.body));
        }
    }
    let Ok(Answer { data: refusal }) = parse::<Answer<Refusal>>(&response.body) else {
        return Err(refused(status, "refused the request without a reason"));
    };
    let what = match refusal.error.as_str() {
        "not_found" if status == StatusCode::NOT_FOUND => return Ok(None),
        // This isn't an `AuthRequired`, because no option could name an account.
        "access_denied" | "insufficient_scope" => "wants a login, which apkhaul can't do",
        "forbidden" if refusal.wants_update() => {
            "doesn't accept this version of its client anymore, so apkhaul needs an update for TapTap"
        }
        "forbidden" => "forbids the request",
        "invalid_request" => {
            "doesn't accept the form or the signature of the request, so apkhaul needs an update for \
             TapTap"
        }
        "invalid_time" => {
            "doesn't accept the time of the request, so the clock of this computer is probably wrong"
        }
        "replay_attacks" => "takes the request for a repeated one",
        _ => "refused the request for an unknown reason",
    };
    Err(refused(status, what))
}

fn is_web_page(response: &Response) -> bool {
    const HTML: &[u8] = b"text/html";
    let content_type = response
        .headers
        .get(CONTENT_TYPE)
        .map(HeaderValue::as_bytes);
    content_type
        .and_then(|it| it.get(..HTML.len()))
        .is_some_and(|it| it.eq_ignore_ascii_case(HTML))
}

impl Refusal {
    /// Whether the app would send its user to the page with the newest version.
    fn wants_update(&self) -> bool {
        let button = self.alert.as_ref().and_then(|alert| alert.ok.as_ref());
        let uri = button.and_then(|button| button.uri.as_deref());
        uri.is_some_and(|uri| uri.ends_with("/upgrade"))
    }
}

/// Finds the page of a package. The store ignores the case of a name, but Android doesn't.
fn position(pages: &[Page], app_id: &PackageId) -> Result<usize> {
    if let Some(at) = pages
        .iter()
        .position(|page| page.identifier == app_id.as_str())
    {
        return Ok(at);
    }
    let is_other_case = |page: &Page| page.identifier.eq_ignore_ascii_case(app_id.as_str());
    if pages.iter().all(is_other_case) {
        return Err(Error::NotFound(app_id.clone()));
    }
    Err(malformed("is about another package"))
}

impl Page {
    /// Makes sure that the store offers a file for free. The names of the numbers are those that its
    /// website has for them.
    fn check(&self, app_id: &PackageId) -> Result<()> {
        let why = match self.button_flag {
            // Download, and trial: a free test version.
            1 | 5 => return check_free(app_id, &self.price),
            // Close
            0 => return Err(self.without_file(app_id)),
            // Purchase
            2 => return Err(not_free(app_id)),
            // Reserve, and reserved
            3 | 4 => "can only be pre-registered at TapTap, because it isn't released yet",
            // TestFlight, and iTunes
            6 | 7 => "is only for iOS at TapTap",
            other => return Err(malformed(&format!("has the unknown state {other}"))),
        };
        Err(Error::Unsupported(format!("{app_id} {why}")))
    }

    fn without_file(&self, app_id: &PackageId) -> Error {
        let link = self.uri.as_ref().and_then(|uri| uri.google_play.as_ref());
        let what = if link.is_some_and(|link| !link.is_empty()) {
            "only links to Google Play for"
        } else {
            "has a page, but no file to download for"
        };
        Error::Unsupported(format!("TapTap {what} {app_id}"))
    }
}

fn check_free(app_id: &PackageId, price: &Price) -> Result<()> {
    let price = &price.taptap_current;
    let mut digits = price.chars().filter(|it| it.is_numeric()).peekable();
    let is_zero = digits.peek().is_some() && digits.all(|it| it == '0');
    if price.is_empty() || is_zero {
        Ok(())
    } else {
        Err(not_free(app_id))
    }
}

fn not_free(app_id: &PackageId) -> Error {
    Error::Unsupported(format!(
        "{app_id} isn't free at TapTap, and only free games can be downloaded"
    ))
}

impl Id {
    const fn number(self) -> i64 {
        match self {
            Self::Apk(id) | Self::Bundle(id) => id,
        }
    }
}

impl Description {
    fn id(&self) -> Result<Id> {
        match (self.apk_id, self.aab_id) {
            (Some(id), _) if id > 0 => Ok(Id::Apk(id)),
            (None, Some(id)) if id > 0 => Ok(Id::Bundle(id)),
            _ => Err(malformed("has no valid ID of the build")),
        }
    }

    fn has_no_files(&self) -> bool {
        let is_empty = |files: &Option<Vec<_>>| files.as_ref().is_none_or(Vec::is_empty);
        self.apk.is_none() && is_empty(&self.splits) && is_empty(&self.obbs)
    }

    fn into_build(
        self,
        app_id: &PackageId,
        secure: fn(DownloadUrl) -> Result<DownloadUrl>,
    ) -> Result<Build> {
        let id = self.id()?;
        let apk = self
            .apk
            .ok_or_else(|| malformed("doesn't describe the APK"))?;
        if apk.version_code < 1 {
            return Err(malformed("has no valid versionCode"));
        }
        let file = |kind, name, size, md5: &str, url: Option<String>| {
            if size == 0 {
                return Err(malformed("has no valid size of a file"));
            }
            let url = url.map(|url| DownloadUrl::parse(&url).and_then(secure));
            Ok(File {
                kind,
                name,
                size,
                md5: Checksum::from_hex(ChecksumAlgorithm::Md5, md5)
                    .map_err(|_| malformed("has no valid MD5 of a file"))?,
                url: url.transpose()?,
            })
        };
        let base = file(ArtifactKind::Apk, None, apk.size, &apk.md5, apk.download)?;
        let mut files = vec![base];
        for split in self.splits.unwrap_or_default() {
            let name = split_name(&split.name, app_id, apk.version_code);
            files.push(file(
                ArtifactKind::SplitApk,
                Some(name?),
                split.size,
                &split.md5,
                split.download,
            )?);
        }
        for obb in self.obbs.unwrap_or_default() {
            if obb.name.is_empty() {
                return Err(malformed("has an expansion file without a name"));
            }
            files.push(file(
                ArtifactKind::Obb,
                Some(obb.name),
                obb.size,
                &obb.md5,
                obb.download,
            )?);
        }
        let mut names = HashSet::new();
        if !files
            .iter()
            .all(|file| names.insert((file.kind, &file.name)))
        {
            return Err(malformed("has two files with the same name"));
        }
        Ok(Build {
            id,
            version_name: Some(apk.version_name).filter(|name| !name.is_empty()),
            version_code: apk.version_code,
            min_sdk: self.api_level.filter(|level| *level > 0),
            files,
        })
    }
}

/// `config.arm64_v8a` for `<package>-<versionCode>.config.arm64_v8a.apk`, which is what other stores
/// and the installer call the split.
fn split_name(name: &str, app_id: &PackageId, version_code: i64) -> Result<String> {
    let name = name.strip_suffix(".apk").unwrap_or(name);
    let prefix = format!("{app_id}-{version_code}.");
    let name = name.strip_prefix(&prefix).unwrap_or(name);
    if name.is_empty() {
        return Err(malformed("has a split APK without a name"));
    }
    Ok(name.to_owned())
}

impl Build {
    /// Modules that have a split for one of the ABIs.
    fn modules_for(&self, is_wanted: impl Fn(Abi) -> bool) -> BTreeSet<&str> {
        let splits = self.files.iter().filter_map(File::split_for_abi);
        splits
            .filter(|(_, abi)| is_wanted(*abi))
            .map(|(module, _)| module)
            .collect()
    }

    /// The files, or `None` if they aren't those of the build that the store described before.
    ///
    /// Only the splits for ABIs of an app bundle can be others, because the description isn't for a
    /// certain one.
    fn into_artifacts(self, described: &Self) -> Result<Option<Vec<DownloadArtifact>>> {
        let is_same_version = self.id == described.id
            && self.version_code == described.version_code
            && self.version_name == described.version_name;
        let is_bundle = matches!(self.id, Id::Bundle(_));
        let all_are_in = |files: &[File], others: &[File]| {
            files.iter().all(|file| {
                let mut others = others.iter();
                let other = others.find(|it| (it.kind, &it.name) == (file.kind, &file.name));
                other.map_or(is_bundle && file.split_for_abi().is_some(), |other| {
                    (other.size, &other.md5) == (file.size, &file.md5)
                })
            })
        };
        let is_same = is_same_version
            && all_are_in(&self.files, &described.files)
            && all_are_in(&described.files, &self.files);
        if !is_same {
            return Ok(None);
        }
        let files = self.files.into_iter().map(File::into_artifact);
        files.collect::<Result<_>>().map(Some)
    }
}

impl File {
    /// The module and the ABI if it is a split for one ABI.
    fn split_for_abi(&self) -> Option<(&str, Abi)> {
        let name = self.name.as_deref()?;
        (self.kind == ArtifactKind::SplitApk).then(|| split_for_abi(name))?
    }

    fn into_artifact(self) -> Result<DownloadArtifact> {
        Ok(DownloadArtifact {
            kind: self.kind,
            name: self.name,
            url: self.url.ok_or_else(|| malformed("has no URL of a file"))?,
            size: Some(self.size),
            checksums: vec![self.md5],
        })
    }
}

/// Adds the time, the nonce, and the signature to the parameters of a request.
pub(super) fn sign(
    client_info: &str,
    parameters: &[(&str, &str)],
    time: u64,
    nonce: &str,
) -> Vec<(String, String)> {
    let time = time.to_string();
    let mut parameters = parameters.to_vec();
    parameters.extend([("time", time.as_str()), ("nonce", nonce)]);
    parameters.sort_unstable();
    let mut hash = Md5::new();
    // The values as they are, before they are encoded for the URL or the form.
    hash.update(format!("X-UA={client_info}"));
    for (name, value) in &parameters {
        hash.update(format!("&{name}={value}"));
    }
    hash.update(KEY);
    let signature: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    parameters.push(("sign", &signature));
    parameters
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// Five random digits and lowercase letters.
fn nonce() -> String {
    std::iter::repeat_with(|| fastrand::u32(..36))
        .filter_map(|digit| char::from_digit(digit, 36))
        .take(5)
        .collect()
}

/// Requires an encrypted connection: an MD5 alone doesn't protect a file from somebody in between.
fn encrypted(url: DownloadUrl) -> Result<DownloadUrl> {
    if url.expose().scheme() == "https" {
        Ok(url)
    } else {
        Err(malformed("has an unencrypted URL of a file"))
    }
}

fn data<T: DeserializeOwned>(answer: &[u8]) -> Result<T> {
    parse::<Answer<T>>(answer).map(|answer| answer.data)
}

fn parse<T: DeserializeOwned>(answer: &[u8]) -> Result<T> {
    json::parse("answer from TapTap", answer)
}

/// Error about a refusal. It doesn't repeat what the store says.
fn refused(status: StatusCode, what: &str) -> Error {
    Error::Http {
        status: Some(status.as_u16()),
        message: format!("TapTap {what}"),
        source: None,
    }
}

fn malformed(why: &str) -> Error {
    Error::Parse(format!("the answer from TapTap {why}"))
}
