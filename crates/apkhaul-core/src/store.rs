//! The interface of a store adapter.

use async_trait::async_trait;
use serde::Serialize;

use crate::Result;
use crate::model::{PackageId, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo};

#[cfg(test)]
mod tests;

/// What a store can do and how far it is trusted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct StoreCapabilities {
    /// Highest trust level a release of the store can have.
    pub max_trust_level: TrustLevel,
    /// Whether [`Store::list_versions`] is supported.
    pub list_versions: bool,
    /// Whether a release can be requested by `versionName`.
    pub version_name: bool,
    /// Whether a release can be requested by `versionCode`.
    pub version_code: bool,
    /// Whether the store itself shows who signed a package, so that a comparison with Google Play adds
    /// nothing: the signed index of an F-Droid repository has the checksum of every APK. Most apps there
    /// have another signer than on Google Play.
    pub vouches_for_signer: bool,
}

/// A source of Android packages.
///
/// An operation or a query option that the store can't handle returns
/// [`Error::Unsupported`](crate::Error::Unsupported) instead of an empty or approximate result.
#[async_trait]
pub trait Store: Send + Sync {
    /// Stable name of the store on the command line, in the configuration, and in the output.
    fn id(&self) -> &str;

    /// What the store can do. The answer doesn't need a request.
    fn capabilities(&self) -> StoreCapabilities;

    /// Lists the versions of a package that match the query, the newest first.
    ///
    /// [`VersionQuery::Latest`](crate::model::VersionQuery::Latest) doesn't restrict them. The list is
    /// empty if the store has the package, but no version that matches.
    async fn list_versions(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<Vec<VersionInfo>>;

    /// Finds the release that matches the query best and the files to download for it.
    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease>;
}
