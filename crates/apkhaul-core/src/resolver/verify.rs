use super::PackageRequest;
use crate::archive::{PackageInfo, combine};
use crate::model::{ArtifactKind, ReleaseVariant, ResolvedRelease, VersionQuery};
use crate::{Error, Result};

fn mismatch(why: impl Into<String>) -> Error {
    Error::PackageMismatch(why.into())
}

/// Checks that the APKs of a variant are what was requested and what the store said, and combines what
/// they are. Their signatures are verified already.
pub(super) fn check(
    request: &PackageRequest,
    release: &ResolvedRelease,
    variant: &ReleaseVariant,
    apks: &[(ArtifactKind, PackageInfo)],
) -> Result<PackageInfo> {
    let has_other_role = |(kind, apk): &(ArtifactKind, PackageInfo)| {
        (*kind == ArtifactKind::SplitApk) != apk.split.is_some()
    };
    let packages = apks.iter().map(|(_, apk)| apk.clone()).collect();
    let package = combine(packages, |why| mismatch(why))?;
    if apks.iter().any(has_other_role) {
        return Err(mismatch("the store took a split APK for the base APK"));
    }
    if package.package_id != request.package_id {
        return Err(mismatch(format!(
            "the file is {}, not {}",
            package.package_id, request.package_id
        )));
    }
    check_version(request, release, variant, &package)?;
    check_abis(request, variant, &package)?;
    if let Some(signers) = &request.signers {
        signers.check(&package)?;
    }
    Ok(package)
}

fn check_version(
    request: &PackageRequest,
    release: &ResolvedRelease,
    variant: &ReleaseVariant,
    package: &PackageInfo,
) -> Result<()> {
    let code = package.version_code;
    if let Some(named) = variant.version_code.filter(|named| *named != code) {
        return Err(mismatch(format!(
            "the versionCode is {code}, but the store named {named}"
        )));
    }
    let requested = match &request.query.version {
        VersionQuery::Latest => return Ok(()),
        VersionQuery::VersionCode(requested) if *requested == code => return Ok(()),
        VersionQuery::VersionCode(requested) => {
            return Err(mismatch(format!(
                "the versionCode is {code}, but {requested} was requested"
            )));
        }
        VersionQuery::VersionName(requested) => requested,
    };
    if package.version_name.as_ref() == Some(requested) {
        return Ok(());
    }
    let is_name_of_store = release.version_name.as_ref() == Some(requested);
    match &package.version_name {
        // It is in the resources, so there is only the word of the store.
        None if is_name_of_store => {
            tracing::warn!(
                source = release.source,
                app_id = %request.package_id,
                ?requested,
                code,
                "only the store says that the package has the requested versionName"
            );
            Ok(())
        }
        // A store may shorten the name. The code, which was compared, then shows which version it means.
        Some(name) if is_name_of_store && variant.version_code.is_some() => {
            tracing::warn!(
                source = release.source,
                app_id = %request.package_id,
                ?requested,
                ?name,
                code,
                "the package has another versionName than the store says"
            );
            Ok(())
        }
        name => Err(mismatch(format!(
            "the versionName is {name:?}, but {requested:?} was requested"
        ))),
    }
}

fn check_abis(
    request: &PackageRequest,
    variant: &ReleaseVariant,
    package: &PackageInfo,
) -> Result<()> {
    let requested = &request.query.abis;
    if requested.is_empty() || requested.iter().any(|abi| package.abis.supports(*abi)) {
        return Ok(());
    }
    if variant.abis.is_empty() {
        // The store didn't promise anything else.
        return Err(Error::ArchNotAvailable {
            package: request.package_id.clone(),
            requested: requested.clone(),
        });
    }
    let abis: Vec<_> = package.abis.iter().map(|abi| abi.as_str()).collect();
    Err(mismatch(format!(
        "it has native code only for {}, but the store named another ABI",
        abis.join(", ")
    )))
}
