//! JAR signing, known as APK Signature Scheme v1. F-Droid repositories sign their index with it.
//!
//! The checks follow `StrictJarVerifier` of the Android platform and `V1SchemeVerifier` of
//! `apksigner`, whichever is stricter.

use std::collections::{HashMap, HashSet};

use aws_lc_rs::digest::Context;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::der::{CONTEXT_0, Certificate, Der, INTEGER, OCTET_STRING, OID, SEQUENCE, SET};
use super::key::{self, Hash, Padding, digest};
use super::{Signers, invalid};
use crate::archive::file::Archive;
use crate::{Error, Result};

const MANIFEST: &str = "META-INF/MANIFEST.MF";
/// Longest file of the signature. The manifest needs about 100 bytes per file in the APK.
const MAX_LEN: u64 = 64 << 20;
const MAX_SIGNERS: usize = 10;
/// Most attributes in a section. Millions of short ones would take many times their length.
const MAX_ATTRIBUTES: usize = 1000;

pub(in crate::archive) fn verify(apk: &Archive) -> Result<Signers> {
    let unsigned = || invalid("the archive isn't signed");
    let manifest = apk.entry(MANIFEST).ok_or_else(unsigned)?;
    let manifest = apk.read(manifest, MAX_LEN)?;
    let blocks: Vec<_> = apk
        .entries()
        .iter()
        .filter_map(|entry| Some((entry, signature_name(&entry.name)?)))
        .collect();
    if blocks.len() > MAX_SIGNERS {
        return Err(invalid("the archive has too many signers"));
    }

    let mut current = Vec::new();
    for (block, name) in blocks {
        let Some(signature_file) = apk.entry(&format!("{name}.SF")) else {
            continue;
        };
        let block = apk.read(block, MAX_LEN)?;
        let signature_file = apk.read(signature_file, MAX_LEN)?;
        current.push(verify_pkcs7(&block, &signature_file)?.sha256());
        verify_signature_file(apk, &signature_file, &manifest)?;
    }
    if current.is_empty() {
        return Err(unsigned());
    }
    verify_entries(apk, &manifest)?;
    current.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(Signers {
        current,
        past: Vec::new(),
    })
}

/// `META-INF/CERT` for `META-INF/CERT.RSA`. As on Android, the file may be in a subdirectory.
fn signature_name(entry: &str) -> Option<&str> {
    let (name, extension) = entry.rsplit_once('.')?;
    let is_signature = name.starts_with("META-INF/") && matches!(extension, "RSA" | "DSA" | "EC");
    is_signature.then_some(name)
}

/// Checks that the signature file is about this manifest and all files.
fn verify_signature_file(apk: &Archive, signature_file: &[u8], manifest: &[u8]) -> Result<()> {
    let (attributes, sections) = Attributes::read(signature_file)?;
    if attributes.get("Signature-Version").is_none() {
        return Err(invalid("the signature file has no version"));
    }
    let later = attributes.get("X-Android-APK-Signed").unwrap_or_default();
    if later
        .split(',')
        .any(|id| matches!(id.trim().parse(), Ok(2 | 3)))
    {
        return Err(invalid(
            "the archive was signed with a later scheme too, but that signature is gone",
        ));
    }
    let (_, rest) = Attributes::read(manifest)?;
    let main = &manifest[..manifest.len() - rest.len()];
    if let Some(expected) = attributes.digest("-Digest-Manifest-Main-Attributes") {
        expected.verify(main, "the beginning of the manifest")?;
    }
    // Android also accepts digests of single sections, but every signing tool writes this one.
    let expected = attributes.digest("-Digest-Manifest");
    let expected = expected.ok_or_else(|| invalid("no digest of the manifest"))?;
    expected.verify(manifest, "the manifest")?;

    // Android takes a file for unsigned if only the manifest lists it. The digests here don't
    // matter, because the one of the manifest is right.
    let entries = apk.entries().iter().map(|entry| &*entry.name);
    let mut missing: HashSet<_> = entries.filter(|name| is_signed(name)).collect();
    for_each_section(sections, |name, _| {
        missing.remove(name);
        Ok(())
    })?;
    missing
        .into_iter()
        .next()
        .map_or(Ok(()), |name| Err(not_signed(name)))
}

/// Checks that the manifest has the digest of every file, and that no file is gone.
fn verify_entries(apk: &Archive, manifest: &[u8]) -> Result<()> {
    let (_, sections) = Attributes::read(manifest)?;
    let entries = apk.entries().iter();
    let mut entries: HashMap<_, _> = entries.map(|entry| (&*entry.name, Some(entry))).collect();
    for_each_section(sections, |name, section| {
        let entry = entries.get_mut(name);
        let entry = entry.ok_or_else(|| invalid(format!("{name:?} is gone")))?;
        let entry = entry.take();
        let entry = entry.ok_or_else(|| malformed("two sections are about the same file"))?;
        if !is_signed(name) {
            return Ok(());
        }
        let expected = section.digest("-Digest").ok_or_else(|| not_signed(name))?;
        let mut context = Context::new(expected.hash.algorithm());
        apk.unpack(entry, |data| {
            context.update(data);
            Ok(())
        })?;
        expected.compare(context.finish().as_ref(), &format!("{name:?}"))
    })?;
    let mut left = entries.into_values().flatten();
    match left.find(|entry| is_signed(&entry.name)) {
        Some(entry) => Err(not_signed(&entry.name)),
        None => Ok(()),
    }
}

/// Reads the sections after the first one, which are about single files.
fn for_each_section(
    mut text: &[u8],
    mut check: impl FnMut(&str, &Attributes) -> Result<()>,
) -> Result<()> {
    while !text.is_empty() {
        let (section, rest) = Attributes::read(text)?;
        text = rest;
        // There may be several empty lines between the sections.
        if section.0.is_empty() {
            continue;
        }
        let name = section.get("Name");
        check(
            name.ok_or_else(|| malformed("a section has no name"))?,
            &section,
        )?;
    }
    Ok(())
}

fn not_signed(entry: &str) -> Error {
    invalid(format!("{entry:?} isn't signed"))
}

/// Whether an entry of the APK must be in the manifest.
fn is_signed(entry: &str) -> bool {
    !entry.ends_with('/') && !entry.starts_with("META-INF/")
}

/// Digest that something must have.
struct Expected<'a> {
    hash: Hash,
    base64: &'a str,
}

impl Expected<'_> {
    fn verify(&self, data: &[u8], what: &str) -> Result<()> {
        self.compare(digest(self.hash, data).as_ref(), what)
    }

    fn compare(&self, digest: &[u8], what: &str) -> Result<()> {
        if BASE64_STANDARD.encode(digest) == self.base64 {
            Ok(())
        } else {
            Err(invalid(format!(
                "{what} was changed after the archive was signed"
            )))
        }
    }
}

/// A section of a manifest or a signature file.
struct Attributes(Vec<(String, String)>);

impl Attributes {
    /// Reads the lines up to and including the next empty one. Returns what comes after it.
    fn read(mut text: &[u8]) -> Result<(Self, &[u8])> {
        let mut lines: Vec<Vec<u8>> = Vec::new();
        while !text.is_empty() {
            let (line, rest) = split_line(text);
            text = rest;
            if line.is_empty() {
                break;
            }
            match (line.strip_prefix(b" "), lines.last_mut()) {
                // Lines are wrapped after 72 bytes, even within a character.
                (Some(more), Some(line)) => line.extend_from_slice(more),
                (Some(_), None) => return Err(malformed("it begins with a continuation")),
                (None, _) => lines.push(line.to_vec()),
            }
            if lines.len() > MAX_ATTRIBUTES {
                return Err(malformed("a section has too many attributes"));
            }
        }
        let attributes = lines.into_iter().map(|line| {
            let line = String::from_utf8(line).ok()?;
            let (name, value) = line.split_once(": ")?;
            Some((name.to_owned(), value.to_owned()))
        });
        let attributes = attributes.collect::<Option<_>>();
        let attributes = attributes.ok_or_else(|| malformed("a line isn't an attribute"))?;
        Ok((Self(attributes), text))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(other, _)| other.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The strongest digest in an attribute with this end of the name.
    fn digest(&self, suffix: &str) -> Option<Expected<'_>> {
        [
            ("SHA-512", Hash::Sha512),
            ("SHA-384", Hash::Sha384),
            ("SHA-256", Hash::Sha256),
            ("SHA1", Hash::Sha1),
        ]
        .into_iter()
        .find_map(|(name, hash)| {
            let base64 = self.get(&format!("{name}{suffix}"))?;
            Some(Expected { hash, base64 })
        })
    }
}

/// Splits after the first line break: CR LF, LF, or CR.
fn split_line(text: &[u8]) -> (&[u8], &[u8]) {
    let is_break = |byte: &u8| matches!(byte, b'\r' | b'\n');
    let Some(end) = text.iter().position(is_break) else {
        return (text, &[]);
    };
    let len = if text[end..].starts_with(b"\r\n") {
        2
    } else {
        1
    };
    (&text[..end], &text[end + len..])
}

fn malformed(why: &str) -> Error {
    Error::Parse(format!("malformed manifest or signature file: {why}"))
}

const DATA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x01";
const SIGNED_DATA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02";
const CONTENT_TYPE: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x03";
const MESSAGE_DIGEST: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x04";
const CONTEXT_1: u8 = 0xa1;

/// Verifies a detached PKCS #7 signature and returns the certificate of the signer.
fn verify_pkcs7<'a>(block: &'a [u8], content: &[u8]) -> Result<Certificate<'a>> {
    let mut outer = Der::new(block).enter(SEQUENCE)?;
    if outer.expect(OID)?.content != SIGNED_DATA {
        return Err(outer.unexpected());
    }
    let mut data = outer.enter(CONTEXT_0)?.enter(SEQUENCE)?;
    data.expect(INTEGER)?; // version
    data.expect(SET)?; // digest algorithms
    data.expect(SEQUENCE)?; // content
    let mut certificates = data.enter(CONTEXT_0)?;
    data.optional(CONTEXT_1)?; // revocation lists
    let mut signers = data.enter(SET)?;
    let mut signer = signers.enter(SEQUENCE)?;
    if !signers.is_empty() {
        return Err(Error::Unsupported(
            "several signers in one signature file".into(),
        ));
    }

    signer.expect(INTEGER)?; // version
    let mut id = signer.enter(SEQUENCE)?;
    let (issuer, serial) = (id.expect(SEQUENCE)?.whole, id.expect(INTEGER)?.whole);
    let hash = hash(signer.enter(SEQUENCE)?.expect(OID)?.content);
    let attributes = signer.optional(CONTEXT_0)?;
    let scheme = padding(signer.enter(SEQUENCE)?.expect(OID)?.content).zip(hash);
    let signature = signer.expect(OCTET_STRING)?.content;
    let scheme = scheme.filter(|((_, only), hash)| only.is_none_or(|only| only == *hash));
    let Some(((padding, _), hash)) = scheme else {
        return Err(Error::Unsupported(
            "the signature algorithm of the archive".into(),
        ));
    };

    let certificate = loop {
        if certificates.is_empty() {
            return Err(invalid("the certificate of the signer is missing"));
        }
        let certificate = Certificate::parse(certificates.expect(SEQUENCE)?.whole)?;
        if certificate.issuer == issuer && certificate.serial == serial {
            break certificate;
        }
    };
    let verify = |message| key::verify(certificate.public_key, (padding, hash), message, signature);
    match attributes {
        None => verify(content)?,
        Some(attributes) => {
            // They are signed as a set, although they are stored with another tag.
            let mut signed = attributes.whole.to_vec();
            signed[0] = SET;
            verify(&signed)?;
            verify_signed_attributes(attributes.content, digest(hash, content).as_ref())?;
        }
    }
    Ok(certificate)
}

/// Checks that the signed attributes are about data with this digest.
fn verify_signed_attributes(attributes: &[u8], digest: &[u8]) -> Result<()> {
    let mut attributes = Der::new(attributes);
    let mut is_data = false;
    let mut has_digest = false;
    while !attributes.is_empty() {
        let mut attribute = attributes.enter(SEQUENCE)?;
        let id = attribute.expect(OID)?.content;
        let mut values = attribute.enter(SET)?;
        match id {
            CONTENT_TYPE => is_data = values.expect(OID)?.content == DATA,
            MESSAGE_DIGEST => has_digest = values.expect(OCTET_STRING)?.content == digest,
            _ => {}
        }
    }
    if is_data && has_digest {
        Ok(())
    } else {
        Err(invalid("the signature is about another signature file"))
    }
}

fn hash(oid: &[u8]) -> Option<Hash> {
    Some(match oid {
        b"\x2b\x0e\x03\x02\x1a" => Hash::Sha1,
        b"\x60\x86\x48\x01\x65\x03\x04\x02\x01" => Hash::Sha256,
        b"\x60\x86\x48\x01\x65\x03\x04\x02\x02" => Hash::Sha384,
        b"\x60\x86\x48\x01\x65\x03\x04\x02\x03" => Hash::Sha512,
        _ => return None,
    })
}

/// Padding that an algorithm stands for, and the only hash function it goes with, if it names one.
fn padding(oid: &[u8]) -> Option<(Padding, Option<Hash>)> {
    use Hash::{Sha1, Sha256, Sha384, Sha512};
    use Padding::{Ecdsa, RsaPkcs1};
    Some(match oid {
        b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01" => (RsaPkcs1, None),
        b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x05" => (RsaPkcs1, Some(Sha1)),
        b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0b" => (RsaPkcs1, Some(Sha256)),
        b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0c" => (RsaPkcs1, Some(Sha384)),
        b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0d" => (RsaPkcs1, Some(Sha512)),
        b"\x2a\x86\x48\xce\x3d\x02\x01" => (Ecdsa, None),
        b"\x2a\x86\x48\xce\x3d\x04\x01" => (Ecdsa, Some(Sha1)),
        b"\x2a\x86\x48\xce\x3d\x04\x03\x02" => (Ecdsa, Some(Sha256)),
        b"\x2a\x86\x48\xce\x3d\x04\x03\x03" => (Ecdsa, Some(Sha384)),
        b"\x2a\x86\x48\xce\x3d\x04\x03\x04" => (Ecdsa, Some(Sha512)),
        _ => return None,
    })
}
