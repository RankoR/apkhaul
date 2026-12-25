//! The API that the Uptodown app gets the versions and the files of a package from.
//!
//! It is undocumented. What is written here was found out on 2026-12-25 with requests for about 30
//! apps. Five of their files were downloaded and compared with their description. That these addresses
//! and the signature exist is known from other open-source clients, such as Obtainium and yamako
//! (GPL-3.0) and apkget and justapk (MIT). No code comes from them.
//!
//! Every answer is JSON, `{"success": 1, "data": …}` or
//! `{"success": 0, "errorCode": -29, "errorMsg": "…"}` with the status `400` or `404`. Requests need a
//! token, see [`Session`].
//!
//! - `GET apps/byPackagename/<package>` has the number of the app in `data.appID`. Letter case doesn't
//!   matter for it. The error for an unknown package is `-29`.
//! - `GET v3/apps/<app>/device/0` describes the app:
//!
//!   ```text
//!   appID, packagename
//!   downloadStatus           "Normal", "ExternalDownload", "Discontinued", "PreRegister",
//!                            "ReadingMode", or "AppNotAvailableInThisCountry". Only the first two
//!                            were seen, the others are in the code of the app.
//!   distributionDetail
//!     distributionModelName  "Free", "Freemium", "Demo", "Trial", or "Paid" in the language of `lang`.
//!                            Only the first was seen, the others are in the help of the store.
//!   ```
//!
//! - `GET v3/app/<app>/device/<device>/compatible/versions?page[limit]=<n>&page[offset]=<n>` lists the
//!   files for a registered device, the highest `versionCode` first. After the end, `data` is missing.
//!   If there is nothing for the device, the error is `-41` because of the ABIs and `-84` because of the
//!   API level. Nobody knows what the store answers for an app without any files. A first answer that
//!   has none and isn't one of these errors is therefore taken for a change of the API.
//!
//!   The error `-75` means that the store doesn't know the device. It forgets one about ten minutes after
//!   the registration. The lists can also learn late of a new one: on 2026-12-26, they didn't know 3 of
//!   10 devices right after the registration, and one of those was known some minutes later, without
//!   another registration in between. A known one can be missing for a moment too. The token doesn't
//!   matter for any of that, so everyone who knows the identifier of a device can use it.
//!
//!   ```text
//!   fileID, version, versionCode, sizeInBytes, sha256
//!   abis        ["arm64-v8a", "armeabi-v7a"], or ["universal"] without native code
//!   sdkVersion  minimum API level, 0 if it is unknown
//!   fileType    "apk" or "xapk"
//!   ```
//!
//! - `GET apps/<app>/file/<file>/downloadUrl?update=0` has the URL in `data.downloadURL` and the SHA-256
//!   of the file in `data.sha256`. The URL needs no header. It redirects to another host, which supports
//!   ranges, but not those without a start.
//!
//! The list leaves out
//!
//! - files for none of the ABIs of the device, and those that need a higher API level
//! - files for old API levels if the device has at least 34, as Android itself refuses to install them
//! - all but one of the files with the same `versionCode`. Which one is left depends on the ABIs of the
//!   device, so a device with several ABIs hides builds that one with a single ABI gets. It also depends
//!   on the API level: Clash of Clans has two files with the code 1031, both without native code, and a
//!   device with 28 gets another one than a device with 99. Two of its older files were seen only
//!   with the level 1.
//! - files whose ABIs the store doesn't know. Many from before 2022 are like that.

use serde::Deserialize;
use serde_json::Value;

use super::device::Device;
use super::session::{Refused, Session, data, device_unknown};
use crate::http::Failure;
use crate::model::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
    normalized_locale,
};
use crate::{Error, Result};

/// Files in one answer. The app asks for 40, but the store also gives more.
const PAGE: usize = 500;

/// Most answers that are read for one list. The longest list seen has more than 500 files.
const MAX_PAGES: usize = 20;

/// Longest `versionName` that is kept. The others count as missing.
const MAX_NAME: usize = 1000;

const APP_NOT_FOUND: i64 = -29;
const DEVICE_NOT_FOUND: i64 = -75;
const NO_VERSIONS: [i64; 2] = [-41, -84];

/// What it costs to get a file. The others are `Paid` and what the store may add.
const FREE: [&str; 4] = ["Free", "Freemium", "Demo", "Trial"];

/// An app of the store.
pub(super) struct App<'a> {
    pub(super) package: &'a PackageId,
    id: u64,
    download_status: Option<String>,
    price: Option<String>,
}

/// A file as the store describes it.
pub(super) struct Build {
    pub(super) version_name: Option<String>,
    pub(super) version_code: Option<i64>,
    /// ABIs that it has native code for, or [`Abi::Universal`]. Empty if they are unknown.
    pub(super) abis: Vec<Abi>,
    /// API level that it needs. If it is unknown, this is `None` or 0.
    pub(super) min_sdk: Option<u32>,
    pub(super) file_id: Option<u64>,
    /// The file, or what is wrong with its description. A malformed one mustn't hide the others.
    pub(super) file: Result<File>,
}

#[derive(Debug)]
pub(super) struct File {
    id: u64,
    kind: ArtifactKind,
    size: u64,
    sha256: Checksum,
}

/// Language of the answers, such as `en`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Language(String);

#[derive(Deserialize)]
struct Lookup {
    #[serde(rename = "appID")]
    app_id: u64,
}

#[derive(Deserialize)]
struct Details {
    #[serde(rename = "appID")]
    app_id: u64,
    packagename: String,
    #[serde(rename = "downloadStatus")]
    download_status: Option<String>,
    #[serde(rename = "distributionDetail")]
    distribution: Option<Distribution>,
}

#[derive(Deserialize)]
struct Distribution {
    #[serde(rename = "distributionModelName")]
    model: Option<String>,
}

#[derive(Deserialize)]
struct Download {
    #[serde(rename = "downloadURL")]
    url: Value,
    sha256: Value,
}

impl Language {
    const ENGLISH: &'static str = "en";

    /// Takes the language from a locale such as `pt-BR`.
    pub(super) fn of(locale: Option<&str>) -> Result<Self> {
        let Some(locale) = locale else {
            return Ok(Self(Self::ENGLISH.into()));
        };
        let mut language = normalized_locale(locale)
            .ok_or_else(|| Error::Parse(format!("invalid locale {locale:?}")))?;
        language.truncate(language.find('_').unwrap_or(language.len()));
        Ok(Self(language.to_ascii_lowercase()))
    }
}

/// Looks up the app that has this package ID.
pub(super) async fn find_app<'a>(
    session: &Session,
    package: &'a PackageId,
    language: &Language,
) -> Result<App<'a>> {
    let path = ["apps", "byPackagename", package.as_str()];
    let query = [("lang", language.0.as_str())];
    let answer = session.get(&path, &query).await?;
    let id = match data::<Lookup>(&answer) {
        Err(Refused::Because { code, .. }) if code == APP_NOT_FOUND => {
            return Err(Error::NotFound(package.clone()));
        }
        lookup => lookup?.ok_or_else(nothing)?.app_id,
    };

    let path = ["v3", "apps", &id.to_string(), "device", "0"];
    // Another language would translate the price.
    let query = [("lang", Language::ENGLISH)];
    let answer = session.get(&path, &query).await?;
    let details = data::<Details>(&answer)?.ok_or_else(nothing)?;
    if details.app_id != id {
        return Err(about_another("app"));
    }
    if details.packagename != package.as_str() {
        // Android distinguishes them, so this one isn't what was asked for.
        let is_only_case = details.packagename.eq_ignore_ascii_case(package.as_str());
        return Err(if is_only_case {
            Error::NotFound(package.clone())
        } else {
            about_another("package")
        });
    }
    Ok(App {
        package,
        id,
        download_status: details.download_status,
        price: details.distribution.and_then(|it| it.model),
    })
}

impl App<'_> {
    /// Fails unless the store gives the files of the app to anyone, and for free.
    pub(super) fn check_is_offered(&self) -> Result<()> {
        let package = self.package;
        let unknown = |what| Error::Parse(format!("Uptodown doesn't say {what} {package}"));
        let status = self.download_status.as_deref();
        let reason = match status.ok_or_else(|| unknown("whether it offers"))? {
            "Normal" => None,
            "AppNotAvailableInThisCountry" => {
                return Err(Error::RegionNotAvailable {
                    package: package.clone(),
                    region: None,
                });
            }
            "ExternalDownload" => Some("it refers to another website for it"),
            "Discontinued" => Some("the app is discontinued"),
            "PreRegister" => Some("the app isn't released yet"),
            _ => Some("its reason is unknown to apkhaul"),
        };
        if let Some(reason) = reason {
            return Err(Error::Unsupported(format!(
                "Uptodown doesn't offer {package} for download: {reason}"
            )));
        }
        let price = self.price.as_deref();
        let price = price.ok_or_else(|| unknown("what one has to pay for"))?;
        if !FREE.iter().any(|free| price.eq_ignore_ascii_case(free)) {
            return Err(Error::Unsupported(format!(
                "Uptodown doesn't say that {package} is free"
            )));
        }
        Ok(())
    }

    /// Lists the files for a device, the highest `versionCode` first. The rest of a list isn't
    /// requested after an answer that `is_enough`. The files are taken from `files_left`.
    pub(super) async fn builds(
        &self,
        session: &Session,
        device: &Device,
        language: &Language,
        files_left: &mut usize,
        is_enough: impl Fn(&[Build]) -> bool,
    ) -> Result<Vec<Build>> {
        let too_many = || {
            Error::Unsupported(format!(
                "{} has more versions at Uptodown than apkhaul reads",
                self.package
            ))
        };
        let mut builds = Vec::new();
        let mut is_registered = false;
        for _ in 0..MAX_PAGES {
            let offset = builds.len();
            let page = self.page(session, device, language, offset, &mut is_registered);
            let Some(page) = page.await? else {
                return Ok(builds);
            };
            // The store could give fewer files than requested at any time, so only this is the end.
            if page.is_empty() {
                if builds.is_empty() {
                    // It has errors of its own for that.
                    return Err(Error::Parse(
                        "Uptodown lists no files, but doesn't say that there are none".into(),
                    ));
                }
                return Ok(builds);
            }
            if page.len() > PAGE {
                return Err(Error::Parse(
                    "Uptodown lists more files than it was asked for".into(),
                ));
            }
            *files_left = files_left.checked_sub(page.len()).ok_or_else(too_many)?;
            builds.extend(page.iter().map(Build::read));
            if is_enough(&builds) {
                return Ok(builds);
            }
        }
        Err(too_many())
    }

    /// Requests one part of a list. `None` if the store says that there is nothing for the device.
    /// `is_registered` says whether the device was already registered for this list.
    async fn page(
        &self,
        session: &Session,
        device: &Device,
        language: &Language,
        offset: usize,
        is_registered: &mut bool,
    ) -> Result<Option<Vec<Value>>> {
        let app = self.id.to_string();
        let query = [
            ("page[limit]", PAGE.to_string()),
            ("page[offset]", offset.to_string()),
            ("lang", language.0.clone()),
        ];
        let query = query
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        let id = session.identifier(device).await?;
        let path = ["v3", "app", &app, "device", &id, "compatible", "versions"];
        let mut retries = session.retries();
        loop {
            let known = session.registrations(device).await;
            let page = match data::<Vec<Value>>(&session.get(&path, &query).await?) {
                Err(Refused::Because { code, .. }) if code == DEVICE_NOT_FOUND => {
                    if *is_registered {
                        // The list only hasn't learned of it yet. Another registration wouldn't help.
                        let failure = Failure::new(device_unknown(), true);
                        retries.wait_after(failure).await?;
                    } else {
                        session.register(device, known).await?;
                        *is_registered = true;
                    }
                    continue;
                }
                Err(Refused::Because { code, .. }) if NO_VERSIONS.contains(&code) => None,
                entries => Some(entries?.unwrap_or_default()),
            };
            session.is_known(device).await;
            return Ok(page);
        }
    }

    /// Requests the URL of a file.
    pub(super) async fn artifact(
        &self,
        session: &Session,
        file: &File,
        language: &Language,
    ) -> Result<DownloadArtifact> {
        let path = [
            "apps",
            &self.id.to_string(),
            "file",
            &file.id.to_string(),
            "downloadUrl",
        ];
        let query = [("update", "0"), ("lang", language.0.as_str())];
        let answer = session.get(&path, &query).await?;
        let download = data::<Download>(&answer)?.ok_or_else(nothing)?;
        // The answer doesn't name the file in any other way.
        if sha256(&download.sha256)? != file.sha256 {
            return Err(about_another("file"));
        }
        let url = download.url.as_str().ok_or_else(|| {
            Error::Parse("Uptodown doesn't give the download URL of a file".into())
        })?;
        Ok(DownloadArtifact {
            kind: file.kind,
            name: None,
            url: DownloadUrl::parse(url)?.encrypted()?,
            size: Some(file.size),
            checksums: vec![file.sha256],
        })
    }
}

impl Build {
    /// Reads the fields one by one, so that a malformed one doesn't spoil the rest.
    fn read(entry: &Value) -> Self {
        let version_name = entry["version"].as_str();
        let version_name = version_name.filter(|name| (1..=MAX_NAME).contains(&name.len()));
        let mut abis = Vec::new();
        for abi in entry["abis"].as_array().into_iter().flatten() {
            // An unknown name next to known ones changes nothing for the latter.
            let abi = abi.as_str().and_then(|abi| abi.parse().ok());
            abis.extend(abi.filter(|abi| !abis.contains(abi)));
        }
        let min_sdk = entry["sdkVersion"].as_u64();
        Self {
            version_name: version_name.map(str::to_owned),
            version_code: entry["versionCode"].as_i64(),
            abis,
            min_sdk: min_sdk.and_then(|sdk| sdk.try_into().ok()),
            file_id: entry["fileID"].as_u64(),
            file: File::read(entry),
        }
    }
}

impl File {
    /// The messages don't repeat what the store says.
    fn read(entry: &Value) -> Result<Self> {
        let missing = |what| Error::Parse(format!("Uptodown doesn't say {what}"));
        let id = entry["fileID"].as_u64();
        let size = entry["sizeInBytes"].as_u64().filter(|size| *size != 0);
        Ok(Self {
            id: id.ok_or_else(|| missing("which number a file has"))?,
            kind: match entry["fileType"].as_str() {
                Some("apk") => ArtifactKind::Apk,
                Some("xapk") => ArtifactKind::Xapk,
                _ => {
                    return Err(Error::Unsupported(
                        "an Uptodown file that is neither an APK nor an XAPK".into(),
                    ));
                }
            },
            size: size.ok_or_else(|| missing("how large a file is"))?,
            sha256: sha256(&entry["sha256"])?,
        })
    }
}

fn sha256(value: &Value) -> Result<Checksum> {
    let hex = value.as_str().unwrap_or_default();
    Checksum::from_hex(ChecksumAlgorithm::Sha256, hex)
        .map_err(|_| Error::Parse("Uptodown doesn't give a valid SHA-256 of a file".into()))
}

fn nothing() -> Error {
    Error::Parse("the answer from Uptodown has no data".into())
}

fn about_another(what: &str) -> Error {
    Error::Parse(format!("the answer from Uptodown is about another {what}"))
}
