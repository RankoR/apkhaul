//! Signatures of an APK.
//!
//! <https://source.android.com/docs/security/features/apksigning>

mod block;
mod der;
pub(super) mod jar;
mod key;
mod scheme;

use super::file::Archive;
use crate::model::Checksum;
use crate::{Error, Result};

/// Who signed an APK, as SHA-256 of the certificates.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Signers {
    /// In ascending order.
    pub(super) current: Vec<Checksum>,
    /// Certificates that the current one replaced and whose packages it may update, the oldest first.
    pub(super) past: Vec<Checksum>,
}

/// Verifies the signature that the newest Android version goes by.
pub(super) fn verify(apk: &Archive) -> Result<Signers> {
    // Android doesn't verify the later schemes for such a file, and its tools don't sign one.
    if apk.end().is_zip64 {
        return Err(Error::Unsupported("an APK in the ZIP64 format".into()));
    }
    if let Some(block) = block::SigningBlock::find(apk)?
        && let Some(signers) = scheme::verify(apk, &block)?
    {
        return Ok(signers);
    }
    jar::verify(apk)
}

fn invalid(why: impl Into<String>) -> Error {
    Error::SignatureMismatch(why.into())
}
