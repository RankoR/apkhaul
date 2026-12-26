//! Looks into APK and XAPK files, remote and downloaded ones.
//!
//! [`remote_abis`] finds out which ABIs a file supports before it is downloaded. [`inspect`] reads a
//! downloaded one, verifies its signature, and tells which package it is.

mod abis;
mod bytes;
mod file;
mod jar;
mod manifest;
mod package;
mod remote;
mod signature;
mod zip;

#[cfg(test)]
mod tests;

pub use abis::Abis;
pub(crate) use abis::split_for_abi;
pub(crate) use jar::read_signed_jar;
pub use package::{PackageInfo, inspect, inspect_and_hash};
pub(crate) use package::{combine, inspect_open};
pub use remote::remote_abis;
pub(crate) use remote::{matching_abis, remote_abis_of_artifacts, remote_start};

use crate::Error;

/// Entry that every APK has and an XAPK doesn't.
const ANDROID_MANIFEST: &str = "AndroidManifest.xml";

/// Adds the name of a nested APK to an error about its content.
fn in_entry(name: &str, error: Error) -> Error {
    let named = |message| format!("{message} (in {name:?})");
    match error {
        Error::Parse(message) => Error::Parse(named(message)),
        Error::SignatureMismatch(message) => Error::SignatureMismatch(named(message)),
        Error::Unsupported(message) => Error::Unsupported(named(message)),
        error => error,
    }
}

/// Error about a file in an XAPK that is named like an APK.
fn not_an_apk() -> Error {
    Error::Parse("not an APK, because it has no manifest".into())
}

/// Name without a directory and the extension if an entry of an XAPK is an APK.
///
/// They are normally at the top, but an installer may take them from anywhere.
fn nested_apk(name: &str) -> Option<&str> {
    let file = name.rsplit_once('/').map_or(name, |(_, file)| file);
    let (name, extension) = file.rsplit_once('.')?;
    extension.eq_ignore_ascii_case("apk").then_some(name)
}
