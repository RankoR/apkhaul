//! Samsung's Galaxy Store, through the API that apps from Samsung update themselves with.

mod api;
mod phone;
mod xml;

#[cfg(test)]
mod tests;

use async_trait::async_trait;

use crate::archive::matching_abis;
use crate::config::{Config, GALAXY_STORE, GalaxyStoreConfig};
use crate::http::HttpClient;
use crate::model::{
    Abi, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo,
    VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Build, Width};
use phone::Phone;

const TRUST_LEVEL: TrustLevel = TrustLevel::OfficialStore;

/// The [Galaxy Store](https://galaxystore.samsung.com) of Samsung.
///
/// It needs no account, but without one it offers only some packages: most apps from Samsung itself
/// and few others, such as OneDrive. For the rest, it doesn't say whether it has them, so an app that
/// can be found on its website may be an [`Error::NotFound`] here. It blocks the requests for some
/// packages, which is an [`Error::BlockedByAntiBot`].
///
/// It doesn't say what an app costs either. None of the apps that it offered so far was a paid one,
/// but the adapter couldn't tell.
///
/// The store names the size of a file, but no checksum. The file is what Samsung offers only because
/// both the answer and the file come over `https`.
///
/// # Phone
///
/// The store chooses the build for a phone, which [`GalaxyStoreConfig`] describes. By default it is a
/// German one with the newest Android version, and [`target_sdk`](ResolveQuery::target_sdk) replaces
/// the API level. Unless the configuration names a device, the model changes with the API level.
///
/// The region can't be chosen by [`region`](ResolveQuery::region), only by the options `mcc`, `mnc`,
/// and `csc`. The [`locale`](ResolveQuery::locale) has no effect, because the files are the same for
/// every language.
///
/// # Versions
///
/// Only the newest build for the phone is available. A query for another version is an
/// [`Error::VersionNotFound`], even if the store has it for other phones.
/// [`all_variants`](ResolveQuery::all_variants) and `list_versions` aren't supported.
///
/// # ABIs
///
/// The store has builds with 64-bit and with 32-bit code, sometimes of different versions. The first
/// ABI in the query decides which one it is asked for first, or
/// [`arch`](GalaxyStoreConfig::arch) if there is none. The other one is only the second choice, if the
/// first one is missing, is another version than the requested one, or doesn't run on any of the
/// ABIs.
///
/// The store doesn't say which ABIs a build has. If the query names some, `resolve` looks into the
/// remote file. Otherwise, the ABIs of the release are empty.
///
/// # No matching build
///
/// If the store has the package, but no build for the query, the error is
///
/// - [`Error::ArchNotAvailable`] if the requested version runs on none of the ABIs,
/// - [`Error::VersionNotFound`] if only another version than the requested one is available, or if
///   there are builds for the configured API level, but not for `target_sdk`,
/// - [`Error::Unsupported`] if there is none for this phone or region. The store doesn't say whether
///   the model, the API level, or the region is the reason. With a configured device, this is also the
///   error for a `target_sdk` without builds, because that model may never have had this Android
///   version.
#[derive(Clone, Debug)]
pub struct GalaxyStore {
    api: Api,
    options: GalaxyStoreConfig,
}

impl GalaxyStore {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = GALAXY_STORE;

    /// Sets up the store with the options in `config`. `client` is the one that
    /// [`HttpClient::for_store`] returns for `galaxy-store`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if an option is malformed. Whether the store knows the device and the
    /// API level turns out with the first query.
    pub fn new(config: &Config, client: HttpClient) -> Result<Self> {
        let options = config.galaxy_store.clone();
        phone::check(&options)?;
        Ok(Self {
            api: Api::new(client),
            options,
        })
    }

    /// Why the store has no build for the phone of a query.
    async fn missing(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
        phone: Phone<'_>,
        widths: [Width; 2],
    ) -> Error {
        let usual = Phone::new(&self.options, None);
        // A configured device may be the reason itself, so its builds for another level say nothing.
        if phone.sdk != usual.sdk && self.options.device.is_none() {
            for width in widths {
                match self.api.newest(app_id, usual, width).await {
                    Ok(Some(_)) => return version_not_found(app_id, query),
                    Ok(None) => {}
                    Err(error) => return error,
                }
            }
        }
        let sdk = if phone.is_sdk_requested { "" } else { " sdk," };
        Error::Unsupported(format!(
            "getting {app_id} from the Galaxy Store for the model {} with API level {} in this region \
             (options device,{sdk} mcc, mnc, and csc)",
            phone.model, phone.sdk
        ))
    }
}

#[async_trait]
impl Store for GalaxyStore {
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
            "listing the versions of a package in the Galaxy Store".into(),
        ))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        if query.all_variants {
            return Err(Error::Unsupported(
                "requesting all variants of a version in the Galaxy Store".into(),
            ));
        }
        if query.region.is_some() {
            return Err(Error::Unsupported(
                "choosing a country in the Galaxy Store by another way than the options mcc, mnc, \
                 and csc"
                    .into(),
            ));
        }
        let phone = Phone::new(&self.options, query.target_sdk);
        let mut native = query.abis.iter().filter(|abi| **abi != Abi::Universal);
        let widths = Width::starting_with(*native.next().unwrap_or(&self.options.arch));
        let mut failure = None;
        for width in widths {
            let Some(build) = self.api.newest(app_id, phone, width).await? else {
                continue;
            };
            if !is_requested(&build, &query.version) {
                failure.get_or_insert_with(|| version_not_found(app_id, query));
                continue;
            }
            let url = &build.artifact.url;
            match matching_abis(self.api.client(), app_id, &query.abis, url).await {
                Ok(abis) => return Ok(release(app_id, build, abis)),
                Err(error @ Error::ArchNotAvailable { .. }) => failure = Some(error),
                Err(error) => return Err(error),
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Err(self.missing(app_id, query, phone, widths).await),
        }
    }
}

fn is_requested(build: &Build, version: &VersionQuery) -> bool {
    match version {
        VersionQuery::Latest => true,
        VersionQuery::VersionName(name) => build.version_name.as_ref() == Some(name),
        VersionQuery::VersionCode(code) => build.version_code == *code,
    }
}

fn version_not_found(app_id: &PackageId, query: &ResolveQuery) -> Error {
    Error::VersionNotFound {
        package: app_id.clone(),
        version: query.version.clone(),
    }
}

fn release(app_id: &PackageId, build: Build, abis: Vec<Abi>) -> ResolvedRelease {
    ResolvedRelease {
        source: GALAXY_STORE.to_owned(),
        package_id: app_id.clone(),
        version_name: build.version_name,
        trust_level: TRUST_LEVEL,
        variants: vec![ReleaseVariant {
            version_code: Some(build.version_code),
            abis,
            artifacts: vec![build.artifact],
        }],
    }
}
