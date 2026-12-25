//! Finds the files for a query. The store shows each device only a part of them.

use std::cmp::Reverse;
use std::collections::HashSet;

use super::api::{App, Build, Language};
use super::device::Device;
use super::session::Session;
use super::{arch_not_available, rank, unclear_version};
use crate::model::{Abi, ResolveQuery, VersionQuery};
use crate::{Error, Result};

/// API levels that together get every one. A device with at least 34 doesn't get files for old API
/// levels, and an older one doesn't get those that need a newer one.
const ALL_SDKS: [u32; 2] = [33, 99];

/// Devices that together get every ABI. The store shows a device only one of the files with the same
/// `versionCode`, and those are usually builds for different ABIs of the first three kinds.
const ALL_DEVICES: [&[Abi]; 4] = [
    &[Abi::Arm64V8a],
    &[Abi::ArmeabiV7a, Abi::Armeabi],
    &[Abi::X86_64, Abi::Riscv64],
    &[Abi::X86, Abi::Mips, Abi::Mips64],
];

/// Most files that are read for one query. One that several devices get counts for each. The longest
/// list seen has more than 500, and a query without ABIs reads up to eight lists.
const MAX_FILES: usize = 20_000;

/// Which files are searched for. The fewer are enough, the fewer devices are needed.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Extent {
    /// Every one that the store shows to any device.
    All,
    /// At least the best one for the query.
    Best,
    /// Any one, to find out whether there is one.
    Any,
}

/// Files that match a query.
#[derive(Default)]
pub(super) struct Found {
    /// The highest `versionCode` first.
    pub(super) builds: Vec<Build>,
    /// Whether the first file of a list has no `versionCode`. It could be newer than all of these.
    pub(super) hides_newest: bool,
}

/// The search for one query.
pub(super) struct Search<'a> {
    session: &'a Session,
    app: &'a App<'a>,
    query: &'a ResolveQuery,
    language: &'a Language,
    /// API levels and ABIs of the devices whose lists were read. Another list for the same ones would only
    /// have the same files again.
    asked: HashSet<(u32, Abi)>,
    files_left: usize,
}

impl<'a> Search<'a> {
    pub(super) fn new(
        session: &'a Session,
        app: &'a App<'a>,
        query: &'a ResolveQuery,
        language: &'a Language,
    ) -> Self {
        Self {
            session,
            app,
            query,
            language,
            asked: HashSet::new(),
            files_left: MAX_FILES,
        }
    }

    /// Builds of the requested version. There may be none.
    pub(super) async fn find(&mut self, extent: Extent) -> Result<Found> {
        let query = self.query;
        self.list(&query.abis, query.target_sdk, extent).await
    }

    /// The error for a query without a build. It takes more devices, because the store doesn't say what
    /// it left out for the others.
    pub(super) async fn why_nothing(&mut self) -> Result<Error> {
        let query = self.query;
        if query.target_sdk.is_some() && self.has_any(&query.abis).await? {
            tracing::debug!(package = %self.app.package, "the version is for another API level");
        } else if !query.abis.is_empty() && self.has_any(&[]).await? {
            return Ok(arch_not_available(self.app.package, query));
        }
        Ok(Error::VersionNotFound {
            package: self.app.package.clone(),
            version: query.version.clone(),
        })
    }

    /// Whether the requested version exists for one of the ABIs, whatever the API level.
    async fn has_any(&mut self, abis: &[Abi]) -> Result<bool> {
        let found = self.list(abis, None, Extent::Any).await?;
        Ok(!found.builds.is_empty())
    }

    async fn list(&mut self, abis: &[Abi], sdk: Option<u32>, extent: Extent) -> Result<Found> {
        let query = self.query;
        let is_wanted = |build: &Build| {
            // The store should already have left out what needs a higher API level.
            let needs_more = sdk.is_some_and(|sdk| build.min_sdk.is_some_and(|min| min > sdk));
            is_requested(build, query) && !needs_more
        };
        let is_enough = |builds: &[Build]| extent != Extent::All && builds.iter().any(is_wanted);
        let fits = |build: &Build| abis.is_empty() || rank(build, abis).is_some();

        let mut found = Found::default();
        let mut is_unclear = false;
        let mut seen = HashSet::new();
        for (device, is_last_level) in devices(abis, sdk, extent) {
            let asked = &mut self.asked;
            let is_new = |abi: &&Abi| asked.insert((device.sdk, **abi));
            if device.abis.iter().filter(is_new).count() == 0 {
                continue;
            }
            let left = &mut self.files_left;
            let list = self
                .app
                .builds(self.session, &device, self.language, left, is_enough);
            let list = list.await?;
            found.hides_newest |= list.first().is_some_and(|it| it.version_code.is_none());
            is_unclear |= list.iter().any(|build| lacks_version(build, query));
            // Without a number, a file can't be recognized, but it can't be downloaded either.
            let is_new = |build: &Build| build.file_id.is_none_or(|id| seen.insert(id));
            let list = list.into_iter().filter(is_wanted);
            found.builds.extend(list.filter(is_new));

            // The devices for the most preferred ABI come first.
            let is_settled = match (extent, &query.version) {
                (Extent::All, _) | (Extent::Best, VersionQuery::Latest) => false,
                // The builds of a version can have different codes, and the highest one is the best.
                (Extent::Best, VersionQuery::VersionName(_)) => is_last_level,
                (Extent::Best, VersionQuery::VersionCode(_)) | (Extent::Any, _) => true,
            };
            if is_settled && found.builds.iter().any(fits) {
                break;
            }
        }
        if is_unclear {
            let package = self.app.package;
            tracing::warn!(%package, "the store lists a file without its version");
            if found.builds.is_empty() {
                return Err(unclear_version());
            }
        }
        let builds = &mut found.builds;
        builds.sort_by_key(|build| Reverse(build.version_code));
        Ok(found)
    }
}

fn is_requested(build: &Build, query: &ResolveQuery) -> bool {
    match &query.version {
        VersionQuery::Latest => !lacks_version(build, query),
        VersionQuery::VersionName(name) => build.version_name.as_ref() == Some(name),
        VersionQuery::VersionCode(code) => build.version_code == Some(*code),
    }
}

/// Whether the store doesn't say what is needed to tell if this is the requested version.
fn lacks_version(build: &Build, query: &ResolveQuery) -> bool {
    match query.version {
        VersionQuery::Latest => build.version_name.is_none() && build.version_code.is_none(),
        VersionQuery::VersionName(_) => build.version_name.is_none(),
        VersionQuery::VersionCode(_) => build.version_code.is_none(),
    }
}

/// Devices to list the files for, and whether each is the last one with its ABIs.
fn devices(abis: &[Abi], sdk: Option<u32>, extent: Extent) -> Vec<(Device, bool)> {
    let sets: Vec<Vec<Abi>> = if !abis.is_empty() {
        // One for each, or the store could hide a build for one of them behind that for another.
        abis.iter().map(|abi| vec![*abi]).collect()
    } else if extent == Extent::All {
        ALL_DEVICES.iter().map(|abis| abis.to_vec()).collect()
    } else {
        vec![ALL_DEVICES.concat()]
    };
    let sdks = sdk.map_or(ALL_SDKS.to_vec(), |sdk| vec![sdk]);
    let mut devices = Vec::new();
    for abis in sets {
        for sdk in &sdks {
            let abis = abis.clone();
            devices.push((Device { sdk: *sdk, abis }, Some(sdk) == sdks.last()));
        }
    }
    devices
}
