use serde::{Deserialize, Serialize};

use super::{Abi, Checksum, DownloadUrl, PackageId, TrustLevel};

/// What a downloaded file is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// A complete APK, or the base APK of a split package.
    Apk,
    /// An archive with an APK or a set of split APKs, and sometimes OBB files.
    Xapk,
    /// A configuration or feature split that is installed together with a base APK.
    SplitApk,
    /// An expansion file.
    Obb,
    /// A profile for ahead-of-time compilation (`.dm`).
    DexMetadata,
}

/// A version that a store offers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VersionInfo {
    /// `versionName`, if the store reports it.
    pub version_name: Option<String>,
    /// `versionCode`, if the store reports it.
    pub version_code: Option<i64>,
    /// Supported ABIs. [`Abi::Universal`] stands for a build without native code, and an empty
    /// list for a store that doesn't say.
    pub abis: Vec<Abi>,
    /// How far the store can vouch for this version.
    pub trust_level: TrustLevel,
}

/// A release that a store found for a query.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ResolvedRelease {
    /// [`Store::id`](crate::store::Store::id) of the store.
    pub source: String,
    /// Package the release belongs to.
    pub package_id: PackageId,
    /// `versionName`, if the store reports it.
    pub version_name: Option<String>,
    /// How far the store can vouch for this release.
    pub trust_level: TrustLevel,
    /// Alternative builds, the best match first. There is only one, unless the query asks for
    /// [`all_variants`](super::ResolveQuery::all_variants).
    pub variants: Vec<ReleaseVariant>,
}

/// One build of a release.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReleaseVariant {
    /// `versionCode`, if the store reports it. Builds for different ABIs often have different ones.
    pub version_code: Option<i64>,
    /// Supported ABIs, with the same meaning as in [`VersionInfo::abis`].
    pub abis: Vec<Abi>,
    /// Files of the build. An installation needs all of them.
    pub artifacts: Vec<DownloadArtifact>,
}

/// A file to download.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DownloadArtifact {
    /// What the file is.
    pub kind: ArtifactKind,
    /// What the store calls the file, such as `config.arm64_v8a` for a split. The store can put
    /// anything here, so sanitize it before it becomes a part of a path.
    pub name: Option<String>,
    /// Where to download it.
    pub url: DownloadUrl,
    /// Size in bytes, if the store reports it.
    pub size: Option<u64>,
    /// All checksums the store reports. The file must match every one.
    pub checksums: Vec<Checksum>,
}
