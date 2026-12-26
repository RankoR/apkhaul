use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::app;
use super::{assert_invalid, assert_malformed, assert_unsupported, sorted, verify_bytes};
use crate::archive::signature::Signers;
use crate::tests::apk::{
    Edit, Key, P256, P384, P521, PROOF_OF_ROTATION, RSA, SchemeSigner, V2, V3, V3_1,
    edited_proof_of_rotation, insert_block, proof_of_rotation, sign,
};
use crate::tests::zip::{Zip, le32};
use crate::{Error, Result};

const RSA_SHA256: u32 = 0x0103;
const RSA_SHA512: u32 = 0x0104;
const ECDSA_SHA256: u32 = 0x0201;
const VERITY: u32 = 0x0421;

const STRIPPING_PROTECTION: u32 = 0xbeef_f00d;
const ROTATION_MIN_SDK: u32 = 0x559f_8b02;
const LATEST: u32 = i32::MAX as u32;

/// Offsets of the digests in the signed data, if the first one is SHA-256.
const FIRST_DIGEST: usize = 4 + 3 * 4;
const SECOND_DIGEST: usize = FIRST_DIGEST + 32 + 3 * 4;

fn apk(schemes: &[(u32, Vec<SchemeSigner>)]) -> Vec<u8> {
    sign(&app(None).build(), schemes)
}

fn v2(change: impl FnOnce(&mut SchemeSigner)) -> Vec<u8> {
    let mut signer = SchemeSigner::v2(&RSA, RSA_SHA256);
    change(&mut signer);
    apk(&[(V2, vec![signer])])
}

fn v3(change: impl FnOnce(&mut SchemeSigner)) -> Vec<u8> {
    let mut signer = SchemeSigner::v3(&RSA, RSA_SHA256);
    change(&mut signer);
    apk(&[(V3, vec![signer])])
}

fn assert_signed_by(apk: &[u8], keys: &[&Key]) {
    let signers = verify_bytes(apk).unwrap();
    assert_eq!(signers.current, sorted(keys));
    assert_eq!(signers.past, []);
}

#[test]
fn every_algorithm_is_verified() {
    let algorithms: [(&'static Key, _); 6] = [
        (&RSA, 0x0101),
        (&RSA, 0x0102),
        (&RSA, RSA_SHA256),
        (&RSA, RSA_SHA512),
        (&P256, ECDSA_SHA256),
        (&P521, 0x0202),
    ];
    for (key, algorithm) in algorithms {
        assert_signed_by(
            &apk(&[(V2, vec![SchemeSigner::v2(key, algorithm)])]),
            &[key],
        );
        for scheme in [V3, V3_1] {
            let signer = SchemeSigner::v3(key, algorithm);
            assert_signed_by(&apk(&[(scheme, vec![signer])]), &[key]);
        }
    }
}

#[test]
fn content_of_several_chunks_is_verified() {
    let zip = app(None).stored("large", vec![1; (2 << 20) + 5]);
    let signer = SchemeSigner::v2(&RSA, RSA_SHA256);
    let mut apk = sign(&zip.build(), &[(V2, vec![signer])]);
    assert_signed_by(&apk, &[&RSA]);

    apk[2 << 20] ^= 1;
    assert_invalid(&apk, "changed second chunk");
}

#[test]
fn every_part_of_the_apk_is_protected() {
    let signed = v2(|_| ());
    let end = signed.len() - 22;
    let directory = u32::from_le_bytes(signed[end + 16..end + 20].try_into().unwrap()) as usize;
    let code = signed.windows(4).position(|data| data == b"code").unwrap();
    for (position, what) in [
        (code, "file"),
        (12, "time in a local header"),
        (directory + 14, "time in the central directory"),
        (end + 4, "number of the disk"),
    ] {
        let mut apk = signed.clone();
        apk[position] ^= 1;
        assert_invalid(&apk, what);
    }
}

#[test]
fn the_latest_scheme_counts() {
    let old = || vec![SchemeSigner::v2(&RSA, RSA_SHA256)];
    let new = |key, algorithm| vec![SchemeSigner::v3(key, algorithm)];
    let all = [
        (V2, old()),
        (V3, new(&P256, ECDSA_SHA256)),
        (V3_1, new(&P521, 0x0202)),
    ];

    assert_signed_by(&apk(&all), &[&P521]);
    assert_signed_by(&apk(&all[..2]), &[&P256]);
    assert_signed_by(&apk(&all[..1]), &[&RSA]);

    // A valid older signature doesn't make up for an invalid newer one.
    let mut invalid = new(&P256, ECDSA_SHA256);
    invalid[0].public_key.clone_from(&P384.public_key);
    invalid[0].certificate.clone_from(&P384.certificate);
    let result = verify_bytes(&apk(&[(V2, old()), (V3, invalid)]));
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn all_v2_signers_are_verified() {
    let signers = vec![
        SchemeSigner::v2(&RSA, RSA_SHA512),
        SchemeSigner::v2(&P256, ECDSA_SHA256),
    ];
    assert_signed_by(&apk(&[(V2, signers.clone())]), &[&RSA, &P256]);

    for number in [0, 1] {
        let mut invalid = signers.clone();
        invalid[number].edit_signed = Arc::new(|data| data[FIRST_DIGEST] ^= 1);
        assert_invalid(&apk(&[(V2, invalid)]), "content of one signer");
    }
    let mut same_hash = signers.clone();
    same_hash[0] = SchemeSigner::v2(&RSA, RSA_SHA256);
    same_hash[1].edit_signed = Arc::new(|data| data[FIRST_DIGEST] ^= 1);
    assert_invalid(&apk(&[(V2, same_hash)]), "content of the second signer");

    let mut invalid = signers.clone();
    invalid[1].certificate.clone_from(&P384.certificate);
    assert_invalid(&apk(&[(V2, invalid)]), "second signer");

    assert_invalid(&apk(&[(V2, vec![])]), "no signer");
    let eleven = vec![signers[1].clone(); 11];
    assert_invalid(&apk(&[(V2, eleven.clone())]), "too many signers");
    verify_bytes(&apk(&[(V2, eleven[..10].to_vec())])).unwrap();
}

#[test]
fn unknown_algorithms_are_ignored_next_to_known_ones() {
    let with = |algorithms: &[u32]| {
        v2(|signer| {
            signer.digests = algorithms.to_vec();
            signer.signatures = algorithms.to_vec();
        })
    };

    assert_signed_by(&with(&[VERITY, RSA_SHA256]), &[&RSA]);
    for both in [[RSA_SHA256, RSA_SHA512], [RSA_SHA512, RSA_SHA256]] {
        assert_signed_by(&with(&both), &[&RSA]);
    }
    let edited = |position: usize| {
        v2(|signer| {
            signer.digests = vec![RSA_SHA256, RSA_SHA512];
            signer.signatures.clone_from(&signer.digests);
            signer.edit_signed = Arc::new(move |data| data[position] ^= 1);
        })
    };
    assert_invalid(&edited(SECOND_DIGEST), "strongest one is wrong");
    // Android doesn't look at the weaker ones either.
    assert_signed_by(&edited(FIRST_DIGEST), &[&RSA]);

    assert_unsupported(&with(&[VERITY, 0x0301]), "only unknown ones");
    assert_invalid(&with(&[]), "none");
}

#[test]
fn contradictions_in_a_signer_are_refused() {
    assert_invalid(
        &v2(|signer| signer.certificate.clone_from(&P256.certificate)),
        "certificate of another key",
    );
    assert_unsupported(
        &v2(|signer| signer.public_key.clone_from(&P256.public_key)),
        "key of another kind",
    );
    assert_invalid(
        &v2(|signer| signer.digests = vec![RSA_SHA512]),
        "digest for another algorithm",
    );
    assert_invalid(
        &v2(|signer| signer.digests = vec![RSA_SHA256, RSA_SHA512]),
        "digest without a signature",
    );
    assert_invalid(
        &v3(|signer| signer.sdk = Some([[28, LATEST], [24, LATEST]])),
        "first version that isn't the signed one",
    );
    assert_invalid(
        &v3(|signer| signer.sdk = Some([[28, 30], [28, LATEST]])),
        "last version that isn't the signed one",
    );
    assert_malformed(
        &v2(|signer| signer.certificate.push(0)),
        "data after the certificate",
    );
}

#[test]
fn repeated_fields_are_refused() {
    let digest = v2(|signer| {
        signer.digests = vec![RSA_SHA256; 2];
        signer.signatures = vec![RSA_SHA256; 2];
    });
    assert_invalid(&digest, "two digests");

    let proof = proof_of_rotation(&[(&RSA, RSA_SHA256)]);
    let with_proofs =
        |count| v3(|signer| signer.attributes = vec![(PROOF_OF_ROTATION, proof.clone()); count]);
    assert_signed_by(&with_proofs(1), &[&RSA]);
    assert_invalid(&with_proofs(2), "two proofs");
}

#[test]
fn signature_of_another_key_is_refused() {
    let mut signer = SchemeSigner::v2(&P256, ECDSA_SHA256);
    // Another key of the same kind would need a second P-256 key, so the signature is damaged.
    let signed = apk(&[(V2, vec![signer.clone()])]);
    let key = signed
        .windows(signer.public_key.len())
        .rposition(|data| data == signer.public_key)
        .unwrap();
    let mut damaged = signed;
    damaged[key - 10] ^= 1;
    assert_invalid(&damaged, "signature");

    signer.key = &P384;
    assert_invalid(&apk(&[(V2, vec![signer])]), "other key");
}

#[test]
fn removed_signatures_are_noticed() {
    let v3_removed = v2(|signer| {
        signer.attributes.push((STRIPPING_PROTECTION, le32(&[3])));
    });
    assert_invalid(&v3_removed, "v3 removed");
    let other = v2(|signer| {
        signer.attributes.push((STRIPPING_PROTECTION, le32(&[4])));
    });
    assert_signed_by(&other, &[&RSA]);

    let v3_signer =
        SchemeSigner::v3(&RSA, RSA_SHA256).with_attribute(ROTATION_MIN_SDK, le32(&[33]));
    let v3_1_removed = apk(&[(V3, vec![v3_signer.clone()])]);
    assert_invalid(&v3_1_removed, "v3.1 removed");
    let complete = [
        (V3, vec![v3_signer]),
        (V3_1, vec![SchemeSigner::v3(&P256, ECDSA_SHA256)]),
    ];
    assert_signed_by(&apk(&complete), &[&P256]);
}

#[test]
fn signer_for_the_newest_android_counts() {
    let old = || SchemeSigner::v3(&RSA, RSA_SHA256).for_sdk(28, 32);
    let new = || SchemeSigner::v3(&P256, ECDSA_SHA256).for_sdk(33, LATEST);

    assert_signed_by(&apk(&[(V3, vec![old(), new()])]), &[&P256]);
    assert_signed_by(&apk(&[(V3, vec![new(), old()])]), &[&P256]);
    assert_invalid(
        &apk(&[(V3, vec![new(), new()])]),
        "two for the same version",
    );
    assert_invalid(&apk(&[(V3, vec![])]), "none");
    assert_invalid(&apk(&[(V3, vec![old()])]), "only for old versions");
    let v2 = SchemeSigner::v2(&RSA, RSA_SHA256);
    assert_invalid(
        &apk(&[(V2, vec![v2]), (V3, vec![old()])]),
        "v2 instead of v3",
    );
    // Out of the range of a signed number
    let never = SchemeSigner::v3(&RSA, RSA_SHA256).for_sdk(28, u32::MAX);
    assert_invalid(&apk(&[(V3, vec![never])]), "negative version");

    // Without a signer for the newest version, v3.1 doesn't count.
    let both = |signers| apk(&[(V3, vec![new()]), (V3_1, signers)]);
    assert_signed_by(&both(vec![old()]), &[&P256]);
    assert_signed_by(&both(vec![]), &[&P256]);
    let only_v3_1 = apk(&[(V3, vec![old()]), (V3_1, vec![old()])]);
    assert_invalid(&only_v3_1, "both only for old versions");
}

#[test]
fn replaced_keys_are_reported() {
    let with_proof = |proof| {
        let signer = SchemeSigner::v3(&P521, 0x0202).with_attribute(PROOF_OF_ROTATION, proof);
        apk(&[(V3, vec![signer])])
    };
    let proof = proof_of_rotation(&[(&RSA, RSA_SHA256), (&P256, ECDSA_SHA256), (&P521, 0x0202)]);

    let signers = verify_bytes(&with_proof(proof.clone())).unwrap();
    assert_eq!(signers.current, [P521.sha256()]);
    assert_eq!(signers.past, [RSA.sha256(), P256.sha256()]);

    let only_current = proof_of_rotation(&[(&P521, 0x0202)]);
    assert_signed_by(&with_proof(only_current), &[&P521]);

    // The certificate of the second key is in the data that the first one signed.
    let certificate = proof
        .windows(P256.certificate.len())
        .position(|data| data == P256.certificate)
        .unwrap();
    let mut forged = proof.clone();
    let issuer = certificate + 13;
    forged[issuer] ^= 1;
    assert_invalid(&with_proof(forged), "certificate that wasn't signed");

    let for_another = proof_of_rotation(&[(&RSA, RSA_SHA256), (&P256, ECDSA_SHA256)]);
    assert_invalid(&with_proof(for_another), "proof for another key");
    let circle = [(&*P521, 0x0202), (&*RSA, RSA_SHA256), (&*P521, 0x0202)];
    assert_invalid(&with_proof(proof_of_rotation(&circle)), "key twice");
    let unknown = proof_of_rotation(&[(&RSA, VERITY), (&P521, 0x0202)]);
    assert_unsupported(&with_proof(unknown), "unknown algorithm");
    assert_malformed(&with_proof(proof[..proof.len() - 1].to_vec()), "truncated");

    let other_algorithm = |data: &mut Vec<u8>| {
        let algorithm = data.len() - 4;
        data[algorithm] ^= 1;
    };
    let keys = [(&*P256, ECDSA_SHA256), (&*P521, 0x0202)];
    let contradiction = edited_proof_of_rotation(&keys, other_algorithm);
    assert_invalid(&with_proof(contradiction), "algorithm that wasn't signed");
}

#[test]
fn malformed_proof_of_rotation_is_an_error() {
    let with_proof = |proof| {
        let signer = SchemeSigner::v3(&P256, ECDSA_SHA256).with_attribute(PROOF_OF_ROTATION, proof);
        verify_bytes(&apk(&[(V3, vec![signer])]))
    };
    let keys = [(&*RSA, RSA_SHA256), (&*P256, ECDSA_SHA256)];
    let proof = proof_of_rotation(&keys);
    let expected = with_proof(proof.clone()).unwrap();
    assert_eq!(expected.past, [RSA.sha256()]);

    let first_level = 4 + 4 + u32::from_le_bytes(proof[4..8].try_into().unwrap()) as usize;
    for len in (0..proof.len()).filter(|len| ![4, first_level].contains(len)) {
        let result = with_proof(proof[..len].to_vec());
        assert!(matches!(result, Err(Error::Parse(_))), "{len}: {result:?}");
    }
    // Without the last level it is a proof for the first key, and without any it proves nothing.
    assert!(with_proof(proof[..first_level].to_vec()).is_err());
    assert_eq!(with_proof(proof[..4].to_vec()).unwrap().past, []);

    // Nothing verifies the certificate of the first key, because it is where trust begins.
    let first_certificate = 4 + 4 + 4 + 4..4 + 4 + 4 + 4 + RSA.certificate.len();
    let signed_len = u32::from_le_bytes(proof[8..12].try_into().unwrap()) as usize;
    let capabilities = 12 + signed_len..12 + signed_len + 4;
    for position in 0..proof.len() {
        let mut damaged = proof.clone();
        damaged[position] ^= 0x41;
        match with_proof(damaged) {
            Ok(signers) if first_certificate.contains(&position) => {
                assert_eq!(signers.current, expected.current);
            }
            // Only the current signer vouches for these.
            Ok(signers) if capabilities.contains(&position) => {
                assert_eq!(signers.current, expected.current);
            }
            Ok(signers) => assert_eq!(signers, expected, "{position}"),
            Err(_) => {}
        }
    }

    for len in 0..proof.len() - first_level - 4 {
        let mut shorter = proof[..first_level + 4 + len].to_vec();
        shorter[first_level..first_level + 4].copy_from_slice(&(len as u32).to_le_bytes());
        assert!(with_proof(shorter).is_err(), "{len}");
    }
    for len in 0..P256.certificate.len() + 8 {
        let proof = edited_proof_of_rotation(&keys, |data| data.truncate(len));
        assert!(with_proof(proof).is_err(), "{len}");
    }
}

#[test]
fn changed_algorithm_in_a_proof_is_refused() {
    let with_proof = |proof| {
        let signer = SchemeSigner::v3(&P521, 0x0202).with_attribute(PROOF_OF_ROTATION, proof);
        apk(&[(V3, vec![signer])])
    };
    let mut other_algorithm = proof_of_rotation(&[(&P256, ECDSA_SHA256), (&P521, 0x0202)]);
    let first_level = u32::from_le_bytes(other_algorithm[4..8].try_into().unwrap()) as usize;
    let algorithm = 8 + first_level - 8;
    assert_eq!(
        other_algorithm[algorithm..algorithm + 4],
        le32(&[ECDSA_SHA256])
    );
    other_algorithm[algorithm] = 0x02;
    assert_invalid(&with_proof(other_algorithm), "algorithm that wasn't signed");
}

#[test]
fn block_without_a_signature_is_not_enough() {
    assert_invalid(&apk(&[]), "no signature");
    assert_invalid(&Zip::new().build(), "no space for a block");
}

#[test]
fn malformed_block_is_an_error() {
    let unsigned = app(None).build();
    for (pairs, what) in [
        (&b"1234567"[..], "length of a pair"),
        (&[5, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0], "value of a pair"),
        (&[3, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0], "ID of a pair"),
        (&[0xff; 12], "length of a pair beyond everything"),
    ] {
        assert_malformed(&insert_block(&unsigned, pairs), what);
    }

    let signed = v2(|_| ());
    let end = signed.len() - 22;
    let directory = u32::from_le_bytes(signed[end + 16..end + 20].try_into().unwrap()) as usize;
    for len in [0, 23, 24, 1_000_000, (64 << 20) + 1, u64::MAX] {
        let mut apk = signed.clone();
        apk[directory - 24..directory - 16].copy_from_slice(&len.to_le_bytes());
        assert_malformed(&apk, &format!("length {len}"));
    }

    // What is between the central directory and the end isn't covered by the digests.
    let mut gap = signed.clone();
    gap.splice(end..end, *b"unsigned");
    assert_malformed(&gap, "gap");
}

#[test]
fn truncated_signer_is_an_error() {
    let signer = SchemeSigner::v3(&P256, ECDSA_SHA256);
    let signed = apk(&[(V3, vec![signer])]);
    let id = signed
        .windows(4)
        .position(|data| data == V3.to_le_bytes())
        .unwrap();
    // Lengths of the value, of all signers, of the first one, of the signed data, and of the digests
    for position in [id + 4, id + 8, id + 12, id + 16, id + 20] {
        for len in [0, 3, u32::MAX] {
            let mut damaged = signed.clone();
            damaged[position..position + 4].copy_from_slice(&len.to_le_bytes());
            let result = verify_bytes(&damaged);
            assert!(result.is_err(), "{position}, {len}: {result:?}");
        }
    }
}

/// Length of the part of a signer that an edit gets.
fn len_of(edit: impl Fn(&mut SchemeSigner, Edit)) -> usize {
    let len = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&len);
    v3_with(|signer| {
        edit(
            signer,
            Arc::new(move |data| seen.store(data.len(), Ordering::SeqCst)),
        );
    })
    .unwrap();
    len.load(Ordering::SeqCst)
}

fn v3_with(edit: impl FnOnce(&mut SchemeSigner)) -> Result<Signers> {
    let mut signer = SchemeSigner::v3(&P256, ECDSA_SHA256).with_attribute(0x1234_5678, vec![0; 4]);
    edit(&mut signer);
    verify_bytes(&apk(&[(V3, vec![signer])]))
}

#[test]
fn malformed_data_is_an_error_even_if_it_is_signed() {
    let edit_signed = |signer: &mut SchemeSigner, edit| signer.edit_signed = edit;
    let cut = |len: usize| -> Edit { Arc::new(move |data| data.truncate(data.len() - len)) };
    for len in 1..=len_of(edit_signed) {
        let result = v3_with(|signer| signer.edit_signed = cut(len));
        assert!(matches!(result, Err(Error::Parse(_))), "{len}: {result:?}");
    }
    for position in 0..len_of(edit_signed) {
        // Only the absence of a panic counts: whoever has the key may sign other values.
        for value in [0, 1, 0x80, 0xff] {
            drop(v3_with(|signer| {
                signer.edit_signed = Arc::new(move |data| data[position] = value);
            }));
        }
    }

    let edit_record = |signer: &mut SchemeSigner, edit| signer.edit_record = edit;
    // The length of the signature varies, so the last bytes of the record are left out.
    for len in 1..len_of(edit_record) - 10 {
        let result = v3_with(|signer| signer.edit_record = cut(len));
        assert!(matches!(result, Err(Error::Parse(_))), "{len}: {result:?}");
    }
}

#[test]
fn malformed_attribute_is_an_error() {
    // The length of the attribute is less than that of its ID.
    let short = |data: &mut Vec<u8>| {
        let len = data.len();
        data[len - 12..len - 8].copy_from_slice(&[3, 0, 0, 0]);
    };
    let result = v3_with(|signer| signer.edit_signed = Arc::new(short));
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");

    for (scheme, id) in [(V2, STRIPPING_PROTECTION), (V3, PROOF_OF_ROTATION)] {
        let signer = if scheme == V2 {
            SchemeSigner::v2(&P256, ECDSA_SHA256)
        } else {
            SchemeSigner::v3(&P256, ECDSA_SHA256)
        };
        let signer = signer.with_attribute(id, vec![3, 0, 0]);
        assert_malformed(
            &apk(&[(scheme, vec![signer])]),
            "attribute that is too short",
        );
    }

    let in_v2 = v2(|signer| signer.edit_record = Arc::new(|record| record.truncate(3)));
    assert_malformed(&in_v2, "v2 signer that is too short");
    let in_v2 = v2(|signer| {
        signer.attributes.push((0, vec![0; 4]));
        signer.edit_signed = Arc::new(short);
    });
    assert_malformed(&in_v2, "attribute of a v2 signer");
}

#[test]
fn no_changed_byte_in_a_signature_is_accepted() {
    let signed = apk(&[(V3, vec![SchemeSigner::v3(&P256, ECDSA_SHA256)])]);
    let id = signed
        .windows(4)
        .position(|data| data == V3.to_le_bytes())
        .unwrap();
    let footer = signed
        .windows(16)
        .position(|data| data == b"APK Sig Block 42")
        .unwrap()
        - 8;
    for position in id..footer {
        let mut damaged = signed.clone();
        damaged[position] ^= 0x10;
        let result = verify_bytes(&damaged);
        assert!(result.is_err(), "{}: {result:?}", position - id);
    }
}
