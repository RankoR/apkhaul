//! The API of the Aptoide app.
//!
//! It is undocumented. What is written here comes from the answers for about 15 apps on 2026-12-25,
//! compared with some of the files, and the device description from the source of
//! [the app](https://github.com/Aptoide/aptoide-client-v8). All answers are JSON:
//!
//! - `app/getMeta` describes one upload: the one with `app_id`, or the one that the store prefers for
//!   `package_name` and, if given, `vercode`. It ignores a `vername`.
//! - `listAppVersions` lists the uploads for `package_name`, but only one for each `versionName`.
//!   Trusted ones come first, and there are at most 50 in an answer, or 3 without a `limit`. The
//!   store skips `offset` entries only after it has removed the duplicates, so the next offset is the
//!   number of entries received so far. Nothing says how many there are.
//! - `app/getDynamicSplits` lists the feature modules and asset packs of the upload whose base APK has
//!   the MD5 `apk_md5sum`, each with splits of its own. `app/getMeta` doesn't mention them.
//!
//! Without `aab=1`, the store leaves out every package with split APKs.
//!
//! `q` describes the device as `myCPU=<abi>&maxSdk=<API level>&myDensity=<dpi>` in Base64. All parts
//! are optional. The store then leaves out what the device can't run and chooses the splits for it.
//! With several ABIs, it may choose the splits for a less preferred one, so only one is sent. For what
//! `q` doesn't say, the splits are arbitrary ones, but there is one of each type.
//!
//! With `myDensity`, the store also leaves out some uploads that a device with this screen can run very
//! well: Brawl Stars 63.286 is there for 320 dpi and without a density, but not for 480 or 640. So
//! uploads have to be looked for without it.
//!
//! For an `app_id`, `q` only chooses among the splits of this upload. If no split for an ABI fits, the
//! answer has another one. If none for the density does, it can be missing: the same Brawl Stars has
//! no such split for 480 dpi, although it is among the `required_split_types`.
//!
//! `country` is a country code. Without it, the store goes by the IP address.
//!
//! | Status | Code | Meaning |
//! | --- | --- | --- |
//! | `404` | `APP-1` | no such package, version, or upload, or none for the device |
//! | `403` | `APP-10` | not available in the country; the list is just empty |
//!
//! The URL of a file is one of Aptoide's servers, which may redirect to Google's. For a file that is
//! gone, it redirects to a page about the Aptoide app. Every file comes with its size and MD5.

use std::collections::BTreeSet;

use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use url::Url;

use crate::http::{HttpClient, Response};
use crate::json;
use crate::model::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
    TrustLevel,
};
use crate::{Error, Result};

const URL: &str = "https://ws75.aptoide.com/api/7/";

/// Longest answer. The longest one seen has 60 KB.
const MAX_ANSWER: usize = 4 << 20;

/// Most entries that the store puts into one answer.
const PAGE: usize = 50;

/// Highest `versionCode` that the store accepts in a request. It probably has no uploads with higher
/// ones.
const MAX_VERSION_CODE: i64 = i32::MAX as i64;

/// Density in dpi of a usual screen. Android scales the images on other ones.
const DENSITY: u32 = 480;

/// What the store is asked about.
#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub(super) app_id: &'a PackageId,
    /// Two capital letters.
    pub(super) country: Option<&'a str>,
    pub(super) device: Device,
}

/// The device that a package is for. Without any restriction, the store has everything.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Device {
    /// [`Abi::Universal`] is a device that runs no native code at all.
    pub(super) abi: Option<Abi>,
    pub(super) sdk: Option<u32>,
}

/// Which upload of a package.
#[derive(Clone, Copy)]
pub(super) enum Pick {
    /// The one that the store prefers.
    Latest,
    VersionCode(i64),
    Id(u64),
    /// Like `Id`, but with the images for a usual screen. The split for them is missing if none fits.
    IdForScreen(u64),
}

/// A version that somebody uploaded.
#[derive(Clone, Debug)]
pub(super) struct Version {
    pub(super) id: u64,
    pub(super) name: Option<String>,
    pub(super) code: i64,
    pub(super) trust_level: TrustLevel,
    /// ABIs that the base APK has native code for. If there are none, it has no native code, or it is
    /// in split APKs, or the store doesn't know.
    pub(super) base_abis: Vec<Abi>,
}

/// An upload with its files.
pub(super) struct Upload {
    pub(super) version: Version,
    /// The files, or what is wrong with them. This matters only if the upload is chosen.
    pub(super) files: Result<Files>,
}

/// What `app/getMeta` says about the files of an upload.
pub(super) struct Files {
    /// The base APK first.
    pub(super) artifacts: Vec<DownloadArtifact>,
    /// MD5 of the base APK.
    pub(super) base: Checksum,
    /// What the splits are for: `ABI`, `DENSITY`, or `LOCALE`.
    pub(super) split_types: BTreeSet<String>,
    /// Whether there is a split of each type that the app needs.
    pub(super) is_complete: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    pub(super) url: String,
}

#[derive(Deserialize)]
struct Answer<T> {
    info: Info,
    #[serde(alias = "list")]
    data: T,
}

#[derive(Deserialize)]
struct Info {
    status: String,
}

#[derive(Deserialize)]
struct Refusal {
    errors: Vec<RefusalReason>,
}

#[derive(Deserialize)]
struct RefusalReason {
    code: String,
}

/// An entry of the list. What it says about files isn't read, so that a mistake there doesn't hide the
/// other versions.
#[derive(Deserialize)]
struct Entry {
    id: u64,
    package: String,
    file: About,
}

#[derive(Deserialize)]
struct App {
    id: u64,
    package: String,
    file: BaseApk,
    aab: Option<Bundle>,
    obb: Option<Expansions>,
    /// Always null in the answers seen. According to its name, it is about a price.
    pay: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct BaseApk {
    #[serde(flatten)]
    about: About,
    path: Option<String>,
    md5sum: Option<String>,
    filesize: Option<u64>,
}

#[derive(Deserialize)]
struct About {
    vername: Option<String>,
    vercode: i64,
    hardware: Option<Hardware>,
    malware: Option<Malware>,
}

#[derive(Deserialize)]
struct Hardware {
    /// Lowest API level.
    sdk: Option<u32>,
    cpus: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Malware {
    rank: Option<String>,
}

#[derive(Deserialize)]
struct Bundle {
    required_split_types: Option<Vec<String>>,
    splits: Option<Vec<Split>>,
}

#[derive(Deserialize)]
struct Split {
    name: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    path: Option<String>,
    md5sum: Option<String>,
    filesize: Option<u64>,
}

#[derive(Deserialize)]
struct Module {
    #[serde(flatten)]
    apk: Split,
    delivery_types: Option<Vec<String>>,
    splits: Option<Vec<Split>>,
}

#[derive(Deserialize)]
struct Expansions {
    main: Option<Expansion>,
    patch: Option<Expansion>,
}

#[derive(Deserialize)]
struct Expansion {
    filename: Option<String>,
    path: Option<String>,
    md5sum: Option<String>,
    filesize: Option<u64>,
}

impl Device {
    /// Value of `q`. `+` and `/`, which the app replaces in it, can't occur.
    fn describe(self, density: Option<u32>) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(density) = density {
            parts.push(format!("myDensity={density}"));
        }
        if let Some(abi) = self.abi {
            // The store doesn't know this ABI, so only packages without native code are left.
            let name = if abi == Abi::Universal {
                "none"
            } else {
                abi.as_str()
            };
            parts.push(format!("myCPU={name}"));
        }
        if let Some(sdk) = self.sdk {
            parts.push(format!("maxSdk={sdk}"));
        }
        (!parts.is_empty()).then(|| BASE64_STANDARD_NO_PAD.encode(parts.join("&")))
    }
}

impl Api {
    pub(super) fn new(client: HttpClient) -> Self {
        Self::at(client, URL)
    }

    pub(super) fn at(client: HttpClient, url: impl Into<String>) -> Self {
        let url = url.into();
        Self { client, url }
    }

    pub(super) const fn client(&self) -> &HttpClient {
        &self.client
    }

    /// Asks for an upload. There is none if the store doesn't have it or if it isn't for the device.
    pub(super) async fn upload(&self, target: Target<'_>, pick: Pick) -> Result<Option<Upload>> {
        let package = ("package_name", target.app_id.to_string());
        let mut density = None;
        let what = match pick {
            Pick::Latest => vec![package],
            Pick::VersionCode(code) if !(0..=MAX_VERSION_CODE).contains(&code) => return Ok(None),
            Pick::VersionCode(code) => vec![package, ("vercode", code.to_string())],
            Pick::Id(id) => vec![("app_id", id.to_string())],
            Pick::IdForScreen(id) => {
                density = Some(DENSITY);
                vec![("app_id", id.to_string())]
            }
        };
        let app: Option<App> = self.get("app/getMeta", what, target, density).await?;
        let Some(app) = app else {
            return Ok(None);
        };
        let version = app.file.about.version(app.id, &app.package, target)?;
        let is_requested = match pick {
            Pick::Latest => true,
            Pick::VersionCode(code) => version.code == code,
            Pick::Id(id) | Pick::IdForScreen(id) => version.id == id,
        };
        if !is_requested {
            return Err(unexpected("it is about another version"));
        }
        let files = self.files(app);
        Ok(Some(Upload { version, files }))
    }

    /// The next part of the list of versions. An empty one is the end, or the store has no version for
    /// the device or the country.
    pub(super) async fn versions(&self, target: Target<'_>, offset: usize) -> Result<Vec<Version>> {
        let what = vec![
            ("package_name", target.app_id.to_string()),
            ("limit", PAGE.to_string()),
            ("offset", offset.to_string()),
        ];
        let entries: Option<Vec<Entry>> = self.get("listAppVersions", what, target, None).await?;
        let entries = entries.unwrap_or_default().into_iter();
        entries
            .map(|entry| entry.file.version(entry.id, &entry.package, target))
            .collect()
    }

    /// The feature modules and asset packs that are installed together with a base APK.
    pub(super) async fn modules(
        &self,
        target: Target<'_>,
        base: &Checksum,
    ) -> Result<Vec<DownloadArtifact>> {
        let text = base.to_string();
        let md5 = text.strip_prefix("md5:").unwrap_or(&text);
        let what = vec![("apk_md5sum", md5.to_owned())];
        // Nothing would tell that a module lacks its split for a density, so none is sent.
        let modules: Option<Vec<Module>> =
            self.get("app/getDynamicSplits", what, target, None).await?;
        let modules =
            modules.ok_or_else(|| unexpected("it doesn't know a file that it named itself"))?;
        let mut artifacts = Vec::new();
        for module in modules {
            let delivery = module.delivery_types.unwrap_or_default();
            let is = |kind: &str| delivery.iter().any(|it| it == kind);
            if is("INSTALL_TIME") {
                artifacts.push(self.split(module.apk)?);
                for split in module.splits.unwrap_or_default() {
                    artifacts.push(self.split(split)?);
                }
            // https://developer.android.com/guide/playcore/asset-delivery#delivery-modes
            } else if is("ON_DEMAND") || is("FAST_FOLLOW") {
                let name = module.apk.name;
                tracing::debug!(app_id = %target.app_id, ?name, "left out a part that the app requests later");
            } else {
                return Err(Error::Unsupported(format!(
                    "a part of {} for which Aptoide doesn't say when it is installed",
                    target.app_id
                )));
            }
        }
        Ok(artifacts)
    }

    /// Sends a request. The result is `None` if the store doesn't have what it is about.
    async fn get<T: DeserializeOwned>(
        &self,
        call: &str,
        mut query: Vec<(&str, String)>,
        target: Target<'_>,
        density: Option<u32>,
    ) -> Result<Option<T>> {
        query.push(("aab", "1".to_owned()));
        let device = target.device.describe(density);
        query.extend(device.map(|device| ("q", device)));
        query.extend(target.country.map(|it| ("country", it.to_owned())));
        let url = Url::parse_with_params(&format!("{}{call}", self.url), query)
            .map_err(|error| Error::Parse(format!("malformed URL of the Aptoide API: {error}")))?;
        let request = self.client.request(Method::GET, url);
        let refusals = [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND];
        let response = self
            .client
            .fetch_with_refusals(request, MAX_ANSWER, &refusals)
            .await?;
        if refusals.contains(&response.status) {
            return refusal(&response, target).map(|()| None);
        }
        let answer: Answer<T> = json::parse("answer from Aptoide", &response.body)?;
        if answer.info.status != "OK" {
            return Err(unexpected("it isn't marked as a success"));
        }
        Ok(Some(answer.data))
    }

    fn files(&self, app: App) -> Result<Files> {
        if app.pay.is_some() {
            return Err(Error::Unsupported(
                "an app that Aptoide may want money for".into(),
            ));
        }
        let file = app.file;
        let (base, artifact) = self.artifact(
            ArtifactKind::Apk,
            None,
            file.path,
            file.md5sum,
            file.filesize,
        )?;
        let mut artifacts = vec![artifact];
        let mut split_types = BTreeSet::new();
        let mut is_complete = true;
        if let Some(bundle) = app.aab {
            let splits = bundle.splits.unwrap_or_default();
            split_types.extend(splits.iter().filter_map(|split| split.kind.clone()));
            let mut required = bundle.required_split_types.iter().flatten();
            is_complete = required.all(|kind| split_types.contains(kind));
            for split in splits {
                artifacts.push(self.split(split)?);
            }
        }
        if let Some(obb) = app.obb {
            for file in [obb.main, obb.patch].into_iter().flatten() {
                // Android finds the file only by this name.
                let name = file.filename.filter(|name| !name.is_empty());
                let name = name.ok_or_else(|| unexpected("an expansion file has no name"))?;
                let (_, artifact) = self.artifact(
                    ArtifactKind::Obb,
                    Some(name),
                    file.path,
                    file.md5sum,
                    file.filesize,
                )?;
                artifacts.push(artifact);
            }
        }
        Ok(Files {
            artifacts,
            base,
            split_types,
            is_complete,
        })
    }

    fn split(&self, split: Split) -> Result<DownloadArtifact> {
        let name = split.name.filter(|name| !name.is_empty());
        let kind = ArtifactKind::SplitApk;
        let (_, artifact) = self.artifact(kind, name, split.path, split.md5sum, split.filesize)?;
        Ok(artifact)
    }

    /// The MD5 and the description of a file. The store always names the size and the MD5, and without
    /// them a check would be skipped. The messages don't repeat what it says, because it could be a
    /// signed URL.
    pub(super) fn artifact(
        &self,
        kind: ArtifactKind,
        name: Option<String>,
        path: Option<String>,
        md5: Option<String>,
        size: Option<u64>,
    ) -> Result<(Checksum, DownloadArtifact)> {
        let path = path.ok_or_else(|| unexpected("a file has no URL"))?;
        let url = DownloadUrl::parse(&path)?;
        // MD5 doesn't protect a file from whoever controls the connection.
        if self.url.starts_with("https:") && url.expose().scheme() != "https" {
            return Err(unexpected("a file isn't served over https"));
        }
        let md5 = md5.and_then(|md5| Checksum::from_hex(ChecksumAlgorithm::Md5, &md5).ok());
        let md5 = md5.ok_or_else(|| unexpected("a file has no valid MD5"))?;
        let size = size.filter(|size| *size > 0);
        let size = size.ok_or_else(|| unexpected("it doesn't say how large a file is"))?;
        let artifact = DownloadArtifact {
            kind,
            name,
            url,
            size: Some(size),
            checksums: vec![md5],
        };
        Ok((md5, artifact))
    }
}

impl About {
    /// The version, once it is clear that the answer is about what was asked for.
    fn version(&self, id: u64, package: &str, target: Target<'_>) -> Result<Version> {
        if package != target.app_id.as_str() {
            return Err(unexpected("it is about another package"));
        }
        let hardware = self.hardware.as_ref();
        let min_sdk = hardware.and_then(|hardware| hardware.sdk);
        if let (Some(min), Some(sdk)) = (min_sdk, target.device.sdk)
            && min > sdk
        {
            return Err(unexpected("it has a version that needs a higher API level"));
        }
        let cpus = hardware.and_then(|hardware| hardware.cpus.as_ref());
        let malware = self.malware.as_ref();
        let rank = malware.and_then(|malware| malware.rank.as_deref());
        Ok(Version {
            id,
            name: self.vername.clone().filter(|name| !name.is_empty()),
            code: self.vercode,
            trust_level: trust_level(rank),
            base_abis: cpus
                .into_iter()
                .flatten()
                .filter_map(|it| abi(it))
                .collect(),
        })
    }
}

/// The store ranks an upload as trusted if Google Play has the same app or if it knows the signer. The
/// other ranks are `UNKNOWN`, `WARNING`, and, according to the source of the app, `CRITICAL`.
fn trust_level(rank: Option<&str>) -> TrustLevel {
    match rank {
        Some("TRUSTED") => TrustLevel::ThirdPartyTrusted,
        _ => TrustLevel::ThirdPartyUntrusted,
    }
}

fn abi(name: &str) -> Option<Abi> {
    let name = if name == "x86-64" { "x86_64" } else { name };
    name.parse().ok().filter(|abi| *abi != Abi::Universal)
}

/// Tells whether a refusal only means that the store doesn't have something.
fn refusal(response: &Response, target: Target<'_>) -> Result<()> {
    let reason = json::parse::<Refusal>("refusal", &response.body).ok();
    let code = reason.and_then(|reason| Some(reason.errors.into_iter().next()?.code));
    let status = response.status;
    let content_type = response.headers.get(CONTENT_TYPE);
    let is_page = content_type.is_some_and(|it| it.as_bytes().starts_with(b"text/html"));
    match code.as_deref() {
        Some("APP-1") if status == StatusCode::NOT_FOUND => Ok(()),
        Some("APP-10") => Err(Error::RegionNotAvailable {
            package: target.app_id.clone(),
            region: target.country.map(str::to_owned),
        }),
        // The API itself never answers with a page, but what is in front of it does.
        None if is_page && status == StatusCode::FORBIDDEN => Err(Error::BlockedByAntiBot),
        _ => Err(Error::Http {
            status: Some(status.as_u16()),
            message: format!("Aptoide answered {status} for an unknown reason"),
            source: None,
        }),
    }
}

fn unexpected(why: &str) -> Error {
    Error::Parse(format!("unexpected answer from Aptoide: {why}"))
}
