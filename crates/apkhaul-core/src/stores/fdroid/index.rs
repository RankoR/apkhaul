//! Both formats of the index, reduced to what is needed to choose and download an APK.
//!
//! <https://f-droid.org/docs/All_our_APIs/>

use std::cmp::Reverse;
use std::collections::HashMap;
use std::{fmt, slice};

use aws_lc_rs::digest::{SHA256, digest};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::model::{Abi, Checksum, ChecksumAlgorithm, DownloadUrl};
use crate::{Error, Result};

/// Content of a file in a signed JAR.
pub(super) trait Signed: DeserializeOwned + Send + 'static {
    const JAR: &str;
    const FILE: &str;

    /// When the repository made the index, in milliseconds since 1970.
    fn timestamp(&self) -> u64;
}

/// `entry.json`, which says what the index in the second format has to be.
#[derive(Debug, Deserialize)]
pub(super) struct Entry {
    timestamp: u64,
    pub(super) index: File,
}

impl Signed for Entry {
    const JAR: &str = "entry.jar";
    const FILE: &str = "entry.json";

    fn timestamp(&self) -> u64 {
        self.timestamp
    }
}

/// A file of the repository.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct File {
    /// Path from the address of the repository.
    pub(super) name: String,
    #[serde(deserialize_with = "sha256")]
    pub(super) sha256: Checksum,
    pub(super) size: u64,
}

/// `index-v1.json`
#[derive(Deserialize)]
pub(super) struct IndexV1 {
    repo: RepoV1,
    apps: Vec<AppV1>,
    /// The builds with the suggested signer come first.
    packages: HashMap<String, Vec<PackageV1>>,
}

#[derive(Deserialize)]
struct RepoV1 {
    timestamp: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppV1 {
    package_name: String,
    suggested_version_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackageV1 {
    apk_name: String,
    hash: String,
    hash_type: String,
    size: u64,
    version_code: i64,
    version_name: Option<String>,
    #[serde(default)]
    nativecode: Vec<String>,
    min_sdk_version: Option<u32>,
    max_sdk_version: Option<u32>,
    signer: Option<String>,
}

impl Signed for IndexV1 {
    const JAR: &str = "index-v1.jar";
    const FILE: &str = "index-v1.json";

    fn timestamp(&self) -> u64 {
        self.repo.timestamp
    }
}

/// `index-v2.json`
#[derive(Deserialize)]
struct IndexV2 {
    packages: HashMap<String, PackageV2>,
}

#[derive(Deserialize)]
struct PackageV2 {
    metadata: MetadataV2,
    versions: HashMap<String, VersionV2>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetadataV2 {
    preferred_signer: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionV2 {
    file: File,
    manifest: ManifestV2,
    /// Empty if the version is stable.
    #[serde(default)]
    release_channels: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestV2 {
    version_code: i64,
    version_name: Option<String>,
    #[serde(default)]
    nativecode: Vec<String>,
    #[serde(default)]
    uses_sdk: UsesSdkV2,
    max_sdk_version: Option<u32>,
    signer: Option<SignerV2>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsesSdkV2 {
    min_sdk_version: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignerV2 {
    sha256: Vec<String>,
    #[serde(default)]
    has_multiple_signers: bool,
}

/// An APK in the repository.
#[derive(Clone, Debug)]
pub(super) struct Build {
    pub(super) version_code: i64,
    pub(super) version_name: Option<String>,
    /// As in [`VersionInfo::abis`](crate::model::VersionInfo::abis), in ascending order.
    pub(super) abis: Vec<Abi>,
    pub(super) min_sdk: Option<u32>,
    pub(super) max_sdk: Option<u32>,
    /// Whether it has the signer that the repository suggests. It may offer the same version from
    /// the developer and from itself.
    pub(super) is_preferred: bool,
    /// Whether it may be the latest version. See [`FDroid::resolve`](super::FDroid) for the rules.
    pub(super) is_suggested: bool,
    pub(super) file: File,
}

/// Builds of all packages.
pub(super) struct Index(HashMap<String, Vec<Build>>);

impl fmt::Debug for Index {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Index({} packages)", self.0.len())
    }
}

impl Index {
    /// Checks that the content is the file that the entry describes and reads it.
    pub(super) fn parse_v2(content: &[u8], file: &File) -> Result<Self> {
        if content.len() as u64 != file.size {
            return Err(Error::SizeMismatch {
                expected: file.size,
                actual: content.len() as u64,
            });
        }
        let mut actual = [0; 32];
        actual.copy_from_slice(digest(&SHA256, content).as_ref());
        let actual = Checksum::Sha256(actual);
        if actual != file.sha256 {
            return Err(Error::ChecksumMismatch {
                expected: file.sha256,
                actual,
            });
        }
        let index: IndexV2 = parse("index-v2.json", content)?;
        let packages = index.packages.into_iter().map(|(id, package)| {
            let preferred = package.metadata.preferred_signer.as_ref();
            let builds = package.versions.into_values().map(|version| {
                let manifest = version.manifest;
                let signer = manifest.signer.as_ref();
                let signers = signer.map(|signer| &*signer.sha256);
                let has_multiple_signers = signer.is_some_and(|signer| signer.has_multiple_signers);
                Build {
                    version_code: manifest.version_code,
                    version_name: manifest.version_name,
                    abis: abis(&manifest.nativecode),
                    min_sdk: manifest.uses_sdk.min_sdk_version,
                    max_sdk: manifest.max_sdk_version,
                    is_preferred: preferred
                        .zip(signers)
                        .is_some_and(|(preferred, signers)| signers.contains(preferred)),
                    is_suggested: version.release_channels.is_empty()
                        && !has_multiple_signers
                        && is_accepted(signers, preferred),
                    file: version.file,
                }
            });
            (id, sorted(builds.collect()))
        });
        Ok(Self(packages.collect()))
    }

    /// The builds of a package, the newest first.
    pub(super) fn builds(&self, package: &str) -> Option<&[Build]> {
        let builds = self.0.get(package)?;
        (!builds.is_empty()).then_some(builds)
    }
}

impl TryFrom<IndexV1> for Index {
    type Error = Error;

    fn try_from(index: IndexV1) -> Result<Self> {
        let suggested = index.apps.into_iter().filter_map(|app| {
            let code = app.suggested_version_code?.parse().ok()?;
            Some((app.package_name, code))
        });
        let suggested: HashMap<String, i64> = suggested.collect();
        let packages = index.packages.into_iter().map(|(id, packages)| {
            let suggested = suggested.get(&id);
            let preferred = packages.first().and_then(|first| first.signer.clone());
            let builds = packages.into_iter().map(|package| {
                if package.hash_type != "sha256" {
                    return Err(Error::Unsupported(format!(
                        "an F-Droid index with checksums of the type {:?}",
                        package.hash_type
                    )));
                }
                Ok(Build {
                    version_code: package.version_code,
                    version_name: package.version_name,
                    abis: abis(&package.nativecode),
                    min_sdk: package.min_sdk_version,
                    max_sdk: package.max_sdk_version,
                    is_preferred: package.signer == preferred,
                    // Newer ones are a beta. If the repository doesn't say which version it
                    // suggests, F-Droid's client offers none at all, but this doesn't restrict them.
                    is_suggested: suggested.is_none_or(|code| package.version_code <= *code)
                        && is_accepted(
                            package.signer.as_ref().map(slice::from_ref),
                            preferred.as_ref(),
                        ),
                    file: File {
                        name: package.apk_name,
                        sha256: Checksum::from_hex(ChecksumAlgorithm::Sha256, &package.hash)?,
                        size: package.size,
                    },
                })
            });
            Ok((id, sorted(builds.collect::<Result<_>>()?)))
        });
        packages.collect::<Result<_>>().map(Self)
    }
}

/// Whether the signers of a build include the one that the repository suggests. Unknown ones are no
/// reason to leave the build out.
fn is_accepted(signers: Option<&[String]>, preferred: Option<&String>) -> bool {
    signers
        .zip(preferred)
        .is_none_or(|(signers, preferred)| signers.contains(preferred))
}

/// Reads JSON. The message has no content of the file.
pub(super) fn parse<T: DeserializeOwned>(name: &str, content: &[u8]) -> Result<T> {
    serde_json::from_slice(content)
        .map_err(|error| Error::Parse(format!("malformed {name}: {error}")))
}

/// Address of a file in the repository.
pub(super) fn file_url(repository: &DownloadUrl, name: &str) -> Result<DownloadUrl> {
    let mut url = repository.expose().clone();
    let name = name.strip_prefix('/').unwrap_or(name);
    // `Url` silently leaves out segments that are dots, and before that, tabs and line breaks.
    if name.contains(char::is_control)
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(Error::Parse(format!(
            "malformed name of a file in the F-Droid index: {name:?}"
        )));
    }
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(name.split('/'));
    }
    DownloadUrl::parse(url.as_str())
}

fn sha256<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Checksum, D::Error> {
    let hex = String::deserialize(deserializer)?;
    Checksum::from_hex(ChecksumAlgorithm::Sha256, &hex).map_err(serde::de::Error::custom)
}

/// ABIs in the form of [`Build::abis`]. Some repositories list directories that aren't ABIs.
fn abis(nativecode: &[String]) -> Vec<Abi> {
    if nativecode.is_empty() {
        return vec![Abi::Universal];
    }
    let known = nativecode.iter().filter_map(|name| name.parse().ok());
    let mut known: Vec<_> = known.filter(|abi| *abi != Abi::Universal).collect();
    known.sort_unstable();
    known.dedup();
    known
}

/// The newest first. The order of builds with the same version is always the same.
fn sorted(mut builds: Vec<Build>) -> Vec<Build> {
    builds.sort_by(|a, b| {
        let key = |build: &Build| Reverse((build.version_code, build.is_preferred));
        key(a)
            .cmp(&key(b))
            .then_with(|| a.file.name.cmp(&b.file.name))
    });
    builds
}
