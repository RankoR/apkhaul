//! The requests to the store, and the API that describes the file of an app.
//!
//! That API is undocumented, but other open-source clients use it too. What is written here comes from
//! the answers for more than 30 apps on 2026-12-25, requested from outside China and compared with some
//! of the files.
//!
//! `POST wechat-apkinfo` with `{"packagename": "<id>"}` answers with this, and with more that doesn't
//! matter here:
//!
//! ```text
//! {
//!   "ret": 0,
//!   "app_detail_records": {            empty for an unknown package
//!     "<id>": {
//!       "app_info": {
//!         "package_name": "<id>",
//!         "online_status": 1           see below
//!       },
//!       "apk_all_data": {
//!         "package_name": "<id>",
//!         "version_code": 313,
//!         "version_name": "2.11.1",
//!         "min_sdk_version": 24,       0 for a placeholder
//!         "fee_policy": 0,
//!         "size_byte": "22577519",
//!         "apk_md5": "…",              checksums of the file in hexadecimal, "" if unknown
//!         "sha1": "…",
//!         "sha256": "…",
//!         "url": "http://…"            the server also supports https
//!       }
//!     }
//!   }
//! }
//! ```
//!
//! - Nothing here tells whether the store offers the app, so its [website](super::website) has to. The
//!   file of a game that can only be preordered can be a placeholder, but also a build that isn't
//!   public, with a complete description. `online_status` doesn't help: it was 0, 1, 2, or 3 for such
//!   games, and 0, 2, or 3 for three apps that the website offers.
//! - `fee_policy` was 1 for two preorders and 0 for everything else, so it probably tells whether an
//!   app is free.
//! - `platform` seems to be a bit mask of the ABIs. It isn't used, because the file itself tells them.
//! - If the server doesn't have a file, it redirects to a web page that offers the app of the store
//!   itself. Only the size and the checksums reveal that, so there must be some.
//!
//! No request was blocked. That a block has the status 403, 566, or 567 or is a web page is an
//! assumption, and only about this API and the one of the website: 566 and 567 are what Tencent's own
//! firewall, EdgeOne, answers according to its documentation. By DNS, only `sj.qq.com` is behind it,
//! which the adapter doesn't use, and neither API is. How the server of the files would block a
//! download is unknown. There, these statuses are ordinary failures.

use std::collections::BTreeMap;

use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use url::Url;

use super::website;
use crate::http::{HttpClient, Response};
use crate::model::{
    ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
};
use crate::{Error, Result};

const URL: &str = "https://upage.html5.qq.com/wechat-apkinfo";
const WEBSITE: &str = "https://yybadaccess.3g.qq.com/v2/dc_pcyyb_official";

/// Longest answer. The longest one seen has 175 KB, because it lists 23 other apps.
const MAX_ANSWER: usize = 1 << 20;

const BLOCKED: [u16; 3] = [403, 566, 567];

/// The latest version of an app.
pub(super) struct Build {
    pub(super) version_name: String,
    pub(super) version_code: i64,
    /// Lowest API level it runs on, if the store knows it.
    pub(super) min_sdk: Option<u32>,
    pub(super) artifact: DownloadArtifact,
}

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    pub(super) url: String,
    /// URL of the API of the website.
    pub(super) website: String,
    /// Makes the URL of a file one that is encrypted.
    pub(super) secure: fn(DownloadUrl) -> Result<DownloadUrl>,
}

#[derive(Deserialize)]
struct Answer<T> {
    ret: i64,
    app_detail_records: Option<BTreeMap<String, T>>,
}

/// What an answer is about. This is read first, because the description of the file can be
/// meaningless if the store doesn't offer the app.
#[derive(Deserialize)]
struct Subject {
    app_info: AppInfo,
    apk_all_data: ApkPolicy,
}

#[derive(Deserialize)]
struct AppInfo {
    package_name: String,
}

#[derive(Deserialize)]
struct ApkPolicy {
    package_name: String,
    fee_policy: i64,
}

#[derive(Deserialize)]
struct Description {
    apk_all_data: Apk,
}

#[derive(Deserialize)]
struct Apk {
    version_code: i64,
    version_name: String,
    min_sdk_version: u32,
    size_byte: String,
    apk_md5: Option<String>,
    sha1: Option<String>,
    sha256: String,
    url: String,
}

impl Api {
    pub(super) fn new(client: HttpClient) -> Self {
        Self::at(client, URL, WEBSITE, DownloadUrl::encrypted)
    }

    pub(super) fn at(
        client: HttpClient,
        url: impl Into<String>,
        website: impl Into<String>,
        secure: fn(DownloadUrl) -> Result<DownloadUrl>,
    ) -> Self {
        Self {
            client,
            url: url.into(),
            website: website.into(),
            secure,
        }
    }

    pub(super) const fn client(&self) -> &HttpClient {
        &self.client
    }

    /// The version that the store offers.
    pub(super) async fn latest(&self, app_id: &PackageId) -> Result<Build> {
        let question = json!({ "packagename": app_id.as_str() });
        let answer = self.ask(&self.url, &question).await?;
        check_subject(&answer, app_id)?;
        let page = self.ask(&self.website, &website::question(app_id)).await?;
        let offered = website::offered_version(&page, app_id)?;
        let build = read_build(&answer, app_id, self.secure)?;
        // The store describes builds that aren't public too, so this can be an unreleased update.
        if build.version_name != offered {
            return Err(Error::Unsupported(format!(
                "Tencent MyApp and its website name different versions of {app_id} at the moment"
            )));
        }
        Ok(build)
    }

    /// The answer of an API to a question.
    async fn ask(&self, url: &str, question: &Value) -> Result<Vec<u8>> {
        let url = Url::parse(url).map_err(|error| {
            Error::Parse(format!("malformed URL of the Tencent MyApp API: {error}"))
        })?;
        let request = self
            .client
            .request(Method::POST, url)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(question.to_string());
        // The shared client would repeat a request after the last two.
        let blocked = BLOCKED.map(StatusCode::from_u16);
        let blocked: Vec<_> = blocked.into_iter().filter_map(Result::ok).collect();
        let response = self
            .client
            .fetch_with_refusals(request, MAX_ANSWER, &blocked)
            .await?;
        if blocked.contains(&response.status) || is_web_page(&response) {
            return Err(Error::BlockedByAntiBot);
        }
        Ok(response.body)
    }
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

/// Makes sure that an answer is about a package, and that the package is free. The errors don't repeat
/// what the store says, because it could be a URL.
pub(super) fn check_subject(answer: &[u8], app_id: &PackageId) -> Result<()> {
    let subject: Subject = record(answer, app_id)?;
    let names = [
        &subject.app_info.package_name,
        &subject.apk_all_data.package_name,
    ];
    if names.iter().any(|name| *name != app_id.as_str()) {
        return Err(malformed("is about another package"));
    }
    if subject.apk_all_data.fee_policy != 0 {
        return Err(Error::Unsupported(format!(
            "{app_id} isn't known to be free at Tencent MyApp"
        )));
    }
    Ok(())
}

/// Reads the description of the file from an answer that was [checked](check_subject).
pub(super) fn read_build(
    answer: &[u8],
    app_id: &PackageId,
    secure: fn(DownloadUrl) -> Result<DownloadUrl>,
) -> Result<Build> {
    let description: Description = record(answer, app_id)?;
    description.apk_all_data.into_build(secure)
}

/// What an answer says about a package.
fn record<T: DeserializeOwned>(answer: &[u8], app_id: &PackageId) -> Result<T> {
    let answer: Answer<T> = crate::json::parse("answer from Tencent MyApp", answer)?;
    if answer.ret != 0 {
        return Err(malformed(&format!("has the error code {}", answer.ret)));
    }
    let records = answer.app_detail_records;
    let mut records = records
        .ok_or_else(|| malformed("has no records"))?
        .into_iter();
    match (records.next(), records.next()) {
        (None, _) => Err(Error::NotFound(app_id.clone())),
        (Some((id, record)), None) if id == app_id.as_str() => Ok(record),
        _ => Err(malformed("has the record of another package")),
    }
}

impl Apk {
    fn into_build(self, secure: fn(DownloadUrl) -> Result<DownloadUrl>) -> Result<Build> {
        // The other APIs of the store use 0 for a versionCode that they don't know.
        if self.version_code < 1 {
            return Err(malformed("has no valid versionCode"));
        }
        if self.version_name.is_empty() {
            return Err(malformed("names no version"));
        }
        let size = self.size_byte.parse().ok().filter(|size| *size > 0);
        let sha256 = checksum(ChecksumAlgorithm::Sha256, &self.sha256)?;
        let mut checksums = vec![sha256];
        for (algorithm, hex) in [
            (ChecksumAlgorithm::Sha1, self.sha1),
            (ChecksumAlgorithm::Md5, self.apk_md5),
        ] {
            if let Some(hex) = hex.filter(|hex| !hex.is_empty()) {
                checksums.push(checksum(algorithm, &hex)?);
            }
        }
        Ok(Build {
            version_name: self.version_name,
            version_code: self.version_code,
            min_sdk: Some(self.min_sdk_version).filter(|sdk| *sdk > 0),
            artifact: DownloadArtifact {
                kind: ArtifactKind::Apk,
                name: None,
                url: secure(DownloadUrl::parse(&self.url)?)?,
                size: Some(size.ok_or_else(|| malformed("has no valid size of the file"))?),
                checksums,
            },
        })
    }
}

fn checksum(algorithm: ChecksumAlgorithm, hex: &str) -> Result<Checksum> {
    Checksum::from_hex(algorithm, hex)
        .map_err(|_| malformed(&format!("has no valid {} of the file", algorithm.as_str())))
}

fn malformed(why: &str) -> Error {
    Error::Parse(format!("the answer from Tencent MyApp {why}"))
}
