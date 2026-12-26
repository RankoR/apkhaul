//! Aptoide, a third-party store that anyone can upload to.

mod api;
mod selection;

#[cfg(test)]
mod tests;

use std::cmp::{Ordering, Reverse};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use async_trait::async_trait;

use crate::http::HttpClient;
use crate::model::{
    PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo, VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::{Error, Result};

use api::{Api, Device, Files, Pick, Target, Upload, Version};
use selection::{Best, Candidate, devices, devices_for_build};

/// Most requests for one list of versions. The one of WhatsApp takes eight for 114 versions.
const MAX_PAGES: usize = 50;

/// [Aptoide](https://aptoide.com) as a store.
///
/// # Trust
///
/// Anyone can upload packages under any name, and the store checks them afterwards. What it ranks as
/// `TRUSTED` is [`TrustLevel::ThirdPartyTrusted`]: it found the same app on Google Play or knows the
/// signer. Everything else is [`TrustLevel::ThirdPartyUntrusted`]. That includes real apps whose signer
/// the store doesn't know, but also fakes, and a fake is what `resolve` finds if the store has nothing
/// better for the device. Look at the [`trust_level`](ResolvedRelease::trust_level) of every release.
/// Even trusted versions of one app can have different signers. If the query names no ABI, a version can
/// be more trusted in the list than as a release: the list has the most trusted upload for any ABI, but
/// `resolve` looks for the common ones first.
///
/// The store names the size and the MD5 of each file. They show that a download is complete, but not
/// that it is what the developer published. The store has some files delivered by Google's servers, and
/// they are checked in the same way.
///
/// # Versions
///
/// The latest version is the one that the store prefers for the device, as in its own app: trusted
/// uploads come first. An older one may therefore win over an untrusted one with a higher
/// `versionCode`. `list_versions` is sorted by `versionCode` alone, so its first entry isn't always the
/// latest version in this sense.
///
/// With [`target_sdk`](ResolveQuery::target_sdk), only versions that run on this API level count. The
/// latest version is then the latest of those, and if there is none, or if a requested version needs a
/// higher level, the error is [`Error::VersionNotFound`].
///
/// The list has only one upload for each `versionName`, and with many uploads of the same versions the
/// store may end it too early. A version that is missing there can still be found by its `versionCode`.
/// A list that takes more than 50 requests is an [`Error::Unsupported`].
///
/// With [`region`](ResolveQuery::region), a code of two letters, the store answers as for that country,
/// and otherwise as for the country of the IP address. It ignores codes that it doesn't know.
/// [`locale`](ResolveQuery::locale) isn't supported: the splits for languages are those that somebody
/// uploaded.
///
/// # ABIs
///
/// If the query names several ABIs, `resolve` takes the most trusted upload for any of them, then the
/// one with the highest `versionCode`. Only among builds with the same `versionName` does the order in
/// the query decide. If it names none, builds for ARM devices come before those for x86 ones.
///
/// The ABIs of a release come from the description of the upload or from a look into the remote files.
/// They are empty if neither says anything, and then only the store's own selection vouches for them.
/// `list_versions` always relies on this selection. The ABIs in its result are empty if the store names
/// none, which can mean that there is no native code or that it is in split APKs.
///
/// # Files
///
/// A release has the split APKs for the device, the expansion files, and the modules and asset packs
/// that are installed together with the app. Those that the app requests later are left out.
///
/// If the images are in split APKs, the release has those for 480 dpi, or for an arbitrary density if
/// the store has none for this one. Android scales them. For the modules, the density is always
/// arbitrary.
///
/// With [`all_variants`](ResolveQuery::all_variants), there is at most one build for each ABI. Those that
/// are less trusted than the best one are left out, because a release has only one trust level.
#[derive(Clone, Debug)]
pub struct Aptoide {
    api: Api,
}

impl Aptoide {
    /// [`Store::id`] of this store.
    pub const ID: &'static str = "aptoide";

    /// Uses a client that was [set up](HttpClient::for_store) for this store.
    #[must_use]
    pub fn new(client: HttpClient) -> Self {
        Self {
            api: Api::new(client),
        }
    }

    /// The upload that the store prefers among those of a version for a device.
    async fn find(&self, target: Target<'_>, version: &VersionQuery) -> Result<Option<Upload>> {
        let name = match version {
            VersionQuery::Latest => return self.api.upload(target, Pick::Latest).await,
            VersionQuery::VersionCode(code) => {
                return self.api.upload(target, Pick::VersionCode(*code)).await;
            }
            VersionQuery::VersionName(name) => name,
        };
        let Some(listed) = self.list(target, Some(name)).await?.pop() else {
            return Ok(None);
        };
        let upload = self.find_again(target, Pick::Id(listed.id), &listed);
        Ok(Some(upload.await?))
    }

    /// Asks for an upload that is known from another answer. The result is as little trusted as the
    /// less trusting one of the two.
    async fn find_again(&self, target: Target<'_>, pick: Pick, known: &Version) -> Result<Upload> {
        let mut upload = self.api.upload(target, pick).await?.ok_or_else(|| {
            Error::Parse("Aptoide doesn't have an upload that it has just named".into())
        })?;
        let version = &mut upload.version;
        if (&version.name, version.code) != (&known.name, known.code) {
            return Err(contradiction());
        }
        version.trust_level = known.trust_level.min(version.trust_level);
        Ok(upload)
    }

    /// The files of an upload, with the images for a usual screen if it has them.
    async fn complete(&self, target: Target<'_>, upload: Upload) -> Result<(Version, Files)> {
        let Upload { version, files } = upload;
        let files = files?;
        if !files.is_complete {
            return Err(Error::Unsupported(
                "a package for which Aptoide doesn't have all the split APKs it needs".into(),
            ));
        }
        if !files.split_types.contains("DENSITY") {
            return Ok((version, files));
        }
        let upload = self.find_again(target, Pick::IdForScreen(version.id), &version);
        let Upload {
            version,
            files: for_screen,
        } = upload.await?;
        let for_screen = for_screen?;
        if for_screen.base != files.base {
            return Err(contradiction());
        }
        let has_all_types =
            for_screen.is_complete && for_screen.split_types.is_superset(&files.split_types);
        // Only the images may differ, so nothing else may be missing either.
        if has_all_types && for_screen.artifacts.len() >= files.artifacts.len() {
            return Ok((version, for_screen));
        }
        tracing::debug!(app_id = %target.app_id, "there are no images for a usual screen");
        Ok((version, files))
    }

    /// Lists the versions for a device, or only the one with this name.
    async fn list(&self, target: Target<'_>, name: Option<&str>) -> Result<Vec<Version>> {
        let mut versions = Vec::new();
        let mut known = HashSet::new();
        let mut offset = 0;
        for _ in 0..MAX_PAGES {
            let mut page = self.api.versions(target, offset).await?;
            if page.is_empty() {
                return Ok(versions);
            }
            offset += page.len();
            page.retain(|version| known.insert(version.id));
            if page.is_empty() {
                return Err(Error::Parse(
                    "the list of versions from Aptoide repeats itself".into(),
                ));
            }
            match name {
                None => versions.extend(page),
                Some(_) => {
                    let mut page = page.into_iter();
                    let version = page.find(|version| version.name.as_deref() == name);
                    if let Some(version) = version {
                        return Ok(vec![version]);
                    }
                }
            }
        }
        Err(Error::Unsupported(format!(
            "a list of versions at Aptoide that takes more than {MAX_PAGES} requests"
        )))
    }

    /// Fails if the store doesn't have a version for any device at all.
    async fn check_exists(&self, target: Target<'_>, version: &VersionQuery) -> Result<()> {
        let target = Target {
            device: Device::default(),
            ..target
        };
        // The list is also empty if the package isn't available in the country, but this isn't.
        if self.api.upload(target, Pick::Latest).await?.is_none() {
            return Err(Error::NotFound(target.app_id.clone()));
        }
        let exists = match version {
            VersionQuery::Latest => true,
            VersionQuery::VersionCode(code) => {
                let upload = self.api.upload(target, Pick::VersionCode(*code)).await?;
                upload.is_some()
            }
            VersionQuery::VersionName(name) => {
                let versions = self.list(target, Some(name)).await?;
                !versions.is_empty()
            }
        };
        if exists {
            Ok(())
        } else {
            Err(version_not_found(target.app_id, version))
        }
    }

    /// Why the store has the version, but not for the requested ABIs and API level.
    async fn why_missing(&self, target: Target<'_>, query: &ResolveQuery) -> Result<Error> {
        let mut is_too_new = query.abis.is_empty();
        if query.target_sdk.is_some() {
            for device in devices(&query.abis, None) {
                let target = Target { device, ..target };
                if self.find(target, &query.version).await?.is_some() {
                    is_too_new = true;
                    break;
                }
            }
        }
        if is_too_new {
            tracing::debug!(app_id = %target.app_id, "the version needs a higher API level");
            return Ok(version_not_found(target.app_id, &query.version));
        }
        Ok(arch_not_available(target.app_id, query))
    }

    /// Completes the builds of one version, or only the first one. There is no release if none of them
    /// is for a requested ABI.
    async fn release(
        &self,
        target: Target<'_>,
        query: &ResolveQuery,
        candidates: Vec<Candidate>,
    ) -> Result<Option<ResolvedRelease>> {
        let mut release = None;
        let mut known = HashSet::new();
        for Candidate { upload, device, .. } in candidates {
            let target = Target { device, ..target };
            let (version, files) = self.complete(target, upload).await?;
            let mut artifacts = files.artifacts;
            artifacts.extend(self.api.modules(target, &files.base).await?);
            // A build for several ABIs or without native code is found for each of them.
            let checksums = artifacts.iter().map(|file| file.checksums.clone());
            let key = (version.id, checksums.collect::<Vec<_>>());
            if known.contains(&key) {
                continue;
            }
            let abis = selection::abis_for(
                self.api.client(),
                query,
                device,
                version.base_abis,
                files.split_types.contains("ABI"),
                &artifacts,
            );
            let Some(abis) = abis.await? else {
                continue;
            };
            known.insert(key);
            let release = release.get_or_insert_with(|| ResolvedRelease {
                source: Self::ID.into(),
                package_id: target.app_id.clone(),
                version_name: version.name,
                trust_level: version.trust_level,
                variants: Vec::new(),
            });
            release.trust_level = release.trust_level.min(version.trust_level);
            release.variants.push(ReleaseVariant {
                version_code: Some(version.code),
                abis,
                artifacts,
            });
            if !query.all_variants {
                break;
            }
        }
        Ok(release)
    }
}

#[async_trait]
impl Store for Aptoide {
    fn id(&self) -> &'static str {
        Self::ID
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TrustLevel::ThirdPartyTrusted,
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
        let country = requested_country(query)?;
        let target = Target {
            app_id,
            country: country.as_deref(),
            device: Device::default(),
        };
        let mut devices = devices(&query.abis, query.target_sdk);
        if devices.is_empty() {
            // Without an ABI, the list has the versions for all of them.
            devices.push(Device {
                abi: None,
                sdk: query.target_sdk,
            });
        }
        let mut versions: Vec<VersionInfo> = Vec::new();
        let mut places = HashMap::new();
        for device in devices {
            let target = Target { device, ..target };
            let found = match &query.version {
                VersionQuery::Latest => self.list(target, None).await?,
                VersionQuery::VersionName(name) => self.list(target, Some(name)).await?,
                VersionQuery::VersionCode(_) => {
                    let upload = self.find(target, &query.version).await?;
                    upload.into_iter().map(|upload| upload.version).collect()
                }
            };
            for version in found {
                match places.entry((version.name.clone(), version.code)) {
                    Entry::Occupied(place) => merge(&mut versions[*place.get()], version),
                    Entry::Vacant(place) => {
                        place.insert(versions.len());
                        versions.push(version.into());
                    }
                }
            }
        }
        if versions.is_empty() {
            self.check_exists(target, &VersionQuery::Latest).await?;
        }
        versions.sort_by_key(|version| Reverse(version.version_code));
        Ok(versions)
    }

    async fn resolve(&self, app_id: &PackageId, query: &ResolveQuery) -> Result<ResolvedRelease> {
        let country = requested_country(query)?;
        let target = Target {
            app_id,
            country: country.as_deref(),
            device: Device::default(),
        };
        let is_pinned = query.version != VersionQuery::Latest;
        let devices = devices_for_build(query);
        let mut is_offered = false;
        let mut candidates = Vec::new();
        for (place, &device) in devices.iter().enumerate() {
            let target = Target { device, ..target };
            let Some(upload) = self.find(target, &query.version).await? else {
                if place == 0 {
                    // If it doesn't exist at all, the other devices don't matter.
                    self.check_exists(target, &query.version).await?;
                }
                continue;
            };
            is_offered = true;
            let is_trusted = upload.version.trust_level == TrustLevel::ThirdPartyTrusted;
            let candidate = Candidate {
                upload,
                device,
                place,
            };
            if !(is_pinned && is_trusted) || query.all_variants {
                candidates.push(candidate);
            } else if let Some(release) = self.release(target, query, vec![candidate]).await? {
                // The other devices are less preferred, and no upload is trusted more.
                return Ok(release);
            }
        }
        if !is_offered && query.abis.is_empty() {
            // The version may be only for an ABI that is too rare to ask for.
            let device = Device {
                abi: None,
                sdk: query.target_sdk,
            };
            let target = Target { device, ..target };
            let upload = self.find(target, &query.version).await?;
            candidates.extend(upload.map(|upload| Candidate {
                upload,
                device,
                place: devices.len(),
            }));
        }

        while let Some(mut best) = Best::take_from(&mut candidates) {
            if query.all_variants && !is_pinned {
                // The store prefers another version for these devices, but may have this one too.
                for &Candidate { device, place, .. } in &candidates {
                    let target = Target { device, ..target };
                    if let Some(upload) = self.find(target, &best.query()).await? {
                        best.add(Candidate {
                            upload,
                            device,
                            place,
                        });
                    }
                }
            }
            let builds = best.into_candidates();
            if let Some(release) = self.release(target, query, builds).await? {
                return Ok(release);
            }
        }
        if is_offered {
            // The files turned out to be for other ABIs.
            return Err(arch_not_available(app_id, query));
        }
        Err(self.why_missing(target, query).await?)
    }
}

/// Country that the query names, once it is clear that the store can answer the query.
fn requested_country(query: &ResolveQuery) -> Result<Option<String>> {
    if query.locale.is_some() {
        return Err(Error::Unsupported("choosing a language at Aptoide".into()));
    }
    query.country()
}

/// Adds what another upload of the same version says. The more trusted one counts, because `resolve`
/// takes that one too.
fn merge(info: &mut VersionInfo, other: Version) {
    match other.trust_level.cmp(&info.trust_level) {
        Ordering::Less => {}
        Ordering::Greater => *info = other.into(),
        Ordering::Equal if info.abis.is_empty() || other.base_abis.is_empty() => info.abis.clear(),
        Ordering::Equal => {
            for abi in other.base_abis {
                if !info.abis.contains(&abi) {
                    info.abis.push(abi);
                }
            }
        }
    }
}

impl From<Version> for VersionInfo {
    fn from(version: Version) -> Self {
        Self {
            version_name: version.name,
            version_code: Some(version.code),
            abis: version.base_abis,
            trust_level: version.trust_level,
        }
    }
}

fn contradiction() -> Error {
    Error::Parse("two answers from Aptoide describe the same upload differently".into())
}

fn version_not_found(app_id: &PackageId, version: &VersionQuery) -> Error {
    Error::VersionNotFound {
        package: app_id.clone(),
        version: version.clone(),
    }
}

fn arch_not_available(app_id: &PackageId, query: &ResolveQuery) -> Error {
    Error::ArchNotAvailable {
        package: app_id.clone(),
        requested: query.abis.clone(),
    }
}
