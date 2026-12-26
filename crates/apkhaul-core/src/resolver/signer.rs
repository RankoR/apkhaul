use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::archive::{PackageInfo, inspect};
use crate::model::Checksum;
use crate::{Error, Result};

/// Certificates that a package has to be signed with.
///
/// A package matches if it is signed with exactly these certificates. It also matches if there is only
/// one, and it is among the [`past_signers`](PackageInfo::past_signers), because Android accepts such an
/// update too.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SignerPin(BTreeSet<Checksum>);

impl SignerPin {
    /// Takes SHA-256 of each certificate in hexadecimal. There may be spaces or colons between the
    /// digits, and `sha256:` before them.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if one is malformed or if there is none.
    pub fn new(certificates: impl IntoIterator<Item: AsRef<str>>) -> Result<Self> {
        let certificates = certificates.into_iter().map(|text| {
            Checksum::from_fingerprint(text.as_ref())
                .map_err(|error| Error::InvalidConfig(format!("the expected signer is {error}")))
        });
        let certificates: BTreeSet<_> = certificates.collect::<Result<_>>()?;
        if certificates.is_empty() {
            return Err(Error::InvalidConfig("no expected signer is named".into()));
        }
        Ok(Self(certificates))
    }

    /// Takes the signers of an APK or XAPK after verifying its signature, for updates of this file.
    ///
    /// # Errors
    ///
    /// What [`inspect`] returns.
    pub async fn of_file(path: impl Into<PathBuf>) -> Result<Self> {
        let package = inspect(path).await?;
        Ok(Self(package.signers.into_iter().collect()))
    }

    /// Checks who signed a package.
    ///
    /// # Errors
    ///
    /// [`Error::SignatureMismatch`] if it is somebody else.
    pub fn check(&self, package: &PackageInfo) -> Result<()> {
        let is_current = package.signers.iter().copied().collect::<BTreeSet<_>>() == self.0;
        let was_replaced = || package.past_signers.iter().any(|it| self.0.contains(it));
        if is_current || (self.0.len() == 1 && was_replaced()) {
            return Ok(());
        }
        Err(Error::SignatureMismatch(format!(
            "it is signed by {}, but the expected signer is {}",
            names(&package.signers),
            names(&self.0)
        )))
    }
}

pub(super) fn names<'a>(certificates: impl IntoIterator<Item = &'a Checksum>) -> String {
    let mut names: Vec<_> = certificates.into_iter().map(Checksum::to_string).collect();
    names.sort();
    names.join(" and ")
}
