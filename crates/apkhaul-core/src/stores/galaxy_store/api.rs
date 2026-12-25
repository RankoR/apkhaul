//! The API with which apps from Samsung look for updates of themselves and of each other.
//!
//! It is undocumented. What is written here comes from about 120 requests for 37 packages on
//! 2026-12-25, compared with four files that were downloaded and eight that were looked into.
//!
//! `GET stubDownload.as` answers with the newest build for a phone. It needs these parameters, none of
//! which may be empty:
//!
//! - `appId` is the name of the package.
//! - `deviceId` is the model of the phone, in upper case. The store must know it.
//! - `sdkVer` is its API level.
//! - `mnc` and `csc` stand for the region, together with the optional `mcc`.
//! - `extuk` would identify the phone. The store takes any value, so it is always `0` here.
//!
//! `abiType` is optional: `64` or `32`. The builds for the two can be of different versions, and one
//! for `64` may have 32-bit code only.
//!
//! The status is always `200`, and the answer looks like this:
//!
//! ```text
//! <result>
//! <appId>package name</appId>
//! <resultCode>1</resultCode>
//! <resultMsg>Download URI Available</resultMsg>
//! <downloadURI><![CDATA[URL of an APK]]></downloadURI>
//! <contentSize>size of the file</contentSize>
//! <versionCode>…</versionCode>
//! <versionName>…</versionName>
//! <signature>…</signature>
//! …
//! </result>
//! ```
//!
//! A `resultCode` other than `1` is a refusal. Then most elements are empty, or `resultCode` and
//! `resultMsg` are the only ones:
//!
//! - `0` has several reasons, which only the message tells apart, see [`refusal`].
//! - `1000`: a parameter is missing. That is also the answer to an API level above the newest one that
//!   the store knows. There is no lowest one.
//! - `1004`: the model is unknown.
//! - `2005`: the country is China, but the other parameters aren't those of a Chinese phone.
//!
//! There is no checksum. `signature` is the signature in the certificate that the APK is signed with,
//! so it says nothing about the content of the file. Old builds have an `http` URL, but the server
//! also supports `https`. Nothing says what an app costs. No paid app was among the packages that the
//! store offered.

use reqwest::Method;
use url::Url;

use crate::config::GALAXY_STORE_SDK;
use crate::http::HttpClient;
use crate::model::{Abi, ArtifactKind, DownloadArtifact, DownloadUrl, PackageId};
use crate::{Error, Result};

use super::phone::Phone;
use super::xml::Elements;

const URL: &str = "https://vas.samsungapps.com/stub/stubDownload.as";

/// Longest answer. The longest one seen has 2.1 KB.
const MAX_ANSWER: usize = 64 << 10;

/// Which kind of native code a build is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Width {
    Bits32,
    Bits64,
}

/// The build that the store has for a phone.
#[derive(Debug)]
pub(super) struct Build {
    pub(super) version_name: Option<String>,
    pub(super) version_code: i64,
    pub(super) artifact: DownloadArtifact,
}

#[derive(Clone, Debug)]
pub(super) struct Api {
    client: HttpClient,
    pub(super) url: String,
    /// Makes the URL of a file safe to use. The files have no checksum, so what they are is only as
    /// certain as the connection they come over.
    pub(super) secure: fn(DownloadUrl) -> Result<DownloadUrl>,
}

impl Width {
    /// Both, the one for this ABI first.
    pub(super) const fn starting_with(abi: Abi) -> [Self; 2] {
        match abi {
            Abi::ArmeabiV7a | Abi::Armeabi | Abi::X86 | Abi::Mips => [Self::Bits32, Self::Bits64],
            Abi::Arm64V8a | Abi::X86_64 | Abi::Mips64 | Abi::Riscv64 | Abi::Universal => {
                [Self::Bits64, Self::Bits32]
            }
        }
    }
}

impl Api {
    pub(super) fn new(client: HttpClient) -> Self {
        Self {
            client,
            url: URL.to_owned(),
            secure: DownloadUrl::encrypted,
        }
    }

    pub(super) const fn client(&self) -> &HttpClient {
        &self.client
    }

    /// The newest build for the phone, or `None` if the store has the package, but not for it.
    pub(super) async fn newest(
        &self,
        app_id: &PackageId,
        phone: Phone<'_>,
        width: Width,
    ) -> Result<Option<Build>> {
        let sdk = phone.sdk.to_string();
        let query = [
            ("appId", app_id.as_str()),
            ("deviceId", phone.model),
            ("sdkVer", &sdk),
            ("mcc", &phone.options.mcc),
            ("mnc", &phone.options.mnc),
            ("csc", &phone.options.csc),
            (
                "abiType",
                match width {
                    Width::Bits32 => "32",
                    Width::Bits64 => "64",
                },
            ),
            ("extuk", "0"),
        ];
        let url = Url::parse_with_params(&self.url, query).map_err(|error| {
            Error::Parse(format!("malformed URL of the Galaxy Store API: {error}"))
        })?;
        let request = self.client.request(Method::GET, url);
        let response = self.client.fetch(request, MAX_ANSWER).await?;
        self.parse(&response.body, app_id, phone)
            .map_err(|error| match error {
                Error::Parse(why) => {
                    Error::Parse(format!("unexpected answer from the Galaxy Store: {why}"))
                }
                error => error,
            })
    }

    /// The messages don't repeat what the store says, because it could be a URL.
    pub(super) fn parse(
        &self,
        answer: &[u8],
        app_id: &PackageId,
        phone: Phone<'_>,
    ) -> Result<Option<Build>> {
        let answer = Elements::read(answer, "result")?;
        let text = |name| {
            let text = answer.get(name);
            text.ok_or_else(|| Error::Parse(format!("it has no {name}")))
        };
        let code = text("resultCode")?;
        match code {
            "0" | "1" => {}
            "1000" if phone.sdk > GALAXY_STORE_SDK => return Err(unknown_sdk(phone)),
            "1000" => return Err(Error::Parse("it says that a parameter is missing".into())),
            "1004" if phone.options.device.is_none() => {
                return Err(Error::Parse(format!(
                    "it doesn't know apkhaul's own model {} anymore, so the option device must name \
                     another one",
                    phone.model
                )));
            }
            "1004" => {
                return Err(Error::InvalidConfig(format!(
                    "the Galaxy Store doesn't know the device {:?}",
                    phone.model
                )));
            }
            "2005" => {
                return Err(Error::AuthRequired(
                    "the Galaxy Store in China needs an account, unless mcc, mnc, csc, and device \
                     are those of a Chinese phone"
                        .into(),
                ));
            }
            _ => {
                return Err(Error::Parse(match number(code) {
                    Some(code) => format!("it has the unknown result code {code}"),
                    None => "its result code isn't a number".into(),
                }));
            }
        }
        if text("appId")? != app_id.as_str() {
            return Err(Error::Parse("it is about another package".into()));
        }
        if code == "0" {
            return refusal(text("resultMsg")?, app_id).map_or(Ok(None), Err);
        }

        let version_name = text("versionName")?;
        let version_code = number(text("versionCode")?).and_then(|code| i64::try_from(code).ok());
        // Without the size, nothing would show that a file is complete.
        let size = number(text("contentSize")?).filter(|size| *size > 0);
        let url = DownloadUrl::parse(text("downloadURI")?)?;
        Ok(Some(Build {
            version_name: (!version_name.is_empty()).then(|| version_name.to_owned()),
            version_code: version_code
                .ok_or_else(|| Error::Parse("the versionCode isn't a number".into()))?,
            artifact: DownloadArtifact {
                kind: ArtifactKind::Apk,
                name: None,
                url: (self.secure)(url)?,
                size: Some(
                    size.ok_or_else(|| {
                        Error::Parse("it doesn't say how large the file is".into())
                    })?,
                ),
                checksums: Vec::new(),
            },
        }))
    }
}

/// What the message with the code `0` means, or `None` if only this phone gets no build.
fn refusal(message: &str, app_id: &PackageId) -> Option<Error> {
    let message = message.trim();
    let is = |known: &str| message.eq_ignore_ascii_case(known);
    if is(
        "Couldn't find your app which matches requested conditions. Please check distributed \
         conditions of your app like device, country, mcc, mnc, csc, api level",
    ) {
        None
    } else if is("Application is not approved as stub") {
        // The answer is the same for a package that doesn't exist.
        Some(Error::NotFound(app_id.clone()))
    } else if is("Application is not allowed to use stubDownload") {
        Some(Error::Unsupported(format!(
            "downloading {app_id} from the Galaxy Store without its app"
        )))
    } else if is("This request is blocked. Please contact administrator of Galaxy Store server.") {
        // Seen for a single package, while others weren't blocked.
        Some(Error::BlockedByAntiBot)
    } else {
        Some(Error::Parse("it refuses for an unknown reason".into()))
    }
}

fn unknown_sdk(phone: Phone<'_>) -> Error {
    let sdk = phone.sdk;
    if phone.is_sdk_requested {
        Error::Unsupported(format!("API level {sdk} at the Galaxy Store"))
    } else {
        Error::InvalidConfig(format!("the Galaxy Store doesn't know the sdk {sdk}"))
    }
}

/// Reads a number that has digits only, unlike `parse`, which also accepts a sign.
fn number(text: &str) -> Option<u64> {
    let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| is_number)
}
