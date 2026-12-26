//! APKPure, a third-party store that also has old versions.

mod api;
mod selection;

#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use async_trait::async_trait;

use crate::http::HttpClient;
use crate::model::{
    Abi, PackageId, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo, VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Request};
use selection::Selection;

const TRUST_LEVEL: TrustLevel = TrustLevel::ThirdPartyUntrusted;

/// Devices that can run every build between them, except those for nothing but MIPS or RISC-V. 64-bit
/// ones also run 32-bit code.
const ALL_DEVICES: [Abi; 2] = [Abi::Arm64V8a, Abi::X86_64];

/// [APKPure](https://apkpure.com) as a store.
///
/// It names the size and the SHA-1 of each file. They show that a download is complete, but not that
/// it is what the developer published, so everything is [`TrustLevel::ThirdPartyUntrusted`].
///
/// # Versions
///
/// The newest version is the one with the highest `versionCode`. A version is all builds with the
/// same `versionName`, even if their `versionCode`s differ. For an app that never changes its
/// `versionName`, that is every build it ever had.
///
/// With [`target_sdk`](ResolveQuery::target_sdk), the store leaves out what needs a newer Android
/// version. Without it, the newest version is found even if few devices can run it.
/// [`region`](ResolveQuery::region) isn't supported.
///
/// # ABIs
///
/// The store doesn't say which ABIs a build has. If the query names some, `resolve` looks into the
/// remote files, the newest version first, until it finds a version with a build for one of them.
/// The first ABI in the query that any build of this version supports decides which build is the
/// best. After 48 files, it gives up with [`Error::Unsupported`].
///
/// If the server or the kind of XAPK doesn't let it look into a file, only the store's own selection
/// for a device with the requested ABI is left. Such a build comes after those that are known to
/// match, but before older versions, and its [`abis`](crate::model::ReleaseVariant::abis) are empty.
/// It may turn out to have only 32-bit code although a 64-bit ABI was requested. The store has no
/// such selection for `riscv64` and for builds without native code, so then the build doesn't count,
/// and the result is [`Error::Unsupported`] if there is no other one.
///
/// If the query names no ABI, builds for ARM devices come before those for x86 ones, and builds for
/// nothing but MIPS aren't found. Those for nothing but RISC-V never are, because the store knows no
/// such device. A package with nothing else counts as missing.
///
/// `list_versions` always relies on the selection of the store, because looking into every file
/// would take too long. It therefore also lists versions that such a device runs only through
/// another ABI, such as 32-bit code on `arm64-v8a` or `armeabi` on `armeabi-v7a`, which `resolve`
/// then doesn't find. The ABIs in its result are empty too, as are those of a release that was
/// requested for any ABI.
#[derive(Clone, Debug)]
pub struct ApkPure {
    api: Api,
}

/// A build and the devices the store offers it for.
struct Offer {
    build: api::Build,
    /// In the order of the request. Never empty.
    devices: Vec<Abi>,
    /// Place in the query of the first ABI that the build may have.
    preference: usize,
}

impl ApkPure {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = "apkpure";

    /// Uses a client that was [set up](HttpClient::for_store) for this store.
    #[must_use]
    pub fn new(client: HttpClient) -> Self {
        Self {
            api: Api::new(client),
        }
    }

    /// Builds of the requested version, the highest `versionCode` first. There is at least one.
    async fn find(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<Vec<Offer>> {
        if query.region.is_some() {
            return Err(Error::Unsupported("choosing a country at APKPure".into()));
        }
        let is_requested = |offer: &Offer| match &query.version {
            VersionQuery::Latest => true,
            VersionQuery::VersionName(name) => offer.build.version_name.as_ref() == Some(name),
            VersionQuery::VersionCode(code) => offer.build.version_code == *code,
        };
        let list = async |devices: &[(usize, Abi)], sdk| {
            let locale = query.locale.as_deref();
            self.list(app_id, devices, sdk, locale).await
        };
        let devices = devices(&query.abis);
        let offers = list(&devices, query.target_sdk).await?;
        let has_package = !offers.is_empty();
        let requested: Vec<_> = offers.into_iter().filter(is_requested).collect();
        if !requested.is_empty() {
            return Ok(requested);
        }

        // The store doesn't say what it left out for the device, so only a list for all devices
        // tells why the build is missing.
        let is_filtered = !query.abis.is_empty() || query.target_sdk.is_some();
        let all = if is_filtered {
            list(&self::devices(&[]), None).await?
        } else {
            Vec::new()
        };
        if !has_package && all.is_empty() {
            return Err(Error::NotFound(app_id.clone()));
        }
        let exists = all.iter().any(is_requested);
        let is_too_new = exists
            && query.target_sdk.is_some()
            && (query.abis.is_empty() || list(&devices, None).await?.iter().any(is_requested));
        if is_too_new {
            tracing::debug!(%app_id, "the version needs a higher API level");
        }
        if !exists || is_too_new {
            return Err(Error::VersionNotFound {
                package: app_id.clone(),
                version: query.version.clone(),
            });
        }
        Err(Error::ArchNotAvailable {
            package: app_id.clone(),
            requested: query.abis.clone(),
        })
    }

    /// Builds for any of the devices, the highest `versionCode` first.
    async fn list(
        &self,
        app_id: &PackageId,
        devices: &[(usize, Abi)],
        sdk: Option<u32>,
        locale: Option<&str>,
    ) -> Result<Vec<Offer>> {
        let mut offers: Vec<Offer> = Vec::new();
        let mut places: HashMap<_, usize> = HashMap::new();
        for &(preference, device) in devices {
            let request = Request {
                app_id,
                device,
                sdk,
                locale,
            };
            for build in self.api.builds(request).await? {
                // The URL of the same file differs from answer to answer.
                let file = build.artifact.as_ref().ok();
                let checksum = file.and_then(|file| file.checksums.first().copied());
                let key = (build.version_code, build.version_name.clone(), checksum);
                match places.entry(key) {
                    Entry::Occupied(place) => offers[*place.get()].devices.push(device),
                    Entry::Vacant(place) => {
                        place.insert(offers.len());
                        offers.push(Offer {
                            build,
                            devices: vec![device],
                            preference,
                        });
                    }
                }
            }
        }
        offers.sort_by_key(|offer| Reverse(offer.build.version_code));
        Ok(offers)
    }
}

#[async_trait]
impl Store for ApkPure {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TRUST_LEVEL,
            list_versions: true,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<Vec<VersionInfo>> {
        let (universal, native): (Vec<Abi>, Vec<Abi>) =
            query.abis.iter().partition(|abi| **abi == Abi::Universal);
        let is_only_universal = native.is_empty() && !universal.is_empty();
        if is_only_universal || !native.into_iter().all(has_devices) {
            return Err(Error::Unsupported(
                "listing the versions for such an ABI at APKPure".into(),
            ));
        }
        let offers = match self.find(app_id, query).await {
            // The store has the package, only nothing matches.
            Err(Error::VersionNotFound { .. } | Error::ArchNotAvailable { .. }) => Vec::new(),
            result => result?,
        };
        let mut seen = HashSet::new();
        Ok(offers
            .into_iter()
            .map(|offer| (offer.build.version_name, offer.build.version_code))
            .filter(|version| seen.insert(version.clone()))
            .map(|(version_name, version_code)| VersionInfo {
                version_name,
                version_code: Some(version_code),
                abis: Vec::new(),
                trust_level: TRUST_LEVEL,
            })
            .collect())
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let versions = by_version(self.find(app_id, query).await?);
        let mut selection = Selection::new(self.api.client(), query);
        for (version_name, offers) in versions {
            let variants = selection.choose(offers).await?;
            if !variants.is_empty() {
                return Ok(ResolvedRelease {
                    source: Self::ID.into(),
                    package_id: app_id.clone(),
                    version_name,
                    trust_level: TRUST_LEVEL,
                    variants,
                });
            }
        }
        Err(selection.failure(app_id))
    }
}

/// Whether the store knows devices with this main ABI and lists what they can run.
fn has_devices(abi: Abi) -> bool {
    !matches!(abi, Abi::Universal | Abi::Riscv64)
}

/// Devices to ask the store about to get every build for one of the ABIs, each with the place of its
/// ABI in the query.
fn devices(abis: &[Abi]) -> Vec<(usize, Abi)> {
    if abis.is_empty() {
        return ALL_DEVICES.into_iter().enumerate().collect();
    }
    let mut devices: Vec<(usize, Abi)> = Vec::new();
    for (place, &abi) in abis.iter().enumerate() {
        if abi != Abi::Universal && devices.iter().all(|(_, device)| *device != abi) {
            devices.push((place, abi));
        }
    }
    // Builds without native code are in every list, so the first one has some that match the most
    // preferred ABI, whatever that is.
    match devices.first_mut() {
        Some((place, _)) => *place = 0,
        None => devices.push((0, Abi::Arm64V8a)),
    }
    devices
}

/// Puts the builds of each version together. They aren't always next to each other, because the
/// `versionCode` of a build can depend on its ABI.
fn by_version(offers: Vec<Offer>) -> Vec<(Option<String>, Vec<Offer>)> {
    let mut versions: Vec<(Option<String>, Vec<Offer>)> = Vec::new();
    let mut places = HashMap::new();
    for offer in offers {
        let name = offer.build.version_name.clone();
        // Without a name, only the code tells the versions apart.
        let code = name.is_none().then_some(offer.build.version_code);
        let place = *places.entry((name.clone(), code)).or_insert(versions.len());
        match versions.get_mut(place) {
            Some((_, version)) => version.push(offer),
            None => versions.push((name, vec![offer])),
        }
    }
    versions
}
