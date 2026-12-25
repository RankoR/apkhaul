use aws_lc_rs::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use md5::{Digest as _, Md5};

use crate::model::{Checksum, ChecksumAlgorithm};
use crate::{Error, Result};

/// Computes SHA-256 and whatever else is needed to verify the expected checksums.
#[derive(Clone)]
pub(super) struct Hasher {
    sha256: Context,
    sha1: Option<Context>,
    md5: Option<Md5>,
}

impl Hasher {
    pub(super) fn new(expected: &[Checksum]) -> Self {
        let needs = |algorithm| {
            expected
                .iter()
                .any(|checksum| checksum.algorithm() == algorithm)
        };
        Self {
            sha256: Context::new(&SHA256),
            sha1: needs(ChecksumAlgorithm::Sha1).then(|| Context::new(&SHA1_FOR_LEGACY_USE_ONLY)),
            md5: needs(ChecksumAlgorithm::Md5).then(Md5::new),
        }
    }

    pub(super) fn update(&mut self, data: &[u8]) {
        self.sha256.update(data);
        if let Some(sha1) = &mut self.sha1 {
            sha1.update(data);
        }
        if let Some(md5) = &mut self.md5 {
            md5.update(data);
        }
    }

    pub(super) fn sha256(&self) -> Checksum {
        Checksum::Sha256(finish(&self.sha256))
    }

    pub(super) fn verify(&self, expected: &[Checksum]) -> Result<()> {
        for expected in expected {
            let actual = match expected {
                Checksum::Sha256(_) => Some(self.sha256()),
                Checksum::Sha1(_) => self.sha1.as_ref().map(|sha1| Checksum::Sha1(finish(sha1))),
                Checksum::Md5(_) => self
                    .md5
                    .as_ref()
                    .map(|md5| Checksum::Md5(md5.clone().finalize().into())),
            };
            let actual = actual.ok_or_else(|| {
                Error::Unsupported(format!("{expected}, because it wasn't computed"))
            })?;
            if actual != *expected {
                return Err(Error::ChecksumMismatch {
                    expected: *expected,
                    actual,
                });
            }
        }
        Ok(())
    }
}

fn finish<const N: usize>(context: &Context) -> [u8; N] {
    let mut digest = [0; N];
    digest.copy_from_slice(context.clone().finish().as_ref());
    digest
}
