//! TapTap, a third-party store for games with one store for China and one for other countries.

mod api;

#[cfg(test)]
mod tests;

use async_trait::async_trait;

use crate::archive::{matching_abis, remote_abis_of_splits};
use crate::config::{Config, TAPTAP, TapTapRegion};
use crate::http::HttpClient;
use crate::model::{
    Abi, ArtifactKind, DownloadArtifact, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease,
    TrustLevel, VersionInfo, VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Build, Delivery, Offer, Shop};

const TRUST_LEVEL: TrustLevel = TrustLevel::ThirdPartyUntrusted;

/// How often a query is answered from the start if the store changes the version in between.
const ATTEMPTS: usize = 2;

/// ABIs to look for, the preferred one first, if the query accepts any.
const DEFAULT_ABIS: [Abi; 3] = [Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86_64];

/// [TapTap](https://www.taptap.io) as a store.
///
/// Developers submit their games themselves, and the store reviews every version. Nevertheless,
/// everything is [`TrustLevel::ThirdPartyUntrusted`]: some games are signed with a debug
/// certificate, which says nothing about who made them, and the only checksum that the store names is
/// an MD5. It shows that a download is complete, but it isn't safe against somebody who prepares two
/// files with the same one.
///
/// # Access
///
/// The store has no public API. The requests are signed like those of its own app, with a key that is
/// the same for everybody. The terms of the store may not allow that, and it can stop working any day.
///
/// # Regions
///
/// The store for China and the one for other countries have different games, and different versions of
/// the same game. The [`region`](ResolveQuery::region) `CN` chooses the former and every other country
/// the latter. For a query without one, the configuration
/// [decides](crate::config::TapTapConfig::region). The other store is never asked instead, so
/// [`Error::NotFound`] means only that the chosen one doesn't have the game.
///
/// The store for other countries is always asked as from the United States (`LOC=US`). Any other country
/// only selects that store, so a game that it offers just there may not be found.
///
/// # Versions
///
/// Only the current version of a game can be requested. A query for another one is an
/// [`Error::VersionNotFound`], as is one for a device with a lower API level
/// ([`target_sdk`](ResolveQuery::target_sdk)) than the version needs. `list_versions` isn't supported.
///
/// A game is an [`Error::Unsupported`] if it isn't free, can only be pre-registered, or has a page
/// without a file, for example because it is only in Google Play.
///
/// # ABIs
///
/// Most games are one APK, some with expansion files. If the query names ABIs, `resolve` looks into the
/// remote file to find out whether it has code for one of them. If the server doesn't let it, the
/// result is [`Error::Unsupported`]. For a query without ABIs, those of the APK stay unknown.
///
/// Games that were uploaded as an app bundle consist of split APKs. The store has a set of them for each
/// ABI, and [`all_variants`](ResolveQuery::all_variants) returns all sets for the requested ABIs. If
/// the query names no ABI, they are `arm64-v8a`, `armeabi-v7a`, and `x86_64`. The store alone
/// chooses the languages and screen densities.
///
/// # Language
///
/// The [`locale`](ResolveQuery::locale) goes to the store, but isn't known to change the files.
#[derive(Clone, Debug)]
pub struct TapTap {
    api: Api,
    region: TapTapRegion,
}

impl TapTap {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = TAPTAP;

    /// Uses the options in `config`, and a client that was [set up](HttpClient::for_store) for this
    /// store.
    #[must_use]
    pub fn new(config: &Config, client: HttpClient) -> Self {
        Self {
            api: Api::new(client),
            region: config.taptap.region,
        }
    }

    /// Answers a query, or returns `None` if the store changed the version in the meantime.
    async fn try_resolve(
        &self,
        shop: &Shop<'_>,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<Option<ResolvedRelease>> {
        let Some(offer) = shop.offer(app_id).await? else {
            return Ok(None);
        };
        let (Offer::Apk(build) | Offer::Bundle(build)) = &offer;
        if !is_requested(build, &query.version) || !runs_on(build, app_id, query.target_sdk)? {
            return Err(Error::VersionNotFound {
                package: app_id.clone(),
                version: query.version.clone(),
            });
        }
        let variants = match &offer {
            Offer::Apk(build) => self.apk(shop, app_id, query, build).await?,
            Offer::Bundle(build) => self.bundles(shop, app_id, query, build).await?,
        };
        Ok(variants.map(|variants| ResolvedRelease {
            source: Self::ID.into(),
            package_id: app_id.clone(),
            version_name: build.version_name.clone(),
            trust_level: TRUST_LEVEL,
            variants,
        }))
    }

    /// The only variant of a game that is an APK.
    async fn apk(
        &self,
        shop: &Shop<'_>,
        app_id: &PackageId,
        query: &ResolveQuery,
        build: &Build,
    ) -> Result<Option<Vec<ReleaseVariant>>> {
        let Some(artifacts) = shop.apk(app_id, build).await? else {
            return Ok(None);
        };
        let url = &artifacts[0].url;
        let abis = matching_abis(self.api.client(), app_id, &query.abis, url).await?;
        Ok(Some(vec![ReleaseVariant {
            version_code: Some(build.version_code),
            abis,
            artifacts,
        }]))
    }

    /// The variants of a game that consists of split APKs: the first one that runs on a requested ABI,
    /// or all of them.
    async fn bundles(
        &self,
        shop: &Shop<'_>,
        app_id: &PackageId,
        query: &ResolveQuery,
        build: &Build,
    ) -> Result<Option<Vec<ReleaseVariant>>> {
        let requested = if query.abis.is_empty() {
            &DEFAULT_ABIS[..]
        } else {
            &query.abis
        };
        let mut variants: Vec<ReleaseVariant> = Vec::new();
        for abi in requested {
            let artifacts = match shop.bundle(app_id, build, *abi).await? {
                Delivery::Files(artifacts) => artifacts,
                Delivery::NoBuild => continue,
                Delivery::Changed => return Ok(None),
            };
            // Without native code, or with that for several ABIs in one APK, it is the same build.
            let is_same = |known: &ReleaseVariant| has_same_files(&known.artifacts, &artifacts);
            if variants.iter().any(is_same) {
                continue;
            }
            let abis = self.abis_of_splits(app_id, query, *abi, &artifacts).await?;
            let Some(abis) = abis else {
                continue;
            };
            variants.push(ReleaseVariant {
                version_code: Some(build.version_code),
                abis,
                artifacts,
            });
            if !query.all_variants {
                break;
            }
        }
        if variants.is_empty() {
            return Err(Error::ArchNotAvailable {
                package: app_id.clone(),
                requested: requested.to_vec(),
            });
        }
        Ok(Some(variants))
    }

    /// Finds out which ABIs a set of splits runs on, because the store doesn't say it. The result is
    /// `None` if the requested one isn't among them.
    async fn abis_of_splits(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
        requested: Abi,
        artifacts: &[DownloadArtifact],
    ) -> Result<Option<Vec<Abi>>> {
        let apks: Vec<_> = artifacts
            .iter()
            .filter(|file| matches!(file.kind, ArtifactKind::Apk | ArtifactKind::SplitApk))
            .map(|file| (file.name.as_deref().unwrap_or_default(), &file.url))
            .collect();
        match remote_abis_of_splits(self.api.client(), &apks).await? {
            Some(abis) if query.abis.is_empty() || abis.supports(requested) => {
                Ok(Some(abis.into()))
            }
            Some(_) => {
                tracing::debug!(%app_id, %requested, "the store sent a build for another ABI");
                Ok(None)
            }
            None if query.abis.is_empty() => Ok(Some(Vec::new())),
            None => Err(Error::Unsupported(format!(
                "finding out the ABIs of {app_id} before the download"
            ))),
        }
    }
}

#[async_trait]
impl Store for TapTap {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TRUST_LEVEL,
            list_versions: false,
            version_name: true,
            version_code: true,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported(
            "listing the versions of a package at TapTap".into(),
        ))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let region = match query.country()?.as_deref() {
            Some("CN") => TapTapRegion::Cn,
            Some(_) => TapTapRegion::Global,
            None => self.region,
        };
        let shop = self.api.shop(region, query.locale.as_deref())?;
        for _ in 0..ATTEMPTS {
            if let Some(release) = self.try_resolve(&shop, app_id, query).await? {
                return Ok(release);
            }
            tracing::debug!(%app_id, "the store described another build than before");
        }
        Err(Error::Parse(format!(
            "the answers from TapTap about {app_id} contradict each other"
        )))
    }
}

fn is_requested(build: &Build, version: &VersionQuery) -> bool {
    match version {
        VersionQuery::Latest => true,
        VersionQuery::VersionName(name) => build.version_name.as_ref() == Some(name),
        VersionQuery::VersionCode(code) => build.version_code == *code,
    }
}

/// Whether a device with this API level can run the build.
fn runs_on(build: &Build, app_id: &PackageId, sdk: Option<u32>) -> Result<bool> {
    let Some(sdk) = sdk else {
        return Ok(true);
    };
    let min_sdk = build.min_sdk.ok_or_else(|| {
        Error::Unsupported(format!("TapTap doesn't say which API level {app_id} needs"))
    })?;
    if min_sdk > sdk {
        tracing::debug!(%app_id, min_sdk, "the version needs a higher API level");
    }
    Ok(min_sdk <= sdk)
}

/// Whether two sets of files are the same, in any order. The URLs differ, because each one is signed
/// anew. No set has two files of the same kind and name.
fn has_same_files(one: &[DownloadArtifact], other: &[DownloadArtifact]) -> bool {
    let is_same = |one: &DownloadArtifact, other: &DownloadArtifact| {
        (one.kind, &one.name, one.size, &one.checksums)
            == (other.kind, &other.name, other.size, &other.checksums)
    };
    one.len() == other.len()
        && one
            .iter()
            .all(|file| other.iter().any(|it| is_same(file, it)))
}
