mod samples;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::{Hash, Padding, verify};
use crate::Error;
use samples::{P256, P384, RSA_512, RSA_1024, SECP256K1, SIGNATURES};

fn decode(base64: &str) -> Vec<u8> {
    BASE64_STANDARD.decode(base64).unwrap()
}

#[test]
fn signatures_of_openssl_are_valid() {
    for (key, hash, signature) in SIGNATURES {
        let padding = if *key == RSA_1024 {
            Padding::RsaPkcs1
        } else {
            Padding::Ecdsa
        };
        let verify = |message| verify(&decode(key), (padding, *hash), message, &decode(signature));

        verify(b"message").unwrap();
        let result = verify(b"another");
        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{hash:?}: {result:?}"
        );
    }
}

#[test]
fn unknown_combinations_are_unsupported() {
    let dsa = "MA8wCQYHKoZIzjgEAQMCAAA=";
    for (key, padding, hash) in [
        (RSA_1024, Padding::Ecdsa, Hash::Sha256),
        (RSA_1024, Padding::RsaPss, Hash::Sha256),
        (RSA_1024, Padding::RsaPkcs1, Hash::Sha384),
        (RSA_512, Padding::RsaPkcs1, Hash::Sha256),
        (P256, Padding::RsaPkcs1, Hash::Sha256),
        (P384, Padding::Ecdsa, Hash::Sha1),
        (SECP256K1, Padding::Ecdsa, Hash::Sha256),
        (dsa, Padding::Ecdsa, Hash::Sha256),
    ] {
        let result = verify(&decode(key), (padding, hash), b"message", b"");

        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }
}

#[test]
fn malformed_key_is_an_error() {
    let key = decode(RSA_1024);
    for len in 0..key.len() {
        let scheme = (Padding::RsaPkcs1, Hash::Sha256);
        let result = verify(&key[..len], scheme, b"message", b"");
        assert!(matches!(result, Err(Error::Parse(_))), "{len}: {result:?}");
    }
}
