//! Xiaomi GetApps, the store on Xiaomi phones, which is called Mi Store in China.

mod api;
mod signature;

#[cfg(test)]
mod tests;

use std::cmp::Reverse;

use async_trait::async_trait;

use crate::archive::remote_abis_of_artifacts;
use crate::config::{Config, GetAppsRegion, XIAOMI_GETAPPS};
use crate::http::HttpClient;
use crate::model::{
    Abi, DownloadArtifact, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel,
    VersionInfo, VersionQuery, normalized_locale,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Build, DEFAULT_COUNTRY, Endpoints, Listing, Obstacle, Offer, Region, Request};

/// [Xiaomi GetApps](https://global.app.mi.com) as a store.
///
/// The Chinese store refuses to name a file unless the request has the signature that its own app is
/// known to send. The key is public. The store for other countries gets no signature, because it doesn't
/// ask for one.
///
/// [`Error::BlockedByAntiBot`] means that a store took a request for abuse. The Chinese one says so about
/// every request with a signature that it doesn't accept, so this is also what happens if it changes the
/// key. The other one has not been seen to say it.
///
/// # Regions
///
/// Xiaomi runs one store for mainland China and one for about 110 other countries, and they have
/// different apps. [`region`](ResolveQuery::region) decides: `CN` stands for the first one, and any
/// other country for the second one. Without it, the
/// [configuration](crate::config::XiaomiGetAppsConfig) does, and then the second one is asked for
/// Indonesia, as its website does. A package that only the other store has counts as missing.
///
/// If the second store has a package for Indonesia, but not for the requested country, the result is
/// [`Error::RegionNotAvailable`]. A package that it has for neither counts as missing, even if there
/// is a third country that it is offered in.
///
/// # Trust
///
/// The Chinese store is a [`TrustLevel::OfficialStore`]: it names the publisher of each app. The other
/// one doesn't always do that, so it is a [`TrustLevel::ThirdPartyTrusted`]. Both name the size and the
/// MD5 of each file, which show that a download is complete, but not that nobody replaced it on purpose.
///
/// # Versions
///
/// There is no list of versions. The store offers one version to a device, and this is an older one if
/// the device can't run the newest. A version that is requested by its name must be the offered one or
/// the newest. In China, a `versionCode` finds every version that the store still has for some device.
///
/// An older build also comes instead of the newest one if a store doesn't explain why it withholds that
/// one from the device for one of the ABIs, or if the ABIs of its file can't be found out. As it isn't
/// known whether the newest build would do, this logs a warning with its `versionCode`. If no build is
/// left, it is an [`Error::Unsupported`]. Only the store for other countries never gives a reason, so
/// an ABI without a build doesn't count there, as long as the store has one for another ABI.
///
/// # ABIs
///
/// The store selects the build by the main ABI and the API level of the device. It is asked once for each
/// ABI in the query, or for `arm64-v8a` if there is none. Among the answers, the highest
/// `versionCode` comes first, and then the order of the query. As the store also offers builds for ARM
/// to x86 devices, `resolve` looks into the remote file and takes only a build that has code for one of
/// the ABIs. If the query names none, [`abis`](ReleaseVariant::abis) is empty.
///
/// # Limits
///
/// [`all_variants`](ResolveQuery::all_variants) is an [`Error::Unsupported`]. So is a build with
/// expansion files, because no known answer describes them, and a package that the Chinese store knows,
/// but doesn't offer, such as `com.miui.calculator`.
///
/// The language in [`locale`](ResolveQuery::locale) is passed on to the store.
#[derive(Clone, Debug)]
pub struct XiaomiGetApps {
    api: Api,
    region: GetAppsRegion,
}

impl XiaomiGetApps {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = XIAOMI_GETAPPS;

    /// Sets up the store with the options in `config`. `client` is the one that
    /// [`HttpClient::for_store`] returns for this store.
    #[must_use]
    pub fn new(config: &Config, client: HttpClient) -> Self {
        Self::at(Endpoints::default(), config, client)
    }

    fn at(endpoints: Endpoints, config: &Config, client: HttpClient) -> Self {
        Self {
            api: Api::new(client, endpoints),
            region: config.xiaomi_getapps.region,
        }
    }

    fn region(&self, query: &ResolveQuery) -> Result<Region> {
        let country = match (query.country()?, self.region) {
            (Some(country), _) => country,
            (None, GetAppsRegion::Cn) => return Ok(Region::China),
            (None, GetAppsRegion::Global) => DEFAULT_COUNTRY.to_owned(),
        };
        Ok(if country == "CN" {
            Region::China
        } else {
            Region::Global { country }
        })
    }
}

#[async_trait]
impl Store for XiaomiGetApps {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: trust_level(&Region::China),
            list_versions: false,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported(
            "listing the versions of a package at Xiaomi GetApps".into(),
        ))
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        if query.all_variants {
            return Err(Error::Unsupported(
                "requesting all variants of a version at Xiaomi GetApps".into(),
            ));
        }
        let region = self.region(query)?;
        let language = language(query.locale.as_deref(), &region)?;
        let listing = self.api.find(app_id, &region, &language).await?;
        let mut builds = Vec::new();
        let mut has_gap = false;
        for device in devices(&query.abis) {
            let request = Request {
                app_id,
                id: listing.id,
                region: &region,
                language: &language,
                device,
                sdk: query.target_sdk,
                version: pinned_code(&query.version, &listing).filter(|_| region == Region::China),
            };
            match self.api.build(request).await? {
                Offer::Build(build) => builds.push(build),
                Offer::NoSuchVersion => {}
                Offer::Nothing => has_gap = true,
            }
        }
        let has_builds = !builds.is_empty();
        builds.retain(|build| is_requested(build, &query.version));
        let (mut fitting, others): (Vec<_>, Vec<_>) =
            builds.into_iter().partition(|build| fits(build, query));
        fitting.sort_by_key(|build| Reverse(build.version_code));
        let selection = Selection {
            app_id,
            query,
            region: &region,
            listing: &listing,
            has_builds,
            has_gap,
            others,
        };

        let mut inspected = Vec::new();
        let mut uncertain = Vec::new();
        for build in fitting {
            let artifacts = build.artifacts?;
            // The store can give the same files to several ABIs, and name another server each time.
            let files: Vec<_> = artifacts.iter().map(|it| it.checksums.clone()).collect();
            if inspected.contains(&files) {
                continue;
            }
            inspected.push(files);
            let abis = match self.abis(app_id, &artifacts, &query.abis).await {
                Ok(Some(abis)) => abis,
                Ok(None) => continue,
                Err(error @ Error::Unsupported(_)) => {
                    uncertain.push((build.version_code, error));
                    continue;
                }
                Err(error) => return Err(error),
            };
            selection.warn_about_better_builds(build.version_code, &uncertain);
            return Ok(ResolvedRelease {
                source: Self::ID.into(),
                package_id: app_id.clone(),
                version_name: build.version_name,
                trust_level: trust_level(&region),
                variants: vec![ReleaseVariant {
                    version_code: Some(build.version_code),
                    abis,
                    artifacts,
                }],
            });
        }
        Err(match uncertain.into_iter().next() {
            Some((_, error)) => error,
            None => selection.failure(!inspected.is_empty()),
        })
    }
}

impl XiaomiGetApps {
    /// Looks into the files of a build. Returns its ABIs, or `None` if it runs on none of the requested
    /// ones.
    ///
    /// The list is empty if any ABI will do, because then there is no need for a request.
    async fn abis(
        &self,
        app_id: &PackageId,
        artifacts: &[DownloadArtifact],
        requested: &[Abi],
    ) -> Result<Option<Vec<Abi>>> {
        if requested.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let abis = remote_abis_of_artifacts(self.api.client(), artifacts).await?;
        if abis.is_empty() {
            return Err(Error::Unsupported(format!(
                "finding out the ABIs of {app_id} at Xiaomi GetApps before the download"
            )));
        }
        let is_match =
            abis.contains(&Abi::Universal) || requested.iter().any(|abi| abis.contains(abi));
        Ok(is_match.then_some(abis))
    }
}

fn is_requested(build: &Build, version: &VersionQuery) -> bool {
    match version {
        VersionQuery::Latest => true,
        VersionQuery::VersionName(name) => build.version_name.as_ref() == Some(name),
        VersionQuery::VersionCode(code) => build.version_code == *code,
    }
}

fn fits(build: &Build, query: &ResolveQuery) -> bool {
    match build.obstacle {
        None => true,
        // The store was asked for an ABI only because it demands one.
        Some(Obstacle::Abi) => query.abis.is_empty() && query.target_sdk.is_none(),
        Some(Obstacle::Sdk | Obstacle::Unknown) => false,
    }
}

/// What is known about the answers for the devices of a query, apart from the builds that fit.
struct Selection<'a> {
    app_id: &'a PackageId,
    query: &'a ResolveQuery,
    region: &'a Region,
    listing: &'a Listing,
    /// Whether the store named a build for any device, of whatever version.
    has_builds: bool,
    /// Whether it named none for a device, and no reason.
    has_gap: bool,
    /// The builds of the requested version that don't fit.
    others: Vec<Build>,
}

impl Selection<'_> {
    /// Says which builds could have been a better choice than the one with this `versionCode`.
    /// `uncertain` are those whose ABIs can't be found out.
    fn warn_about_better_builds(&self, chosen: i64, uncertain: &[(i64, Error)]) {
        let app_id = self.app_id;
        for (version_code, error) in uncertain {
            tracing::warn!(%app_id, version_code, %error, "passed over a build with unknown ABIs");
        }
        for build in &self.others {
            let version_code = build.version_code;
            if build.obstacle == Some(Obstacle::Unknown) && version_code > chosen {
                tracing::warn!(%app_id, version_code, "the store withholds a build and doesn't say why");
            }
        }
        let version_code = self.listing.version_code;
        if self.has_gap && self.query.version == VersionQuery::Latest && version_code > chosen {
            tracing::warn!(%app_id, version_code, "the store has no file for an ABI and doesn't say why");
        }
    }

    /// Why no build is left. `is_mismatch` tells that the files of some have code for other ABIs.
    fn failure(&self, is_mismatch: bool) -> Error {
        let app_id = self.app_id;
        let is_held_back = |obstacle| {
            let mut others = self.others.iter();
            others.any(|build| build.obstacle == Some(obstacle))
        };
        // What isn't explained comes first, because it could be anything, even a failure of the store.
        if is_held_back(Obstacle::Unknown) {
            return Error::Unsupported(format!(
                "{app_id} on such a device, for a reason that Xiaomi GetApps doesn't explain"
            ));
        }
        // The global store never explains it, so there it is normal for an ABI without a build.
        if self.has_gap && (*self.region == Region::China || !self.has_builds) {
            return Error::Unsupported(format!(
                "downloading {app_id} from Xiaomi GetApps, which has it, but names no file for this query \
                 and doesn't explain why"
            ));
        }
        if is_held_back(Obstacle::Sdk) {
            tracing::debug!(%app_id, "the version needs a higher API level");
            return self.version_not_found();
        }
        if is_mismatch {
            return self.arch_not_available();
        }
        if is_held_back(Obstacle::Abi) {
            return if self.query.abis.is_empty() {
                Error::Unsupported(format!(
                    "finding out at Xiaomi GetApps which API level {app_id} needs, because it isn't \
                     for ARM devices"
                ))
            } else {
                self.arch_not_available()
            };
        }

        // The newest version exists, so it is the device that doesn't get it. With an API level, that
        // could be the reason too.
        let is_newest =
            pinned_code(&self.query.version, self.listing) == Some(self.listing.version_code);
        if self.has_builds
            && is_newest
            && !self.query.abis.is_empty()
            && self.query.target_sdk.is_none()
        {
            return self.arch_not_available();
        }
        self.version_not_found()
    }

    fn version_not_found(&self) -> Error {
        Error::VersionNotFound {
            package: self.app_id.clone(),
            version: self.query.version.clone(),
        }
    }

    fn arch_not_available(&self) -> Error {
        Error::ArchNotAvailable {
            package: self.app_id.clone(),
            requested: self.query.abis.clone(),
        }
    }
}

/// The level is the same for every app of a store.
const fn trust_level(region: &Region) -> TrustLevel {
    match region {
        Region::China => TrustLevel::OfficialStore,
        Region::Global { .. } => TrustLevel::ThirdPartyTrusted,
    }
}

/// `versionCode` of the requested version, if it is known before the store is asked for it.
fn pinned_code(version: &VersionQuery, listing: &Listing) -> Option<i64> {
    match version {
        VersionQuery::VersionCode(code) => Some(*code),
        VersionQuery::VersionName(name) if listing.version_name.as_ref() == Some(name) => {
            Some(listing.version_code)
        }
        VersionQuery::Latest | VersionQuery::VersionName(_) => None,
    }
}

/// Devices to ask the store about, each one once.
fn devices(abis: &[Abi]) -> Vec<Abi> {
    let mut devices = Vec::new();
    for abi in abis {
        // Every device can run a build without native code.
        let device = match abi {
            Abi::Universal => Abi::Arm64V8a,
            abi => *abi,
        };
        if !devices.contains(&device) {
            devices.push(device);
        }
    }
    if devices.is_empty() {
        devices.push(Abi::Arm64V8a);
    }
    devices
}

/// `en` for `en-US`.
fn language(locale: Option<&str>, region: &Region) -> Result<String> {
    let Some(locale) = locale else {
        return Ok(match region {
            Region::China => "zh".into(),
            Region::Global { .. } => "en".into(),
        });
    };
    let locale = normalized_locale(locale)
        .ok_or_else(|| Error::Parse(format!("invalid locale {locale:?}")))?;
    let language = locale.split('_').next().unwrap_or_default();
    Ok(language.to_ascii_lowercase())
}
