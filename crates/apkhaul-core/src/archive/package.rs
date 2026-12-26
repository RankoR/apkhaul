use std::fs::File;
use std::path::PathBuf;

use serde::Serialize;

use super::file::{Archive, MAX_UNPACKED, Section};
use super::manifest::Manifest;
use super::zip::Entry;
use super::{ANDROID_MANIFEST, Abis, in_entry, nested_apk, not_an_apk, signature};
use crate::model::{ArtifactKind, Checksum, PackageId};
use crate::{Error, Result};

const MAX_MANIFEST: u64 = 16 << 20;

/// What a downloaded package is and who signed it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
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
    /// has signed the next one. In an XAPK, every APK has to prove it.
    ///
    /// A certificate is missing if the signature says that the package may not update one that is signed
    /// with it. Android refuses such an update.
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
    blocking(move || inspect_file(Section::open(&path)?, None)).await
}

/// Does the same as [`inspect`] and also computes SHA-256 of the file.
///
/// The file is opened only once. Even if another one takes its place in the meantime, the checksum
/// belongs to the file with the verified signature. This doesn't help against a program that writes to
/// the file itself.
///
/// # Errors
///
/// Those of [`inspect`].
pub async fn inspect_and_hash(path: impl Into<PathBuf>) -> Result<(PackageInfo, Checksum)> {
    let path = path.into();
    blocking(move || inspect_and_hash_file(Section::open(&path)?)).await
}

/// Does what [`inspect`] does with a file that is already open. It must also be an XAPK if this is its
/// kind, and an APK otherwise, because an XAPK can have files that no signature covers.
pub(crate) async fn inspect_open(
    file: File,
    path: PathBuf,
    kind: ArtifactKind,
) -> Result<PackageInfo> {
    blocking(move || inspect_file(Section::of_file(file, &path)?, Some(kind))).await
}

async fn blocking<T: Send + 'static>(
    inspect: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let inspection = tokio::task::spawn_blocking(inspect);
    inspection.await.map_err(|error| Error::Io {
        context: "the inspection was aborted".into(),
        source: error.into(),
    })?
}

pub(super) fn inspect_and_hash_file(file: Section) -> Result<(PackageInfo, Checksum)> {
    let package = inspect_file(file.clone(), None)?;
    Ok((package, file.sha256()?))
}

fn inspect_file(file: Section, kind: Option<ArtifactKind>) -> Result<PackageInfo> {
    let mut budget = MAX_UNPACKED;
    let archive = Archive::open(file, &mut budget)?;
    let manifest = archive.entry(ANDROID_MANIFEST);
    let is_xapk = manifest.is_none();
    if kind.is_some_and(|kind| (kind == ArtifactKind::Xapk) != is_xapk) {
        let what = if is_xapk {
            "isn't an APK"
        } else {
            "is an APK, not an XAPK"
        };
        return Err(Error::PackageMismatch(format!("the file {what}")));
    }
    if let Some(manifest) = manifest {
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
    combine(packages, |why| {
        Error::Parse(format!("malformed XAPK: {why}"))
    })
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

/// Checks that these APKs are one base APK and its splits, and combines what they are. `mismatch` makes
/// the error if they are from different packages or versions.
pub(crate) fn combine(
    packages: Vec<PackageInfo>,
    mismatch: impl Fn(&str) -> Error,
) -> Result<PackageInfo> {
    let (bases, splits): (Vec<_>, Vec<_>) = packages
        .into_iter()
        .partition(|package| package.split.is_none());
    let mut bases = bases.into_iter();
    let (Some(mut base), None) = (bases.next(), bases.next()) else {
        return Err(mismatch("there must be exactly one base APK"));
    };
    for split in splits {
        if split.package_id != base.package_id || split.version_code != base.version_code {
            return Err(mismatch("the APKs are from different packages or versions"));
        }
        if split.signers != base.signers {
            return Err(Error::SignatureMismatch(
                "the APKs of the package have different signers".into(),
            ));
        }
        base.abis.extend(split.abis);
        // Only what every APK proves is true for the package.
        base.past_signers
            .retain(|signer| split.past_signers.contains(signer));
    }
    Ok(base)
}
