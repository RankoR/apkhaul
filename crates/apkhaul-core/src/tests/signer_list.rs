//! Builds lists of signers and signs them with a key for tests.

use std::sync::LazyLock;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

use crate::model::Checksum;

static KEY: LazyLock<Ed25519KeyPair> =
    LazyLock::new(|| Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap());

pub(crate) fn public_key() -> [u8; 32] {
    KEY.public_key().as_ref().try_into().unwrap()
}

/// Appends the signature.
pub(crate) fn sign(mut list: Vec<u8>) -> Vec<u8> {
    list.extend(KEY.sign(&list).as_ref());
    list
}

/// A list without its signature. `built` is in seconds since 1970.
pub(crate) fn unsigned(built: u64, records: &[(&str, Checksum)]) -> Vec<u8> {
    let mut records: Vec<_> = records
        .iter()
        .map(|(package, signer)| {
            let Checksum::Sha256(signer) = *signer else {
                panic!("{signer}");
            };
            let name = digest(&SHA256, package.as_bytes()).as_ref()[..16].to_vec();
            (name, signer)
        })
        .collect();
    records.sort();
    let mut list = b"APPSIGN\0\0\0\0\x01".to_vec();
    list.extend((records.len() as u32).to_be_bytes());
    list.extend(built.to_be_bytes());
    list.extend([0; 8]);
    list.extend(records.iter().flat_map(|(name, _)| name));
    list.extend(records.iter().flat_map(|(_, signer)| signer));
    list
}

pub(crate) fn list(built: u64, records: &[(&str, Checksum)]) -> Vec<u8> {
    sign(unsigned(built, records))
}
