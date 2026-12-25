use super::index::Build;
use crate::model::{Abi, PackageId, ResolveQuery, VersionQuery};
use crate::{Error, Result};

/// Builds that match everything in the query, in the same order. The newest version is one of many
/// here.
pub(super) fn matching<'a>(
    builds: &'a [Build],
    query: &'a ResolveQuery,
) -> impl Iterator<Item = &'a Build> {
    builds.iter().filter(|build| {
        has_version(build, &query.version)
            && runs_on_sdk(build, query.target_sdk)
            && rank(build, &query.abis).is_some()
    })
}

/// The build that matches best, or all matching ones of that version, the best first.
pub(super) fn best<'a>(
    app_id: &PackageId,
    builds: &'a [Build],
    query: &ResolveQuery,
) -> Result<Vec<&'a Build>> {
    let is_latest = query.version == VersionQuery::Latest;
    let builds = builds.iter().filter(|build| {
        has_version(build, &query.version)
            && (build.is_suggested || !is_latest)
            && runs_on_sdk(build, query.target_sdk)
    });
    let mut builds = builds.peekable();
    if builds.peek().is_none() {
        return Err(Error::VersionNotFound {
            package: app_id.clone(),
            version: query.version.clone(),
        });
    }
    let matching = builds.filter_map(|build| Some((rank(build, &query.abis)?, build)));
    let matching: Vec<_> = matching.collect();
    let Some((_, newest)) = matching.first() else {
        return Err(Error::ArchNotAvailable {
            package: app_id.clone(),
            requested: query.abis.clone(),
        });
    };

    // Builds for different ABIs share the name, but not the code.
    let is_same_version = |build: &Build| {
        build.version_code == newest.version_code
            || (build.version_name.is_some() && build.version_name == newest.version_name)
    };
    let mut same: Vec<(usize, &Build)> = Vec::new();
    for (rank, build) in &matching {
        // Some developers never change the name. The newest build for the same ABIs replaces others.
        let is_replaced = |(_, newer): &(usize, &Build)| {
            newer.abis == build.abis && newer.version_code > build.version_code
        };
        if is_same_version(build) && !same.iter().any(is_replaced) {
            same.push((*rank, *build));
        }
    }
    // The sort is stable, so the newest one comes first among equal ones.
    same.sort_by_key(|(rank, _)| *rank);
    if !query.all_variants {
        same.truncate(1);
    }
    Ok(same.into_iter().map(|(_, build)| build).collect())
}

fn has_version(build: &Build, version: &VersionQuery) -> bool {
    match version {
        VersionQuery::Latest => true,
        VersionQuery::VersionName(name) => build.version_name.as_ref() == Some(name),
        VersionQuery::VersionCode(code) => build.version_code == *code,
    }
}

fn runs_on_sdk(build: &Build, sdk: Option<u32>) -> bool {
    sdk.is_none_or(|sdk| {
        build.min_sdk.is_none_or(|min| min <= sdk) && build.max_sdk.is_none_or(|max| sdk <= max)
    })
}

/// How far down the list of acceptable ABIs the first one is that the build supports.
fn rank(build: &Build, acceptable: &[Abi]) -> Option<usize> {
    if acceptable.is_empty() || build.abis == [Abi::Universal] {
        return Some(0);
    }
    acceptable.iter().position(|abi| build.abis.contains(abi))
}
