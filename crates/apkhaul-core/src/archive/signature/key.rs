#[cfg(test)]
mod tests;

use aws_lc_rs::digest::{self, Digest};
use aws_lc_rs::signature::{self as algorithms, UnparsedPublicKey, VerificationAlgorithm};

use super::der::{BIT_STRING, Der, INTEGER, OID, SEQUENCE};
use super::invalid;
use crate::{Error, Result};

const RSA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01";
const EC: &[u8] = b"\x2a\x86\x48\xce\x3d\x02\x01";
const P256: &[u8] = b"\x2a\x86\x48\xce\x3d\x03\x01\x07";
const P384: &[u8] = b"\x2b\x81\x04\x00\x22";
const P521: &[u8] = b"\x2b\x81\x04\x00\x23";

/// Hash functions, the weakest first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub(super) const fn algorithm(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }
}

pub(super) fn digest(hash: Hash, data: &[u8]) -> Digest {
    digest::digest(hash.algorithm(), data)
}

/// How a signature is made from a digest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Padding {
    RsaPkcs1,
    RsaPss,
    Ecdsa,
}

/// Verifies a signature with a key in the form of an X.509 `SubjectPublicKeyInfo`.
pub(super) fn verify(
    public_key: &[u8],
    (padding, hash): (Padding, Hash),
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    let algorithm = algorithm(public_key, padding, hash)?;
    UnparsedPublicKey::new(algorithm, public_key)
        .verify(message, signature)
        .map_err(|_| invalid("the signature doesn't match the content"))
}

fn algorithm(
    public_key: &[u8],
    padding: Padding,
    hash: Hash,
) -> Result<&'static dyn VerificationAlgorithm> {
    use Hash::{Sha1, Sha256, Sha384, Sha512};
    use Padding::{Ecdsa, RsaPkcs1, RsaPss};

    let mut key = Der::new(public_key).enter(SEQUENCE)?;
    let mut kind = key.enter(SEQUENCE)?;
    let supported: Option<&'static dyn VerificationAlgorithm> = match kind.expect(OID)?.content {
        RSA => {
            // The bit string begins with the number of unused bits.
            let bits = key.expect(BIT_STRING)?.content;
            let mut numbers = Der::new(bits.get(1..).unwrap_or_default()).enter(SEQUENCE)?;
            let modulus = numbers.expect(INTEGER)?.content;
            match (padding, hash, bit_len(modulus)) {
                (RsaPkcs1, Sha1, 1024..=8192) => {
                    Some(&algorithms::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY)
                }
                (RsaPkcs1, Sha256, 1024..=8192) => {
                    Some(&algorithms::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY)
                }
                (RsaPkcs1, Sha384, 2048..=8192) => Some(&algorithms::RSA_PKCS1_2048_8192_SHA384),
                (RsaPkcs1, Sha512, 1024..=8192) => {
                    Some(&algorithms::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY)
                }
                (RsaPss, Sha256, 2048..=8192) => Some(&algorithms::RSA_PSS_2048_8192_SHA256),
                (RsaPss, Sha512, 2048..=8192) => Some(&algorithms::RSA_PSS_2048_8192_SHA512),
                _ => None,
            }
        }
        EC => match (padding, kind.expect(OID)?.content, hash) {
            (Ecdsa, P256, Sha1) => Some(&algorithms::ECDSA_P256_SHA1_ASN1),
            (Ecdsa, P256, Sha256) => Some(&algorithms::ECDSA_P256_SHA256_ASN1),
            (Ecdsa, P256, Sha384) => Some(&algorithms::ECDSA_P256_SHA384_ASN1),
            (Ecdsa, P256, Sha512) => Some(&algorithms::ECDSA_P256_SHA512_ASN1),
            (Ecdsa, P384, Sha256) => Some(&algorithms::ECDSA_P384_SHA256_ASN1),
            (Ecdsa, P384, Sha384) => Some(&algorithms::ECDSA_P384_SHA384_ASN1),
            (Ecdsa, P384, Sha512) => Some(&algorithms::ECDSA_P384_SHA512_ASN1),
            (Ecdsa, P521, Sha1) => Some(&algorithms::ECDSA_P521_SHA1_ASN1),
            (Ecdsa, P521, Sha256) => Some(&algorithms::ECDSA_P521_SHA256_ASN1),
            (Ecdsa, P521, Sha384) => Some(&algorithms::ECDSA_P521_SHA384_ASN1),
            (Ecdsa, P521, Sha512) => Some(&algorithms::ECDSA_P521_SHA512_ASN1),
            _ => None,
        },
        _ => None,
    };
    supported.ok_or_else(|| {
        Error::Unsupported("a signature with this combination of key and algorithm".into())
    })
}

/// Length of a positive number without leading zeros.
fn bit_len(number: &[u8]) -> usize {
    let zeros = number.iter().take_while(|byte| **byte == 0).count();
    match number.get(zeros) {
        Some(first) => (number.len() - zeros) * 8 - first.leading_zeros() as usize,
        None => 0,
    }
}
