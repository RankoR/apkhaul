use std::path::PathBuf;

use super::file::{Archive, MAX_UNPACKED, Section};
use super::manifest::Manifest;
use super::zip::Entry;
use super::{ANDROID_MANIFEST, Abis, in_entry, nested_apk, not_an_apk, signature};
use crate::model::{Checksum, PackageId};
use crate::{Error, Result};

const MAX_MANIFEST: u64 = 16 << 20;

/// What a downloaded package is and who signed it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageInfo {
    /// Package name.
    pub package_id: PackageId,
    /// Version code, including the major one in the upper 32 bits.
    pub version_code: i64,
    /// Version name, unless there is none or it is a reference to a resource.
    pub version_name: Option<String>,
    /// Name of the split, or `None` for a base APK and for an XAPK.
    pub split: Option<String>,
    /// ABIs of the native libraries in it. A split without libraries doesn't restrict them.
    pub abis: Abis,
    /// SHA-256 of the certificates the package is signed with, in ascending order.
    pub signers: Vec<Checksum>,
    /// SHA-256 of the certificates that `signers` replaced, the oldest first. The owner of each one
    /// has signed the next one.
    pub past_signers: Vec<Checksum>,
}

/// Verifies the signature of a downloaded APK or XAPK and reads what it is.
///
/// The signature is checked the way the newest Android version does it: the latest signature scheme
/// that the file uses counts, from v3.1 down to v1. Later ones aren't known here. Whether Android
/// would install the file isn't checked: it refuses v1 signatures of apps for Android 11 and later,
/// for example.
///
/// All APKs in an XAPK have to be from the same signer and for the same version of a package. The
/// rest of an XAPK, such as OBB files, isn't signed, so nothing vouches for it.
///
/// # Errors
///
/// - [`Error::SignatureMismatch`] if the signature is missing or invalid, or if the APKs in an XAPK
///   have different signers
/// - [`Error::Unsupported`] if the file uses something this library doesn't know, such as a DSA key
/// - [`Error::Parse`] if the file is malformed, or if the APKs in an XAPK don't belong together
/// - [`Error::Io`] if the file can't be read
pub async fn inspect(path: impl Into<PathBuf>) -> Result<PackageInfo> {
    let path = path.into();
    let inspection = tokio::task::spawn_blocking(move || inspect_file(Section::open(&path)?));
    inspection.await.map_err(|error| Error::Io {
        context: "the inspection was aborted".into(),
        source: error.into(),
    })?
}

fn inspect_file(file: Section) -> Result<PackageInfo> {
    let mut budget = MAX_UNPACKED;
    let archive = Archive::open(file, &mut budget)?;
    if let Some(manifest) = archive.entry(ANDROID_MANIFEST) {
        return inspect_apk(&archive, manifest);
    }
    let mut packages = Vec::new();
    for entry in archive.entries() {
        if nested_apk(&entry.name).is_some() {
            let package = inspect_nested(&archive, entry, &mut budget);
            packages.push(package.map_err(|error| in_entry(&entry.name, error))?);
        }
    }
    if packages.is_empty() {
        return Err(Error::Parse("neither an APK nor an XAPK".into()));
    }
    combine(packages)
}

fn inspect_nested(archive: &Archive, entry: &Entry, budget: &mut u64) -> Result<PackageInfo> {
    let nested = Archive::open(archive.nested(entry)?, budget)?;
    let manifest = nested.entry(ANDROID_MANIFEST);
    let manifest = manifest.ok_or_else(not_an_apk)?;
    inspect_apk(&nested, manifest)
}

fn inspect_apk(apk: &Archive, manifest: &Entry) -> Result<PackageInfo> {
    let signers = signature::verify(apk)?;
    let manifest = Manifest::parse(&apk.read(manifest, MAX_MANIFEST)?)?;
    Ok(PackageInfo {
        package_id: manifest.package_id,
        version_code: manifest.version_code,
        version_name: manifest.version_name,
        split: manifest.split,
        abis: Abis::of_libraries(apk.entries())?,
        signers: signers.current,
        past_signers: signers.past,
    })
}

/// Checks that the APKs of an XAPK belong together.
fn combine(packages: Vec<PackageInfo>) -> Result<PackageInfo> {
    let malformed = |why: &str| Error::Parse(format!("malformed XAPK: {why}"));
    let (bases, splits): (Vec<_>, Vec<_>) = packages
        .into_iter()
        .partition(|package| package.split.is_none());
    let mut bases = bases.into_iter();
    let (Some(mut base), None) = (bases.next(), bases.next()) else {
        return Err(malformed("there must be exactly one base APK"));
    };
    for split in splits {
        if split.package_id != base.package_id || split.version_code != base.version_code {
            return Err(malformed(
                "the APKs are from different packages or versions",
            ));
        }
        if split.signers != base.signers {
            return Err(Error::SignatureMismatch(
                "the APKs in the XAPK have different signers".into(),
            ));
        }
        base.abis.extend(split.abis);
    }
    Ok(base)
}
