//! Tencent MyApp (应用宝, Yingyongbao), a third-party store for China.

mod api;
mod website;

#[cfg(test)]
mod tests;

use async_trait::async_trait;

use crate::archive::matching_abis;
use crate::http::HttpClient;
use crate::model::{
    PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo, VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Build};

const TRUST_LEVEL: TrustLevel = TrustLevel::ThirdPartyUntrusted;

/// [Tencent MyApp](https://sj.qq.com) as a store.
///
/// It names the size and the SHA-256 of each file. They show that a download is the file that the
/// store has, but not that it is what the developer published: the store also has apps that somebody
/// else published and signed with another key. So everything is
/// [`TrustLevel::ThirdPartyUntrusted`].
///
/// # Versions
///
/// The store has only the latest version of an app. A query for another one is an
/// [`Error::VersionNotFound`], as is one for a device with a lower API level
/// ([`target_sdk`](ResolveQuery::target_sdk)) than the version needs. If the store doesn't say which
/// API level that is, such a query is an [`Error::Unsupported`]. `list_versions` isn't supported.
///
/// An app that the store knows but doesn't offer is an [`Error::Unsupported`] too, for example a game
/// that can only be preordered. The store may describe a file of such an app nevertheless, so
/// `resolve` also asks its website. If the website names another version than the store, the result is
/// [`Error::Unsupported`] as well, because the described file could be an unreleased update.
///
/// # ABIs
///
/// There is one APK for all devices. If the query names ABIs, `resolve` looks into the remote file to
/// find out whether it has code for one of them. If that isn't possible, the result is
/// [`Error::Unsupported`]. The likely cause is that the server doesn't have the file: it then
/// redirects to a web page. For a query without ABIs, those of the build stay unknown, and a missing
/// file is noticed only by the download.
///
/// # Language and country
///
/// The files are the same for everyone, so the [`locale`](ResolveQuery::locale) doesn't matter. The
/// store has no countries to choose from, so [`region`](ResolveQuery::region) isn't supported.
#[derive(Clone, Debug)]
pub struct TencentMyApp {
    api: Api,
}

impl TencentMyApp {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = "tencent-myapp";

    /// Uses a client that was [set up](HttpClient::for_store) for this store.
    #[must_use]
    pub fn new(client: HttpClient) -> Self {
        Self {
            api: Api::new(client),
        }
    }
}

#[async_trait]
impl Store for TencentMyApp {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TRUST_LEVEL,
            list_versions: false,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported(
            "listing the versions of a package at Tencent MyApp".into(),
        ))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        if query.region.is_some() {
            return Err(Error::Unsupported(
                "choosing a country at Tencent MyApp".into(),
            ));
        }
        let build = self.api.latest(app_id).await?;
        if !is_requested(&build, &query.version) || !runs_on(&build, app_id, query.target_sdk)? {
            return Err(Error::VersionNotFound {
                package: app_id.clone(),
                version: query.version.clone(),
            });
        }
        let url = &build.artifact.url;
        let abis = matching_abis(self.api.client(), app_id, &query.abis, url).await?;
        Ok(ResolvedRelease {
            source: Self::ID.into(),
            package_id: app_id.clone(),
            version_name: Some(build.version_name),
            trust_level: TRUST_LEVEL,
            variants: vec![ReleaseVariant {
                version_code: Some(build.version_code),
                abis,
                artifacts: vec![build.artifact],
            }],
        })
    }
}

fn is_requested(build: &Build, version: &VersionQuery) -> bool {
    match version {
        VersionQuery::Latest => true,
        VersionQuery::VersionName(name) => build.version_name == *name,
        VersionQuery::VersionCode(code) => build.version_code == *code,
    }
}

/// Whether a device with this API level can run the build.
fn runs_on(build: &Build, app_id: &PackageId, sdk: Option<u32>) -> Result<bool> {
    let Some(sdk) = sdk else {
        return Ok(true);
    };
    let min_sdk = build.min_sdk.ok_or_else(|| {
        Error::Unsupported(format!(
            "Tencent MyApp doesn't say which API level {app_id} needs"
        ))
    })?;
    if min_sdk > sdk {
        tracing::debug!(%app_id, min_sdk, "the version needs a higher API level");
    }
    Ok(min_sdk <= sdk)
}
