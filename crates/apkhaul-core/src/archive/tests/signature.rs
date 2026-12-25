mod jar;
mod scheme;

use super::open;
use crate::archive::signature::{Signers, verify};
use crate::model::Checksum;
use crate::tests::apk::Key;
use crate::{Error, Result};

fn verify_bytes(apk: &[u8]) -> Result<Signers> {
    verify(&open(apk)?)
}

fn assert_invalid(apk: &[u8], what: &str) {
    let result = verify_bytes(apk);
    assert!(
        matches!(result, Err(Error::SignatureMismatch(_))),
        "{what}: {result:?}"
    );
}

fn assert_unsupported(apk: &[u8], what: &str) {
    let result = verify_bytes(apk);
    assert!(
        matches!(result, Err(Error::Unsupported(_))),
        "{what}: {result:?}"
    );
}

fn assert_malformed(apk: &[u8], what: &str) {
    let result = verify_bytes(apk);
    assert!(matches!(result, Err(Error::Parse(_))), "{what}: {result:?}");
}

/// Certificates in the order in which they are reported.
fn sorted(keys: &[&Key]) -> Vec<Checksum> {
    let mut certificates: Vec<_> = keys.iter().map(|key| key.sha256()).collect();
    certificates.sort_by_key(|certificate| certificate.as_bytes().to_vec());
    certificates
}
