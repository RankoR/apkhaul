//! The API that the APKPure app gets the versions of a package from.
//!
//! It is undocumented. What is written here comes from the answers for nine apps on 2026-12-25,
//! compared with some of the files.
//!
//! `GET app_version?hl=<locale>&package_name=<id>` answers with this message, the build with the
//! highest `versionCode` first:
//!
//! ```text
//! 1 {
//!   7 {
//!     2 {                      repeated, absent if there is nothing to list
//!       1: "version_list"
//!       3 { 2 {
//!         4: package name
//!         5: versionCode in decimal
//!         6: versionName
//!         24 {
//!           3: SHA-1 of the file in hexadecimal
//!           4: size of the file
//!           8: "APK" or "XAPK"
//!           9: URL of the file
//!         }
//!       } }
//!     }
//!   }
//! }
//! 2 { 3: "SUCCESS" }
//! ```
//!
//! Nothing says which ABIs a build has or which API level it needs, but the headers select by them:
//!
//! - `x-sv` is the API level of the device. Builds that need a newer one are left out. Without the
//!   header, that is all of them.
//! - `x-abis` is the main ABI of the device. The list has what such a device can run: for
//!   `arm64-v8a`, that includes builds with only `armeabi-v7a` code. Only one ABI works. A list of
//!   them, an unknown one (also `riscv64`), or no header at all mean `arm64-v8a`.
//!
//! An unknown package gives the same empty list as headers that nothing matches. Without `hl`, the
//! answer is `403`, so that status doesn't mean a block.

use reqwest::Method;
use url::Url;

use crate::http::HttpClient;
use crate::model::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
};
use crate::protobuf::Message;
use crate::{Error, Result};

const URL: &str = "https://api.pureapk.com/m/v3/cms/app_version";

/// Longest answer. The longest one seen has 5.3 MB, for 1275 builds of Instagram.
const MAX_ANSWER: usize = 16 << 20;

/// Most builds in an answer. In memory, a build takes many times the length of a short description.
const MAX_BUILDS: usize = 20_000;

const DEFAULT_LOCALE: &str = "en-US";

/// API level that no build needs, so that none is left out.
const ANY_SDK: u32 = 1000;

/// What the store is asked for.
#[derive(Clone, Copy)]
pub(super) struct Request<'a> {
    pub(super) app_id: &'a PackageId,
    /// Main ABI of the device.
    pub(super) device: Abi,
    /// API level of the device.
    pub(super) sdk: Option<u32>,
    pub(super) locale: Option<&'a str>,
}

/// A build as the store describes it.
pub(super) struct Build {
    pub(super) version_name: Option<String>,
    pub(super) version_code: i64,
    /// The file, or what is wrong with its description. A malformed one mustn't hide the other
    /// builds.
    pub(super) artifact: Result<DownloadArtifact>,
}

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    pub(super) url: String,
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

    /// Builds that the store has for a device.
    pub(super) async fn builds(&self, request: Request<'_>) -> Result<Vec<Build>> {
        let query = [
            ("hl", request.locale.unwrap_or(DEFAULT_LOCALE)),
            ("package_name", request.app_id.as_str()),
        ];
        let url = Url::parse_with_params(&self.url, query)
            .map_err(|error| Error::Parse(format!("malformed URL of the APKPure API: {error}")))?;
        let http_request = self
            .client
            .request(Method::GET, url)
            .header("x-sv", request.sdk.unwrap_or(ANY_SDK))
            .header("x-abis", request.device.as_str());
        let response = self.client.fetch(http_request, MAX_ANSWER).await?;
        parse(&response.body, request.app_id).map_err(|error| match error {
            Error::Parse(why) => Error::Parse(format!("unexpected answer from APKPure: {why}")),
            error => error,
        })
    }
}

pub(super) fn parse(answer: &[u8], app_id: &PackageId) -> Result<Vec<Build>> {
    let answer = Message::new(answer);
    // This comes last, so it also shows that nothing was cut off.
    if answer.message(2)?.text(3)? != "SUCCESS" {
        return Err(Error::Parse("it isn't marked as a success".into()));
    }
    let mut builds = Vec::new();
    let mut is_empty = true;
    for card in answer.message(1)?.message(7)?.messages(2) {
        let card = card?;
        is_empty = false;
        if card.text(1)? != "version_list" {
            continue;
        }
        for data in card.messages(3) {
            for app in data?.messages(2) {
                if builds.len() == MAX_BUILDS {
                    return Err(Error::Parse(format!(
                        "it has more than {MAX_BUILDS} builds"
                    )));
                }
                builds.push(Build::parse(app?, app_id)?);
            }
        }
    }
    // Only a list without anything in it means that the store has nothing.
    if builds.is_empty() && !is_empty {
        return Err(Error::Parse("it has something else than versions".into()));
    }
    Ok(builds)
}

impl Build {
    fn parse(app: Message<'_>, app_id: &PackageId) -> Result<Self> {
        if app.text(4)? != app_id.as_str() {
            return Err(Error::Parse("it is about another package".into()));
        }
        let version_code = app.text(5)?.parse();
        let version_name = app.text(6)?;
        Ok(Self {
            version_name: (!version_name.is_empty()).then(|| version_name.to_owned()),
            version_code: version_code
                .map_err(|_| Error::Parse("a versionCode isn't a number".into()))?,
            artifact: app.message(24).and_then(parse_file),
        })
    }
}

/// The messages don't repeat what the store says, because it could be a URL.
fn parse_file(file: Message<'_>) -> Result<DownloadArtifact> {
    let sha1 = Checksum::from_hex(ChecksumAlgorithm::Sha1, file.text(3)?);
    let size = file.number(4)?;
    if size == 0 {
        // The store always says it, and without it a check would be skipped.
        return Err(Error::Parse(
            "APKPure doesn't say how large a file is".into(),
        ));
    }
    Ok(DownloadArtifact {
        kind: match file.text(8)? {
            "APK" => ArtifactKind::Apk,
            "XAPK" => ArtifactKind::Xapk,
            _ => {
                return Err(Error::Unsupported(
                    "an APKPure file that is neither an APK nor an XAPK".into(),
                ));
            }
        },
        name: None,
        url: DownloadUrl::parse(file.text(9)?)?,
        size: Some(size),
        checksums: vec![
            sha1.map_err(|_| Error::Parse("APKPure doesn't give a valid SHA-1 of a file".into()))?,
        ],
    })
}
