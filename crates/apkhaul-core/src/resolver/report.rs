use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Serialize, Serializer};

use super::known_signer::SignerCheck;
use crate::Error;
use crate::archive::PackageInfo;
use crate::model::{ArtifactKind, Checksum, PackageId, TrustLevel, VersionInfo};

/// What was downloaded, from where, and which stores couldn't deliver it.
#[derive(Debug, Serialize)]
pub struct DownloadReport {
    /// ID of the store that delivered.
    pub source: String,
    /// Requested package.
    pub package_id: PackageId,
    /// What the store calls the version. The name in the package can be another one.
    pub version_name: Option<String>,
    /// How far the store vouches for the release.
    pub trust_level: TrustLevel,
    /// Whether the signer is the right one. It says nothing about files without a signature.
    pub signer_check: SignerCheck,
    /// The builds, the best match first. There is only one unless the query asked for all.
    pub variants: Vec<DownloadedVariant>,
    /// Stores that were asked before and couldn't deliver, in the order of the search.
    pub passed_over: Vec<PassedOver>,
}

/// One build of a downloaded release.
#[derive(Debug, Serialize)]
pub struct DownloadedVariant {
    /// What the APKs are together: identity and signers are the same in each one, and the ABIs are
    /// those of all.
    pub package: PackageInfo,
    /// The files. An installation needs all of them.
    pub files: Vec<DownloadedArtifact>,
}

/// A downloaded file.
#[derive(Debug, Serialize)]
pub struct DownloadedArtifact {
    /// Where it is. If the path isn't Unicode, the JSON form has replacement characters in it.
    #[serde(serialize_with = "serialize_path")]
    pub path: PathBuf,
    /// What it is.
    pub kind: ArtifactKind,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 of the content.
    pub sha256: Checksum,
    /// What the signature of the developer covers.
    pub signature: SignatureCoverage,
    /// What the file says about itself, unless it is one without a signature.
    pub package: Option<PackageInfo>,
}

/// The usual form of a path fails if it isn't Unicode, and then the whole report would be lost.
fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}

/// What the signature of the developer covers. Nothing but the store vouches for the rest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureCoverage {
    /// What is in the file, which is an APK. An old signature (scheme v1) leaves out the directory
    /// `META-INF`.
    File,
    /// The APKs in an XAPK, but not what else is in it, such as an expansion file.
    ApksInside,
    /// Nothing, as for expansion files (OBB) and `.dm` files.
    Nothing,
}

impl SignatureCoverage {
    pub(super) const fn of(kind: ArtifactKind) -> Self {
        match kind {
            ArtifactKind::Apk | ArtifactKind::SplitApk => Self::File,
            ArtifactKind::Xapk => Self::ApksInside,
            ArtifactKind::Obb | ArtifactKind::DexMetadata => Self::Nothing,
        }
    }
}

/// Versions of a package in all stores that have one that matches.
#[derive(Debug, Serialize)]
pub struct VersionReport {
    /// The versions, in the order of the stores and then in that of each store.
    pub versions: Vec<ListedVersion>,
    /// The other stores, in their order.
    pub passed_over: Vec<PassedOver>,
}

/// A version and the store that offers it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ListedVersion {
    /// ID of the store.
    pub source: String,
    /// The version.
    #[serde(flatten)]
    pub version: VersionInfo,
}

/// A store that didn't deliver.
#[derive(Debug, Serialize)]
pub struct PassedOver {
    /// ID of the store.
    pub source: String,
    /// What it means for the search.
    pub outcome: Outcome,
    /// What happened.
    pub error: Error,
}

/// What the answer of a store that didn't deliver means.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It says that it doesn't have what was requested.
    Unavailable,
    /// It can't do what was requested, so it may have the release.
    Unsupported,
    /// It or its release is less trusted than requested, or it isn't known who signs the package.
    Untrusted,
    /// Something went wrong, so nobody knows whether it has the release.
    Failed,
    /// What it delivered didn't pass a check and was removed.
    Rejected,
}

/// Why no store had a result.
#[derive(Debug, Serialize)]
pub struct ResolverError {
    /// What the answers of all stores amount to.
    #[serde(flatten)]
    pub cause: Cause,
    /// Stores that were asked and couldn't deliver, in the order of the search.
    pub passed_over: Vec<PassedOver>,
}

impl ResolverError {
    /// Sums up a search in which every store was passed over.
    pub(super) fn of_all(passed_over: Vec<PassedOver>) -> Self {
        let has = |outcome| passed_over.iter().any(|it| it.outcome == outcome);
        let cause = if has(Outcome::Failed) {
            Cause::Failed
        } else if has(Outcome::Rejected) {
            Cause::Rejected
        } else if has(Outcome::Unsupported) && !has(Outcome::Unavailable) {
            Cause::Unsupported
        } else {
            Cause::NotFound
        };
        Self { cause, passed_over }
    }

    /// Whether a batch should end with it, because it is about the request, the configuration, or an account.
    /// Only the user can correct that. Packages after it may have other stores, but most of them would fail
    /// for the same reason.
    #[must_use]
    pub const fn ends_a_batch(&self) -> bool {
        matches!(
            self.cause,
            Cause::Stopped { source: None, .. }
                | Cause::Stopped {
                    error: Error::InvalidConfig(_) | Error::AuthRequired(_),
                    ..
                }
        )
    }
}

/// What the answers of all stores amount to if there is no result.
#[derive(Debug, Serialize, thiserror::Error)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum Cause {
    /// No store is known to have a release that is trusted enough. One that doesn't support the request may
    /// have it nevertheless.
    #[error("no store is known to have it")]
    NotFound,
    /// None of the stores can do what was requested, so one of them may have the release.
    #[error("no store supports the request")]
    Unsupported,
    /// The checks refused what a store delivered, and no other one is known to have the release.
    #[error("what a store delivered was refused, and no other store is known to have it")]
    Rejected,
    /// At least one store failed, so the release may exist.
    #[error("no store delivered it, and at least one failed")]
    Failed,
    /// An error that another store can't make up for ended the search.
    #[error("{}", stopped_at(source.as_deref()))]
    Stopped {
        /// ID of the store with the error, or `None` if the request itself is wrong.
        source: Option<String>,
        /// The error.
        #[source]
        error: Error,
    },
}

fn stopped_at(source: Option<&str>) -> String {
    source.map_or_else(
        || "the request is invalid".to_owned(),
        |source| format!("the search stopped at {source}"),
    )
}

impl fmt::Display for ResolverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.cause.fmt(f)
    }
}

impl std::error::Error for ResolverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.source()
    }
}
