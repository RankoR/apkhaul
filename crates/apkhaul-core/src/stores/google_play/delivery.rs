//! Finds a package and the files that the store delivers for it.

use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use reqwest::Method;

use super::proto::{
    AndroidAppDeliveryData, AppDetails, AppFileMetadata, DexMetadata, Item, Payload,
    SplitDeliveryData,
};
use super::session::{Answer, Failure, Session};
use crate::archive::remote_abis_of_splits;
use crate::config::GooglePlayConfig;
use crate::http::HttpClient;
use crate::model::{
    Abi, ArtifactKind, Checksum, DownloadArtifact, DownloadUrl, PackageId, VersionQuery,
};
use crate::{Error, Result};

/// Base64url, with or without padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);
/// Offer to buy the app, in contrast to renting or subscribing.
const PURCHASE: i32 = 1;

/// A version of an app and its files.
#[derive(Debug)]
pub(super) struct Package {
    pub(super) version_code: i64,
    pub(super) version_name: Option<String>,
    pub(super) artifacts: Vec<DownloadArtifact>,
}

impl Session {
    /// Requests the files of a version, or of the one that the store offers to this device.
    pub(super) async fn find_package(
        &self,
        app_id: &PackageId,
        version: Option<i64>,
        options: &GooglePlayConfig,
    ) -> Result<Package, Failure> {
        let details = self.details(app_id).await?;
        let offered = details
            .version_code
            .filter(|code| *code > 0)
            .ok_or_else(|| Error::Parse(format!("Google Play names no version of {app_id}")))?;
        let requested = version.unwrap_or(offered);
        let token = self.acquire(app_id, requested).await?;
        let data = self.delivery(app_id, requested, token).await?;
        // 0 is the default of the field. Without a pinned version, the store may have a newer one by
        // now than in the details.
        let served = data.served_version_code.filter(|code| *code != 0);
        let version_code = served.map_or(requested, i64::from);
        if version_code < 0 || version.is_some_and(|pinned| pinned != version_code) {
            return Err(not_delivered(app_id, requested).into());
        }
        Ok(Package {
            version_code,
            // The store doesn't name other versions than the one it offers.
            version_name: details.version_string.filter(|_| version_code == offered),
            artifacts: artifacts(app_id, version_code, data, options)?,
        })
    }

    /// Asks about an app and makes sure that it is available and free.
    async fn details(&self, app_id: &PackageId) -> Result<AppDetails, Failure> {
        let query = [("doc", app_id.as_str())];
        let request = self.request(Method::GET, "details", &query)?;
        let (payload, message) = match self.send(request).await? {
            Answer::Done(payload, message) => (payload, message),
            Answer::Forbidden => return Err(not_offered(app_id, "to this account").into()),
            Answer::NotFound => return Err(Error::NotFound(app_id.clone()).into()),
        };
        let item = payload.details_response.and_then(|details| details.item);
        let item = item.ok_or_else(|| unexplained(app_id, "no details", message))?;
        check_available(app_id, &item)?;
        let details = item.details.and_then(|details| details.app_details);
        let details = details
            .ok_or_else(|| Error::Parse(format!("Google Play doesn't describe {app_id}")))?;
        match &details.package_name {
            Some(name) if name != app_id.as_str() => {
                let message = format!("Google Play described another package than {app_id}");
                Err(Error::Parse(message).into())
            }
            _ => Ok(details),
        }
    }

    /// Adds a free app to the library of the account and returns the token for its delivery, if the
    /// store sends one.
    async fn acquire(
        &self,
        app_id: &PackageId,
        version_code: i64,
    ) -> Result<Option<String>, Failure> {
        let code = version_code.to_string();
        let query = [("ot", "1"), ("doc", app_id.as_str()), ("vc", &code)];
        let request = self.request(Method::POST, "purchase", &query)?.body("");
        let (payload, message) = self.version(request, app_id, version_code).await?;
        let token = payload.buy_response.map(|it| it.encoded_delivery_token);
        match token {
            Some(Some(token)) if !token.is_empty() => Ok(Some(token)),
            // The answer to the next request tells better whether the account can have the app.
            Some(_) if message.is_none() => Ok(None),
            _ => Err(unexplained(app_id, "no delivery token", message).into()),
        }
    }

    async fn delivery(
        &self,
        app_id: &PackageId,
        version_code: i64,
        token: Option<String>,
    ) -> Result<AndroidAppDeliveryData, Failure> {
        let code = version_code.to_string();
        let mut query = vec![("ot", "1"), ("doc", app_id.as_str()), ("vc", &code)];
        query.extend(token.as_deref().map(|token| ("dtok", token)));
        let request = self.request(Method::GET, "delivery", &query)?;
        let (payload, message) = self.version(request, app_id, version_code).await?;
        let Some(response) = payload.delivery_response else {
            return Err(unexplained(app_id, "no files", message).into());
        };
        // The numbers are those that gplayapi knows. 1 is also the default of the field.
        let error = match response.status.unwrap_or(1) {
            1 => match response.app_delivery_data {
                Some(data) => return Ok(data),
                None => unexplained(app_id, "no files", message),
            },
            2 => not_in_country(app_id),
            3 => not_offered(app_id, "to an account that doesn't own it"),
            7 => not_offered(app_id, "anymore"),
            9 => not_offered(app_id, "to this device"),
            status => {
                let what = format!("the unknown delivery status {status}");
                unexplained(app_id, &what, message)
            }
        };
        Err(error.into())
    }

    /// Sends a request about one version of an app that exists.
    async fn version(
        &self,
        request: reqwest::RequestBuilder,
        app_id: &PackageId,
        version_code: i64,
    ) -> Result<(Box<Payload>, Option<String>), Failure> {
        match self.send(request).await? {
            Answer::Done(payload, message) => Ok((payload, message)),
            Answer::Forbidden => {
                Err(not_offered(app_id, "to this account or in its country").into())
            }
            Answer::NotFound => Err(not_delivered(app_id, version_code).into()),
        }
    }
}

/// Finds out which ABIs the APKs support.
pub(super) async fn find_abis(
    client: &HttpClient,
    artifacts: &[DownloadArtifact],
) -> Result<Vec<Abi>> {
    let apks: Vec<_> = artifacts
        .iter()
        .filter(|file| matches!(file.kind, ArtifactKind::Apk | ArtifactKind::SplitApk))
        .map(|file| (file.name.as_deref().unwrap_or_default(), &file.url))
        .collect();
    let abis = remote_abis_of_splits(client, &apks).await?;
    Ok(abis.map(Vec::from).unwrap_or_default())
}

fn check_available(app_id: &PackageId, item: &Item) -> Result<()> {
    let restriction = item.availability.as_ref().and_then(|it| it.restriction);
    // The numbers are those that gplayapi knows.
    let to_whom = match restriction {
        None | Some(1) => None,
        Some(2) => return Err(not_in_country(app_id)),
        Some(7) => Some("to an account that doesn't own it".to_owned()),
        Some(9) => Some("to this device".to_owned()),
        Some(10 | 11) => Some("in the country or the mobile network of the device".to_owned()),
        Some(15 | 18) => Some("anymore".to_owned()),
        Some(other) => Some(format!("to this account or device (restriction {other})")),
    };
    if let Some(to_whom) = to_whom {
        return Err(not_offered(app_id, &to_whom));
    }
    // Without an offer that is known to be free, the next request could cost money.
    let mut purchases = item
        .offer
        .iter()
        .filter(|offer| offer.offer_type.unwrap_or(PURCHASE) == PURCHASE)
        .peekable();
    let has_offer = purchases.peek().is_some();
    let is_free = purchases.all(|offer| {
        offer.micros.unwrap_or_default() == 0 && !offer.checkout_flow_required.unwrap_or_default()
    });
    if !has_offer || !is_free {
        return Err(Error::Unsupported(format!(
            "{app_id} isn't free in Google Play, and only free apps can be downloaded"
        )));
    }
    Ok(())
}

fn artifacts(
    app_id: &PackageId,
    version_code: i64,
    data: AndroidAppDeliveryData,
    options: &GooglePlayConfig,
) -> Result<Vec<DownloadArtifact>> {
    let splits = data.split_delivery_data;
    if !options.split_apk && !splits.is_empty() {
        return Err(Error::Unsupported(format!(
            "{app_id} without its {} split APKs, which it can't be installed without; set \
             `split_apk` to get them",
            splits.len()
        )));
    }
    let base = File {
        kind: ArtifactKind::Apk,
        name: None,
        url: data.download_url,
        size: data.download_size,
        sha1: data.sha1,
        sha256: data.sha256,
    };
    let mut files = vec![base];
    for split in splits {
        files.push(split.try_into()?);
    }
    if let Some(metadata) = data.dex_metadata.filter(|_| options.include_dex_metadata) {
        files.push(metadata.into());
    }
    if options.include_additional_files {
        for file in data.additional_file {
            files.push(expansion_file(app_id, version_code, file)?);
        }
    } else if !data.additional_file.is_empty() {
        tracing::warn!(package = %app_id, "left out the expansion files (OBB) of the package");
    }
    files.into_iter().map(File::into_artifact).collect()
}

/// What the store says about a file.
struct File {
    kind: ArtifactKind,
    name: Option<String>,
    url: Option<String>,
    size: Option<i64>,
    sha1: Option<String>,
    sha256: Option<String>,
}

impl File {
    fn into_artifact(self) -> Result<DownloadArtifact> {
        let name = self.name.as_deref().unwrap_or("the base APK");
        let malformed = |what: &str| Error::Parse(format!("Google Play sent {what} of {name:?}"));
        let url = self.url.ok_or_else(|| malformed("no URL"))?;
        let size = self
            .size
            .map(|size| u64::try_from(size).map_err(|_| malformed("a negative size")))
            .transpose()?;
        let sha256 = self.sha256.map(|text| decode(&text).map(Checksum::Sha256));
        let sha1 = self.sha1.map(|text| decode(&text).map(Checksum::Sha1));
        let checksums: Option<Vec<_>> = [sha256, sha1].into_iter().flatten().collect();
        // One that can't be compared must not be ignored.
        let checksums = checksums.ok_or_else(|| malformed("a malformed checksum"))?;
        let url = DownloadUrl::parse(&url)?;
        if checksums.is_empty() && url.expose().scheme() != "https" {
            return Err(malformed("an unencrypted URL without a checksum"));
        }
        Ok(DownloadArtifact {
            kind: self.kind,
            url,
            size,
            checksums,
            name: self.name,
        })
    }
}

impl TryFrom<SplitDeliveryData> for File {
    type Error = Error;

    fn try_from(split: SplitDeliveryData) -> Result<Self> {
        // The name is also what tells the ABI.
        let name = split.name.filter(|name| !name.is_empty());
        let name =
            name.ok_or_else(|| Error::Parse("Google Play sent a split APK without a name".into()))?;
        Ok(Self {
            kind: ArtifactKind::SplitApk,
            name: Some(name),
            url: split.download_url,
            size: split.download_size,
            sha1: split.sha1,
            sha256: split.sha256,
        })
    }
}

impl From<DexMetadata> for File {
    fn from(metadata: DexMetadata) -> Self {
        Self {
            kind: ArtifactKind::DexMetadata,
            name: None,
            url: metadata.download_url,
            size: metadata.download_size,
            sha1: None,
            sha256: metadata.sha256,
        }
    }
}

/// Names an expansion file the way Android expects it:
/// <https://developer.android.com/google/play/expansion-files#Filename>.
///
/// Like gplayapi, it takes a missing type for the main file and a missing version for that of the app.
fn expansion_file(app_id: &PackageId, version_code: i64, file: AppFileMetadata) -> Result<File> {
    let kind = match file.file_type {
        None | Some(0) => "main",
        Some(1) => "patch",
        _ => {
            return Err(Error::Parse(
                "Google Play sent a file of an unknown type".into(),
            ));
        }
    };
    let version = match file.version_code.map(i64::from) {
        None | Some(0) => version_code,
        Some(version) if version > 0 => version,
        Some(version) => {
            return Err(Error::Parse(format!(
                "Google Play sent an expansion file of the version {version}"
            )));
        }
    };
    Ok(File {
        kind: ArtifactKind::Obb,
        name: Some(format!("{kind}.{version}.{app_id}.obb")),
        url: file.download_url,
        size: file.size,
        sha1: file.sha1,
        sha256: None,
    })
}

fn decode<const N: usize>(digest: &str) -> Option<[u8; N]> {
    BASE64.decode(digest).ok()?.try_into().ok()
}

/// The country is that of the account, and nothing says which one it is.
fn not_in_country(app_id: &PackageId) -> Error {
    Error::RegionNotAvailable {
        package: app_id.clone(),
        region: None,
    }
}

fn not_offered(app_id: &PackageId, to_whom: &str) -> Error {
    Error::Unsupported(format!("Google Play doesn't offer {app_id} {to_whom}"))
}

fn not_delivered(app_id: &PackageId, version_code: i64) -> Error {
    Error::VersionNotFound {
        package: app_id.clone(),
        version: VersionQuery::VersionCode(version_code),
    }
}

/// Error for a successful response that lacks what was asked for. If the store says why, the reason
/// is in a human language, so it can only be passed on.
fn unexplained(app_id: &PackageId, what: &str, message: Option<String>) -> Error {
    const LONGEST: usize = 200;
    let Some(message) = message.filter(|message| !message.trim().is_empty()) else {
        return Error::Parse(format!("Google Play sent {what} for {app_id}"));
    };
    let message: String = message.trim().chars().take(LONGEST).collect();
    Error::Http {
        status: Some(200),
        message: format!("Google Play sent {what} for {app_id}, but the message {message:?}"),
        source: None,
    }
}
