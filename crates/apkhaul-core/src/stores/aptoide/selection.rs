use std::cmp::Reverse;

use super::api::{Device, Upload, Version};
use crate::archive::remote_abis_of_artifacts;
use crate::http::HttpClient;
use crate::model::{Abi, DownloadArtifact, ResolveQuery, VersionQuery};
use crate::{Error, Result};

/// ABIs that nearly every build is for, the preferred one first.
const COMMON: [Abi; 4] = [Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86_64, Abi::X86];

/// All ABIs. A build without native code is found for each of them.
const ALL: [Abi; 8] = [
    Abi::Arm64V8a,
    Abi::ArmeabiV7a,
    Abi::Armeabi,
    Abi::X86_64,
    Abi::X86,
    Abi::Mips64,
    Abi::Mips,
    Abi::Riscv64,
];

/// An upload that the store found for a device.
pub(super) struct Candidate {
    pub(super) upload: Upload,
    pub(super) device: Device,
    /// Place of the device in the order of preference.
    pub(super) place: usize,
}

/// The equally trusted uploads of one version. There is at least one.
pub(super) struct Best {
    version: Version,
    candidates: Vec<Candidate>,
}

impl Best {
    /// Takes out the uploads of the best version: the most trusted one, then the one with the highest
    /// `versionCode`, then the one for the preferred device.
    pub(super) fn take_from(candidates: &mut Vec<Candidate>) -> Option<Self> {
        let best = candidates.iter().max_by_key(|candidate| {
            let version = &candidate.upload.version;
            (version.trust_level, version.code, Reverse(candidate.place))
        })?;
        let version = best.upload.version.clone();
        let (best, rest) = std::mem::take(candidates)
            .into_iter()
            .partition(|candidate| belong_together(&candidate.upload.version, &version));
        *candidates = rest;
        Some(Self {
            version,
            candidates: best,
        })
    }

    /// Query for exactly this version.
    pub(super) fn query(&self) -> VersionQuery {
        match &self.version.name {
            Some(name) => VersionQuery::VersionName(name.clone()),
            None => VersionQuery::VersionCode(self.version.code),
        }
    }

    /// Adds an upload of the version for another device.
    pub(super) fn add(&mut self, candidate: Candidate) {
        if belong_together(&candidate.upload.version, &self.version) {
            self.candidates.push(candidate);
        } else {
            let code = candidate.upload.version.code;
            tracing::debug!(code, "left out an upload that is less trusted");
        }
    }

    /// The uploads, the one for the preferred device first.
    pub(super) fn into_candidates(mut self) -> Vec<Candidate> {
        self.candidates.sort_by_key(|candidate| candidate.place);
        self.candidates
    }
}

/// Whether two uploads can be in the same release. Builds of a version for different ABIs often have
/// different `versionCode`s, so only the name tells.
fn belong_together(one: &Version, other: &Version) -> bool {
    one.trust_level == other.trust_level
        && one.name == other.name
        && (one.name.is_some() || one.code == other.code)
}

/// Devices to look for a build for, the preferred one first.
pub(super) fn devices_for_build(query: &ResolveQuery) -> Vec<Device> {
    let abis: &[Abi] = match &query.abis[..] {
        [] if query.all_variants => &ALL,
        [] => &COMMON,
        abis => abis,
    };
    devices(abis, query.target_sdk)
}

/// A device for each ABI.
pub(super) fn devices(abis: &[Abi], sdk: Option<u32>) -> Vec<Device> {
    let mut devices = Vec::new();
    for &abi in abis {
        let abi = Some(abi);
        let device = Device { abi, sdk };
        if !devices.contains(&device) {
            devices.push(device);
        }
    }
    devices
}

/// Finds out the ABIs of a build that the store found for a device. The list is empty if there is no
/// way to tell. The result is `None` if the build isn't for the device.
///
/// `base_abis` are those that the store names for the base APK.
pub(super) async fn abis_for(
    client: &HttpClient,
    query: &ResolveQuery,
    device: Device,
    base_abis: Vec<Abi>,
    has_abi_split: bool,
    artifacts: &[DownloadArtifact],
) -> Result<Option<Vec<Abi>>> {
    let is_named = match device.abi {
        Some(abi) => base_abis.contains(&abi),
        None => !base_abis.is_empty(),
    };
    // A split says more about a package than its base APK. If the store names nothing or something
    // that doesn't fit, only the files tell.
    let abis = if is_named && !has_abi_split {
        base_abis
    } else {
        match remote_abis_of_artifacts(client, artifacts).await {
            Err(Error::Unsupported(_)) if query.abis.is_empty() => Vec::new(),
            Err(Error::Unsupported(why)) => {
                tracing::debug!(why, "passed over a build for an unknown ABI");
                return Ok(None);
            }
            // If the store names ABIs although no file has native code, a split must be missing.
            Ok(abis) if abis == [Abi::Universal] && !base_abis.is_empty() => Vec::new(),
            abis => abis?,
        }
    };
    // An upload that was requested by its ID comes with the splits it has, even if none is for the device.
    let is_for = |abi| abis.contains(&abi) || abis.contains(&Abi::Universal);
    let fits = query.abis.is_empty() || abis.is_empty() || device.abi.is_none_or(is_for);
    if !fits {
        tracing::debug!(
            ?abis,
            "passed over a build that isn't for the requested ABI"
        );
    }
    Ok(fits.then_some(abis))
}
