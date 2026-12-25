//! Types shared by the store adapters, the resolver, and the CLI.

mod abi;
mod checksum;
mod download_url;
mod package_id;
mod query;
mod release;
mod trust;

#[cfg(test)]
mod tests;

pub use abi::Abi;
pub use checksum::{Checksum, ChecksumAlgorithm};
pub use download_url::DownloadUrl;
pub use package_id::PackageId;
pub(crate) use query::normalized_locale;
pub use query::{ResolveQuery, VersionQuery};
pub use release::{ArtifactKind, DownloadArtifact, ReleaseVariant, ResolvedRelease, VersionInfo};
pub use trust::TrustLevel;
