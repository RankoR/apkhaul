//! APK Signature Schemes v2, v3, and v3.1.
//!
//! The checks follow `ApkSignatureSchemeV2Verifier` and `ApkSignatureSchemeV3Verifier` of the
//! Android platform.

use std::collections::HashSet;

use aws_lc_rs::digest::{Context, digest};

use super::block::SigningBlock;
use super::der::Certificate;
use super::key::{self, Hash, Padding};
use super::{Signers, invalid};
use crate::archive::bytes::Reader;
use crate::archive::file::Archive;
use crate::{Error, Result};

const V2: u32 = 0x7109_871a;
const V3: u32 = 0xf053_68c0;
const V3_1: u32 = 0x1b93_ad61;

/// Last Android version of a signer that is for all later ones.
const LATEST_SDK: u32 = i32::MAX as u32;

const MAX_V2_SIGNERS: usize = 10;
const CHUNK_LEN: usize = 1 << 20;

/// Attribute of a v2 signature with the number of a later scheme that was used too.
const STRIPPING_PROTECTION: u32 = 0xbeef_f00d;
const PROOF_OF_ROTATION: u32 = 0x3ba0_6f8c;
/// Capability of a replaced certificate: the package may update one that is signed with it. Android checks
/// it in `verifySignatures` and `hasCertificateInternal`:
/// <https://android.googlesource.com/platform/frameworks/base/+/refs/tags/android-16.0.0_r4/services/core/java/com/android/server/pm/PackageManagerServiceUtils.java>,
/// <https://android.googlesource.com/platform/frameworks/base/+/refs/tags/android-16.0.0_r4/core/java/android/content/pm/SigningDetails.java>
const INSTALLED_DATA: u32 = 1;
/// Attribute of a v3 signature that has to come together with a v3.1 one.
const ROTATION_MIN_SDK: u32 = 0x559f_8b02;

/// Verifies the latest scheme in the block. There may be none if the block holds other data.
pub(super) fn verify(apk: &Archive, block: &SigningBlock) -> Result<Option<Signers>> {
    // This one may be only for Android versions between others.
    if let Some(mut signers) = block.get(V3_1)?
        && let Some(signers) = verify_v3(apk, block, V3_1, signers.prefixed()?)?
    {
        return Ok(Some(signers));
    }
    if let Some(mut signers) = block.get(V3)? {
        let signers = verify_v3(apk, block, V3, signers.prefixed()?)?;
        let signers = signers.ok_or_else(|| invalid("no signer for the newest Android version"));
        return signers.map(Some);
    }
    if let Some(mut signers) = block.get(V2)? {
        return verify_v2(apk, block, signers.prefixed()?).map(Some);
    }
    Ok(None)
}

fn verify_v2(apk: &Archive, block: &SigningBlock, mut records: Reader<'_>) -> Result<Signers> {
    let mut signers = Vec::new();
    while !records.is_empty() {
        if signers.len() == MAX_V2_SIGNERS {
            return Err(invalid("the APK has too many signers"));
        }
        let signer = Signer::verify(&mut records.prefixed()?, None)?;
        if let Some(mut version) = signer.attribute(STRIPPING_PROTECTION)?
            && version.u32()? == 3
        {
            return Err(stripped("v3"));
        }
        signers.push(signer);
    }
    if signers.is_empty() {
        return Err(invalid("no signers"));
    }
    verify_content(apk, block, &signers)?;
    let mut current: Vec<_> = signers
        .iter()
        .map(|signer| signer.certificate.sha256())
        .collect();
    current.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(Signers {
        current,
        past: Vec::new(),
    })
}

/// Verifies the signer for the newest Android version, if there is one. There may be others for
/// older ones.
fn verify_v3(
    apk: &Archive,
    block: &SigningBlock,
    scheme: u32,
    mut records: Reader<'_>,
) -> Result<Option<Signers>> {
    let mut newest = None;
    while !records.is_empty() {
        let record = records.prefixed()?;
        let mut fields = record.clone();
        fields.prefixed()?;
        let sdk = SdkRange::read(&mut fields)?;
        if sdk.max == LATEST_SDK && newest.replace((sdk, record)).is_some() {
            return Err(invalid("two signers for the newest Android version"));
        }
    }
    let Some((sdk, mut record)) = newest else {
        return Ok(None);
    };

    let signer = Signer::verify(&mut record, Some(sdk))?;
    if scheme == V3 && signer.attribute(ROTATION_MIN_SDK)?.is_some() {
        return Err(stripped("v3.1"));
    }
    let mut past = match signer.attribute(PROOF_OF_ROTATION)? {
        Some(proof) => verify_rotation(proof)?,
        None => Vec::new(),
    };
    if past
        .pop()
        .is_some_and(|(last, _)| last.whole != signer.certificate.whole)
    {
        return Err(invalid("the proof of rotation is for another certificate"));
    }
    let current = vec![signer.certificate.sha256()];
    verify_content(apk, block, &[signer])?;
    Ok(Some(Signers {
        current,
        past: past
            .iter()
            .filter(|(_, capabilities)| capabilities & INSTALLED_DATA != 0)
            .map(|(certificate, _)| certificate.sha256())
            .collect(),
    }))
}

fn stripped(scheme: &str) -> Error {
    invalid(format!(
        "the APK was signed with scheme {scheme} too, but that signature is gone"
    ))
}

/// Android versions a v3 signer is for.
#[derive(Clone, Copy, Eq, PartialEq)]
struct SdkRange {
    min: u32,
    max: u32,
}

impl SdkRange {
    fn read(reader: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            min: reader.u32()?,
            max: reader.u32()?,
        })
    }
}

/// A signer whose signature over its own data is valid.
struct Signer<'a> {
    certificate: Certificate<'a>,
    /// Digest that the content of the APK must have.
    digest: (Hash, &'a [u8]),
    attributes: Reader<'a>,
}

impl<'a> Signer<'a> {
    /// Verifies the record of a signer. In v3 and later it has a range of Android versions, once
    /// signed and once not.
    fn verify(record: &mut Reader<'a>, sdk: Option<SdkRange>) -> Result<Self> {
        let mut data = record.prefixed()?;
        if sdk.is_some() {
            SdkRange::read(record)?;
        }
        let signatures = pairs(record.prefixed()?)?;
        let public_key = record.prefixed()?.rest();

        // Of equally strong ones the first counts.
        let best = signatures
            .iter()
            .filter_map(|(id, signature)| Some((*id, algorithm(*id)?, signature)))
            .reduce(|best, next| if next.1.1 > best.1.1 { next } else { best });
        let Some((id, algorithm, signature)) = best else {
            return Err(if signatures.is_empty() {
                invalid("no signatures")
            } else {
                Error::Unsupported("the signature algorithms of the APK".into())
            });
        };
        key::verify(public_key, algorithm, data.rest(), signature)?;

        let digests = pairs(data.prefixed()?)?;
        if !digests
            .iter()
            .map(|(id, _)| id)
            .eq(signatures.iter().map(|(id, _)| id))
        {
            return Err(invalid(
                "the digests and the signatures use different algorithms",
            ));
        }
        let mut digests = digests.iter().filter(|(other, _)| *other == id);
        let (Some((_, digest)), None) = (digests.next(), digests.next()) else {
            return Err(invalid("two digests of the content"));
        };
        let certificate = Certificate::parse(data.prefixed()?.prefixed()?.rest())?;
        if certificate.public_key != public_key {
            return Err(invalid("the certificate is for another key"));
        }
        if let Some(sdk) = sdk
            && SdkRange::read(&mut data)? != sdk
        {
            return Err(invalid(
                "the range of Android versions isn't the signed one",
            ));
        }
        Ok(Self {
            certificate,
            digest: (algorithm.1, digest),
            attributes: data.prefixed()?,
        })
    }

    fn attribute(&self, wanted: u32) -> Result<Option<Reader<'a>>> {
        let mut attributes = self.attributes.clone();
        let mut found = None;
        while !attributes.is_empty() {
            let mut attribute = attributes.prefixed()?;
            if attribute.u32()? == wanted && found.replace(attribute).is_some() {
                return Err(invalid("a signer has an attribute twice"));
            }
        }
        Ok(found)
    }
}

/// Signature algorithms by their ID, except DSA and those for fs-verity. The latter come together
/// with one of these.
const fn algorithm(id: u32) -> Option<(Padding, Hash)> {
    Some(match id {
        0x0101 => (Padding::RsaPss, Hash::Sha256),
        0x0102 => (Padding::RsaPss, Hash::Sha512),
        0x0103 => (Padding::RsaPkcs1, Hash::Sha256),
        0x0104 => (Padding::RsaPkcs1, Hash::Sha512),
        0x0201 => (Padding::Ecdsa, Hash::Sha256),
        0x0202 => (Padding::Ecdsa, Hash::Sha512),
        _ => return None,
    })
}

/// Reads records with the ID of an algorithm and a value.
fn pairs(mut records: Reader<'_>) -> Result<Vec<(u32, &[u8])>> {
    let mut pairs = Vec::new();
    while !records.is_empty() {
        let mut record = records.prefixed()?;
        pairs.push((record.u32()?, record.prefixed()?.rest()));
    }
    Ok(pairs)
}

/// Verifies that the owner of each certificate has signed the next one. Returns all of them, the
/// oldest first, and what each one may still be used for.
fn verify_rotation(mut proof: Reader<'_>) -> Result<Vec<(Certificate<'_>, u32)>> {
    proof.u32()?; // version
    let mut certificates: Vec<(Certificate<'_>, u32)> = Vec::new();
    let mut known = HashSet::new();
    let mut algorithm_of_next = 0;
    while !proof.is_empty() {
        let mut level = proof.prefixed()?;
        let mut data = level.prefixed()?;
        let capabilities = level.u32()?;
        let next = level.u32()?;
        let signature = level.prefixed()?.rest();

        if let Some((previous, _)) = certificates.last() {
            let algorithm = algorithm(algorithm_of_next).ok_or_else(|| {
                Error::Unsupported("the signature algorithm in the proof of rotation".into())
            })?;
            key::verify(previous.public_key, algorithm, data.rest(), signature)?;
        }
        let certificate = Certificate::parse(data.prefixed()?.rest())?;
        if !certificates.is_empty() && data.u32()? != algorithm_of_next {
            return Err(invalid(
                "the algorithm in the proof of rotation isn't the signed one",
            ));
        }
        if !known.insert(certificate.whole) {
            return Err(invalid("a certificate is twice in the proof of rotation"));
        }
        certificates.push((certificate, capabilities));
        algorithm_of_next = next;
    }
    Ok(certificates)
}

fn verify_content(apk: &Archive, block: &SigningBlock, signers: &[Signer<'_>]) -> Result<()> {
    for hash in [Hash::Sha256, Hash::Sha512] {
        let mut expected = signers
            .iter()
            .filter(|signer| signer.digest.0 == hash)
            .map(|signer| signer.digest.1)
            .peekable();
        if expected.peek().is_some() {
            let actual = content_digest(apk, block, hash)?;
            if expected.any(|expected| expected != actual) {
                return Err(invalid("the APK was changed after it was signed"));
            }
        }
    }
    Ok(())
}

/// Digest of everything but the signing block, in chunks of 1 MiB.
fn content_digest(apk: &Archive, block: &SigningBlock, hash: Hash) -> Result<Vec<u8>> {
    let file = apk.section();
    let mut count = 0_u32;
    let mut digests = Vec::new();
    let mut add = |chunk: &[u8]| {
        let mut context = Context::new(hash.algorithm());
        context.update(&[0xa5]);
        // A chunk has at most 1 MiB.
        context.update(&(chunk.len() as u32).to_le_bytes());
        context.update(chunk);
        digests.extend_from_slice(context.finish().as_ref());
        count += 1;
    };
    let end = apk.end();
    file.part(0..block.offset)?
        .for_each_block(CHUNK_LEN, &mut add)?;
    file.part(end.directory.clone())?
        .for_each_block(CHUNK_LEN, &mut add)?;
    // The record points to the central directory as if there were no signing block.
    let mut record = file.read(end.offset..file.len())?;
    let offset = u32::try_from(block.offset);
    let offset = offset.map_err(|_| Error::Unsupported("an APK of more than 4 GiB".into()))?;
    record[16..20].copy_from_slice(&offset.to_le_bytes());
    add(&record);

    let mut all = vec![0x5a];
    all.extend_from_slice(&count.to_le_bytes());
    all.append(&mut digests);
    Ok(digest(hash.algorithm(), &all).as_ref().to_vec())
}
