//! Builds compiled manifests and signs APKs.

use std::sync::{Arc, LazyLock};

use aws_lc_rs::digest::{SHA256, SHA512, digest};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{self, KeySize};
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING, ECDSA_P521_SHA512_ASN1_SIGNING,
    EcdsaKeyPair, EcdsaSigningAlgorithm, KeyPair, RSA_PKCS1_SHA256, RSA_PKCS1_SHA384,
    RSA_PKCS1_SHA512, RSA_PSS_SHA256, RSA_PSS_SHA512, RsaEncoding,
};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::zip::{Zip, le16, le32};
use crate::model::Checksum;

pub(crate) const V2: u32 = 0x7109_871a;
pub(crate) const V3: u32 = 0xf053_68c0;
pub(crate) const V3_1: u32 = 0x1b93_ad61;
/// Attribute of a v3 signer with the keys that it replaced.
pub(crate) const PROOF_OF_ROTATION: u32 = 0x3ba0_6f8c;
/// What a replaced key may still be used for, as `apksigner` writes it by default.
const CAPABILITIES: u32 = 0x17;

/// Resource IDs of the attributes in the namespace `android`.
pub(crate) const VERSION_CODE: u32 = 0x0101_021b;
pub(crate) const VERSION_NAME: u32 = 0x0101_021c;
pub(crate) const VERSION_CODE_MAJOR: u32 = 0x0101_0576;

/// Value of an attribute in a compiled XML file.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Value<'a> {
    Text(&'a str),
    Number(u32),
    Reference(u32),
}

/// A compiled XML file with one element. The attributes are found by their resource ID or, if that
/// is 0, by their name.
pub(crate) fn xml(element: &str, attributes: &[(u32, &str, Value<'_>)], utf8: bool) -> Vec<u8> {
    let mut attributes = attributes.to_vec();
    // The resource IDs belong to the first strings.
    attributes.sort_by_key(|(id, ..)| (*id == 0, *id));
    let mut strings: Vec<_> = attributes.iter().map(|(_, name, _)| *name).collect();
    let mut index = |text| {
        strings.push(text);
        strings.len() as u32 - 1
    };
    let element = index(element);
    let namespace = index("http://schemas.android.com/apk/res/android");
    let mut body = le32(&[u32::MAX, element]);
    body.extend(le16(&[20, 20, attributes.len(), 0, 0, 0]));
    for (name, (id, _, value)) in attributes.iter().enumerate() {
        let namespace = if *id == 0 { u32::MAX } else { namespace };
        body.extend(le32(&[namespace, name as u32, u32::MAX]));
        body.extend(le16(&[8]));
        let (kind, value) = match value {
            Value::Text(text) => (3, index(text)),
            Value::Number(number) => (0x10, *number),
            Value::Reference(id) => (1, *id),
        };
        body.extend([0, kind]);
        body.extend(le32(&[value]));
    }
    let ids: Vec<_> = attributes.iter().map(|(id, ..)| *id).collect();
    let ids: Vec<_> = ids.into_iter().take_while(|id| *id != 0).collect();

    let mut chunks = string_pool(&strings, utf8);
    chunks.extend(chunk(0x0180, &[], &le32(&ids)));
    chunks.extend(chunk(0x0100, &le32(&[1, u32::MAX]), &le32(&[0, namespace])));
    chunks.extend(chunk(0x0102, &le32(&[1, u32::MAX]), &body));
    chunks.extend(chunk(
        0x0103,
        &le32(&[1, u32::MAX]),
        &le32(&[u32::MAX, element]),
    ));
    chunk(0x0003, &[], &chunks)
}

fn chunk(kind: usize, header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut chunk = le16(&[kind, 8 + header.len()]);
    chunk.extend(le32(&[(8 + header.len() + body.len()) as u32]));
    chunk.extend(header);
    chunk.extend(body);
    chunk
}

fn string_pool(strings: &[&str], utf8: bool) -> Vec<u8> {
    let mut offsets = Vec::new();
    let mut data = Vec::new();
    for text in strings {
        offsets.push(data.len() as u32);
        let units: Vec<_> = text.encode_utf16().collect();
        if utf8 {
            for len in [units.len(), text.len()] {
                if len > 0x7f {
                    data.push(0x80 | (len >> 8) as u8);
                }
                data.push(len as u8);
            }
            data.extend(text.as_bytes());
            data.push(0);
        } else {
            if units.len() > 0x7fff {
                data.extend(le16(&[0x8000 | units.len() >> 16, units.len() & 0xffff]));
            } else {
                data.extend(le16(&[units.len()]));
            }
            data.extend(units.into_iter().chain([0]).flat_map(u16::to_le_bytes));
        }
    }
    data.resize(data.len().next_multiple_of(4), 0);
    let flags = if utf8 { 1 << 8 } else { 0 };
    let start = 28 + 4 * offsets.len() as u32;
    let mut body = le32(&offsets);
    body.extend(data);
    let header = le32(&[offsets.len() as u32, 0, flags, start, 0]);
    chunk(0x0001, &header, &body)
}

/// An APK to build. By default it is the base APK of `org.example.app` 1.2 with version code 7, without
/// native code and signed with one key.
#[derive(Clone)]
pub(crate) struct Apk {
    pub(crate) package: &'static str,
    pub(crate) version_code: u32,
    pub(crate) version_name: Option<Value<'static>>,
    pub(crate) split: Option<&'static str>,
    pub(crate) abis: &'static [&'static str],
    pub(crate) signatures: Vec<(u32, Vec<SchemeSigner>)>,
}

impl Default for Apk {
    fn default() -> Self {
        Self {
            package: "org.example.app",
            version_code: 7,
            version_name: Some(Value::Text("1.2")),
            split: None,
            abis: &[],
            signatures: vec![(V2, vec![SchemeSigner::v2(&P256, 0x0201)])],
        }
    }
}

impl Apk {
    pub(crate) fn split(name: &'static str) -> Self {
        Self {
            version_name: None,
            split: Some(name),
            ..Self::default()
        }
    }

    fn manifest(&self) -> Vec<u8> {
        let code = Value::Number(self.version_code);
        let mut attributes = vec![
            (VERSION_CODE, "versionCode", code),
            (0, "package", Value::Text(self.package)),
        ];
        attributes.extend(
            self.version_name
                .map(|name| (VERSION_NAME, "versionName", name)),
        );
        attributes.extend(self.split.map(|name| (0, "split", Value::Text(name))));
        xml("manifest", &attributes, true)
    }

    /// The files in it.
    pub(crate) fn zip(&self) -> Zip {
        let zip = Zip::new()
            .deflated("AndroidManifest.xml", self.manifest())
            .stored("classes.dex", "code");
        self.abis.iter().fold(zip, |zip, abi| {
            zip.stored(format!("lib/{abi}/liba.so"), "code")
        })
    }

    pub(crate) fn build(&self) -> Vec<u8> {
        sign(&self.zip().build(), &self.signatures)
    }
}

/// Manifest of the default [`Apk`] or a split of it.
pub(crate) fn manifest(split: Option<&'static str>) -> Vec<u8> {
    split.map_or_else(Apk::default, Apk::split).manifest()
}

/// A key with a certificate for it.
pub(crate) struct Key {
    pair: Pair,
    pub(crate) certificate: Vec<u8>,
    /// `SubjectPublicKeyInfo` in the certificate.
    pub(crate) public_key: Vec<u8>,
    serial: u8,
}

enum Pair {
    Rsa(rsa::KeyPair),
    Ecdsa(EcdsaKeyPair),
}

pub(crate) static RSA: LazyLock<Key> = LazyLock::new(|| {
    let pair = rsa::KeyPair::generate(KeySize::Rsa2048).unwrap();
    let public_key = pair.public_key().as_der().unwrap().as_ref().to_vec();
    Key::new(Pair::Rsa(pair), public_key, 1)
});
pub(crate) static P256: LazyLock<Key> =
    LazyLock::new(|| Key::ecdsa(&ECDSA_P256_SHA256_ASN1_SIGNING, 2));
pub(crate) static P384: LazyLock<Key> =
    LazyLock::new(|| Key::ecdsa(&ECDSA_P384_SHA384_ASN1_SIGNING, 3));
pub(crate) static P521: LazyLock<Key> =
    LazyLock::new(|| Key::ecdsa(&ECDSA_P521_SHA512_ASN1_SIGNING, 4));

impl Key {
    fn ecdsa(algorithm: &'static EcdsaSigningAlgorithm, serial: u8) -> Self {
        let pair = EcdsaKeyPair::generate(algorithm).unwrap();
        let public_key = pair.public_key().as_der().unwrap().as_ref().to_vec();
        Self::new(Pair::Ecdsa(pair), public_key, serial)
    }

    fn new(pair: Pair, public_key: Vec<u8>, serial: u8) -> Self {
        Self {
            pair,
            certificate: certificate(&public_key, serial),
            public_key,
            serial,
        }
    }

    pub(crate) fn sha256(&self) -> Checksum {
        let digest = digest(&SHA256, &self.certificate);
        Checksum::Sha256(digest.as_ref().try_into().unwrap())
    }

    /// Signs with an RSA algorithm, or with the only one that an ECDSA key has.
    fn sign_with(&self, rsa: &'static dyn RsaEncoding, data: &[u8]) -> Vec<u8> {
        let random = SystemRandom::new();
        match &self.pair {
            Pair::Rsa(pair) => {
                let mut signature = vec![0; pair.public_modulus_len()];
                pair.sign(rsa, &random, data, &mut signature).unwrap();
                signature
            }
            Pair::Ecdsa(pair) => pair.sign(&random, data).unwrap().as_ref().to_vec(),
        }
    }

    /// Signs with an algorithm of APK Signature Scheme v2.
    fn sign(&self, algorithm: u32, data: &[u8]) -> Vec<u8> {
        let rsa: &'static dyn RsaEncoding = match algorithm {
            0x0101 => &RSA_PSS_SHA256,
            0x0102 => &RSA_PSS_SHA512,
            0x0104 => &RSA_PKCS1_SHA512,
            _ => &RSA_PKCS1_SHA256,
        };
        self.sign_with(rsa, data)
    }
}

/// A DER value.
pub(crate) fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let mut value = vec![tag];
    match content.len() {
        len @ ..=0x7f => value.push(len as u8),
        len @ ..=0xff => value.extend([0x81, len as u8]),
        len => value.extend([0x82, (len >> 8) as u8, len as u8]),
    }
    value.extend(content);
    value
}

fn certificate(public_key: &[u8], serial: u8) -> Vec<u8> {
    let version = der(0xa0, &[&der(2, &[&[2]])]);
    let empty = der(0x30, &[]);
    let serial = der(2, &[&[serial]]);
    let fields = [
        &version, &serial, &empty, &empty, &empty, &empty, public_key,
    ];
    der(0x30, &[&der(0x30, &fields), &empty, &der(3, &[&[0]])])
}

/// A signer of APK Signature Scheme v2 or later. The fields are written as they are, even if they
/// contradict each other.
#[derive(Clone)]
pub(crate) struct SchemeSigner {
    pub(crate) key: &'static Key,
    pub(crate) certificate: Vec<u8>,
    pub(crate) public_key: Vec<u8>,
    /// Algorithms of the digests and of the signatures.
    pub(crate) digests: Vec<u32>,
    pub(crate) signatures: Vec<u32>,
    /// First and last Android version in the signed and in the unsigned part. Only in v3.
    pub(crate) sdk: Option<[[u32; 2]; 2]>,
    pub(crate) attributes: Vec<(u32, Vec<u8>)>,
    /// Change the data before it is signed, and the whole record.
    pub(crate) edit_signed: Edit,
    pub(crate) edit_record: Edit,
}

pub(crate) type Edit = Arc<dyn Fn(&mut Vec<u8>) + Send + Sync>;

impl SchemeSigner {
    pub(crate) fn v2(key: &'static Key, algorithm: u32) -> Self {
        Self {
            key,
            certificate: key.certificate.clone(),
            public_key: key.public_key.clone(),
            digests: vec![algorithm],
            signatures: vec![algorithm],
            sdk: None,
            attributes: Vec::new(),
            edit_signed: Arc::new(|_| ()),
            edit_record: Arc::new(|_| ()),
        }
    }

    pub(crate) fn v3(key: &'static Key, algorithm: u32) -> Self {
        Self::v2(key, algorithm).for_sdk(28, i32::MAX as u32)
    }

    pub(crate) fn for_sdk(mut self, min: u32, max: u32) -> Self {
        self.sdk = Some([[min, max]; 2]);
        self
    }

    pub(crate) fn with_attribute(mut self, id: u32, value: Vec<u8>) -> Self {
        self.attributes.push((id, value));
        self
    }

    fn record(&self, apk: &[&[u8]]) -> Vec<u8> {
        let pair = |id: &u32, value: &[u8]| prefixed(&[&le32(&[*id]), &prefixed(&[value])]);
        let digests: Vec<_> = self
            .digests
            .iter()
            .map(|id| pair(id, &content_digest(apk, *id)))
            .collect();
        let attributes: Vec<_> = self
            .attributes
            .iter()
            .map(|(id, value)| prefixed(&[&le32(&[*id]), value]))
            .collect();
        let [signed_sdk, sdk] = self
            .sdk
            .map_or_else(Default::default, |sdk| sdk.map(|sdk| le32(&sdk)));
        let mut data = [
            prefixed(&[&digests.concat()]),
            prefixed(&[&prefixed(&[&self.certificate])]),
            signed_sdk,
            prefixed(&[&attributes.concat()]),
        ]
        .concat();
        (self.edit_signed)(&mut data);
        let signatures: Vec<_> = self
            .signatures
            .iter()
            .map(|id| pair(id, &self.key.sign(*id, &data)))
            .collect();
        let mut record = [
            prefixed(&[&data]),
            sdk,
            prefixed(&[&signatures.concat()]),
            prefixed(&[&self.public_key]),
        ]
        .concat();
        (self.edit_record)(&mut record);
        prefixed(&[&record])
    }
}

/// Proof that each key was replaced by the next one.
pub(crate) fn proof_of_rotation(keys: &[(&'static Key, u32)]) -> Vec<u8> {
    build_proof(keys, CAPABILITIES, |_| ())
}

/// Proof in which the replaced keys have only these capabilities left.
pub(crate) fn proof_with_capabilities(keys: &[(&'static Key, u32)], capabilities: u32) -> Vec<u8> {
    build_proof(keys, capabilities, |_| ())
}

/// Proof with changes to the data about each key before it is signed.
pub(crate) fn edited_proof_of_rotation(
    keys: &[(&'static Key, u32)],
    edit: impl Fn(&mut Vec<u8>),
) -> Vec<u8> {
    build_proof(keys, CAPABILITIES, edit)
}

fn build_proof(
    keys: &[(&'static Key, u32)],
    capabilities: u32,
    edit: impl Fn(&mut Vec<u8>),
) -> Vec<u8> {
    let mut proof = le32(&[1]);
    let mut previous: Option<(&Key, u32)> = None;
    for (key, algorithm) in keys {
        let signed_by = previous.map_or(0, |(_, algorithm)| algorithm);
        let mut data = [prefixed(&[&key.certificate]), le32(&[signed_by])].concat();
        edit(&mut data);
        let signature =
            previous.map_or_else(Vec::new, |(key, algorithm)| key.sign(algorithm, &data));
        proof.extend(prefixed(&[
            &prefixed(&[&data]),
            &le32(&[capabilities, *algorithm]),
            &prefixed(&[&signature]),
        ]));
        previous = Some((key, *algorithm));
    }
    proof
}

fn prefixed(parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    [le32(&[content.len() as u32]), content].concat()
}

fn content_digest(parts: &[&[u8]], algorithm: u32) -> Vec<u8> {
    let hash = if matches!(algorithm, 0x0102 | 0x0104 | 0x0202) {
        &SHA512
    } else {
        &SHA256
    };
    let chunks: Vec<_> = parts.iter().flat_map(|part| part.chunks(1 << 20)).collect();
    let mut digests = [&[0x5a][..], &le32(&[chunks.len() as u32])].concat();
    for chunk in chunks {
        let data = [&[0xa5][..], &le32(&[chunk.len() as u32]), chunk].concat();
        digests.extend(digest(hash, &data).as_ref());
    }
    digest(hash, &digests).as_ref().to_vec()
}

/// Inserts an APK Signing Block with signatures of these schemes.
pub(crate) fn sign(apk: &[u8], schemes: &[(u32, Vec<SchemeSigner>)]) -> Vec<u8> {
    let (entries, directory, end) = split(apk);
    let mut pairs = Vec::new();
    // Something that isn't a signature comes first.
    for (id, value) in [(0x4272_6577, vec![0; 10])]
        .into_iter()
        .chain(schemes.iter().map(|(id, signers)| {
            let records = signers
                .iter()
                .map(|signer| signer.record(&[entries, directory, end]));
            (*id, prefixed(&[&records.collect::<Vec<_>>().concat()]))
        }))
    {
        pairs.extend((value.len() as u64 + 4).to_le_bytes());
        pairs.extend(le32(&[id]));
        pairs.extend(value);
    }
    insert_block(apk, &pairs)
}

/// Inserts an APK Signing Block with this content.
pub(crate) fn insert_block(apk: &[u8], pairs: &[u8]) -> Vec<u8> {
    let (entries, directory, end) = split(apk);
    let len = (pairs.len() as u64 + 24).to_le_bytes();
    let block = [&len[..], pairs, &len, b"APK Sig Block 42"].concat();
    let mut end = end.to_vec();
    let start = (entries.len() + block.len()) as u32;
    end[16..20].copy_from_slice(&start.to_le_bytes());
    [entries, &block, directory, &end].concat()
}

/// Splits an archive without a comment into the entries, the central directory, and the rest.
fn split(apk: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let (rest, end) = apk.split_at(apk.len() - 22);
    let start = u32::from_le_bytes(end[16..20].try_into().unwrap());
    let (entries, directory) = rest.split_at(start as usize);
    (entries, directory, end)
}

/// Signs files the way of a JAR. The functions can change what is signed.
#[derive(Clone)]
pub(crate) struct Jar {
    pub(crate) manifest: String,
    pub(crate) signature_file: fn(String) -> String,
    pub(crate) pkcs7: Pkcs7,
}

/// Details of a PKCS #7 signature.
#[derive(Clone, Copy)]
pub(crate) struct Pkcs7 {
    /// OIDs of the hash function and of the signature algorithm, by default those of the key.
    pub(crate) hash: Option<&'static [u8]>,
    pub(crate) algorithm: Option<&'static [u8]>,
    pub(crate) signed_attributes: bool,
    pub(crate) content_type: &'static [u8],
    /// Content of the name of the issuer in the signer's certificate.
    pub(crate) issuer: &'static [u8],
    /// Serial number of the signer's certificate, by default the right one.
    pub(crate) serial: Option<u8>,
    pub(crate) signers: usize,
}

pub(crate) const OID_DATA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x01";
pub(crate) const OID_SHA256: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x01";
pub(crate) const OID_SHA384: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x02";
pub(crate) const OID_SHA512: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x03";
pub(crate) const OID_RSA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01";
pub(crate) const OID_ECDSA: &[u8] = b"\x2a\x86\x48\xce\x3d\x02\x01";

impl Default for Pkcs7 {
    fn default() -> Self {
        Self {
            hash: None,
            algorithm: None,
            signed_attributes: false,
            content_type: OID_DATA,
            issuer: &[],
            serial: None,
            signers: 1,
        }
    }
}

/// Attribute with the SHA-256 digest of something.
pub(crate) fn sha256_attribute(name: &str, data: &[u8]) -> String {
    let digest = BASE64_STANDARD.encode(digest(&SHA256, data));
    format!("SHA-256-{name}: {digest}\r\n")
}

impl Jar {
    pub(crate) fn new(files: &[(&str, &[u8])]) -> Self {
        let mut manifest = "Manifest-Version: 1.0\r\n\r\n".to_owned();
        for (name, content) in files {
            manifest += &wrapped(&format!("Name: {name}"));
            manifest += &sha256_attribute("Digest", content);
            manifest += "\r\n";
        }
        Self {
            manifest,
            signature_file: |text| text,
            pkcs7: Pkcs7::default(),
        }
    }

    /// The part of the manifest about single files. A signature file has the same sections. Their
    /// digests are different ones, but nobody looks at them.
    pub(crate) fn sections(&self) -> &str {
        let ends = ["\r\n\r\n", "\n\n", "\r\r"];
        let sections = ends.iter().find_map(|end| self.manifest.split_once(end));
        sections.map_or("", |(_, sections)| sections)
    }

    /// Adds the files of the signature to the archive.
    pub(crate) fn sign(&self, zip: Zip, keys: &[&Key]) -> Zip {
        let mut zip = zip.deflated("META-INF/MANIFEST.MF", &self.manifest);
        for (number, key) in keys.iter().enumerate() {
            let text = "Signature-Version: 1.0\r\n".to_owned()
                + &sha256_attribute("Digest-Manifest", self.manifest.as_bytes())
                + "\r\n"
                + self.sections();
            let text = (self.signature_file)(text);
            let block = self.pkcs7.sign(key, text.as_bytes());
            let extension = match key.pair {
                Pair::Rsa(_) => "RSA",
                Pair::Ecdsa(_) => "EC",
            };
            zip = zip
                .deflated(format!("META-INF/K{number}.SF"), text)
                .deflated(format!("META-INF/K{number}.{extension}"), block);
        }
        zip
    }
}

/// Wraps a line after 72 bytes including the line break.
fn wrapped(line: &str) -> String {
    let (first, mut rest) = line.split_at(line.len().min(70));
    let mut text = format!("{first}\r\n");
    while !rest.is_empty() {
        let (next, left) = rest.split_at(rest.len().min(69));
        text += &format!(" {next}\r\n");
        rest = left;
    }
    text
}

impl Pkcs7 {
    pub(crate) fn sign(&self, key: &Key, content: &[u8]) -> Vec<u8> {
        self.sign_edited(key, content, |_| ())
    }

    /// Changes the signed attributes before they are signed.
    pub(crate) fn sign_edited(
        &self,
        key: &Key,
        content: &[u8],
        edit: impl Fn(&mut Vec<u8>),
    ) -> Vec<u8> {
        let (hash, algorithm) = match (&key.pair, key.serial) {
            (Pair::Rsa(_), _) => (OID_SHA256, OID_RSA),
            (_, 2) => (OID_SHA256, OID_ECDSA),
            (_, 3) => (OID_SHA384, OID_ECDSA),
            _ => (OID_SHA512, OID_ECDSA),
        };
        let hash = self.hash.unwrap_or(hash);
        let algorithm = self.algorithm.unwrap_or(algorithm);
        let (rsa, function): (&'static dyn RsaEncoding, _) = match hash {
            OID_SHA384 => (&RSA_PKCS1_SHA384, &aws_lc_rs::digest::SHA384),
            OID_SHA512 => (&RSA_PKCS1_SHA512, &SHA512),
            _ => (&RSA_PKCS1_SHA256, &SHA256),
        };

        let null = der(5, &[]);
        let oid = |oid: &[u8]| der(6, &[oid]);
        let version = der(2, &[&[1]]);
        let mut attributes = Vec::new();
        let signature = if self.signed_attributes {
            let attribute = |id: &[u8], value: &[u8]| der(0x30, &[&oid(id), &der(0x31, &[value])]);
            let digest = digest(function, content);
            let mut content = [
                attribute(
                    b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x03",
                    &oid(self.content_type),
                ),
                attribute(
                    b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x04",
                    &der(4, &[digest.as_ref()]),
                ),
                attribute(b"\x2a\x03", &null),
            ]
            .concat();
            edit(&mut content);
            attributes = der(0xa0, &[&content]);
            key.sign_with(rsa, &der(0x31, &[&content]))
        } else {
            key.sign_with(rsa, content)
        };
        let serial = der(2, &[&[self.serial.unwrap_or(key.serial)]]);
        let signer = der(
            0x30,
            &[
                &version,
                &der(0x30, &[&der(0x30, &[self.issuer]), &serial]),
                &der(0x30, &[&oid(hash), &null]),
                &attributes,
                &der(0x30, &[&oid(algorithm), &null]),
                &der(4, &[&signature]),
            ],
        );
        // A certificate that isn't the signer's comes first.
        let other = certificate(&key.public_key, 99);
        let data = der(
            0x30,
            &[
                &version,
                &der(0x31, &[]),
                &der(0x30, &[&oid(OID_DATA)]),
                &der(0xa0, &[&other, &key.certificate]),
                &der(0x31, &[&signer.repeat(self.signers)]),
            ],
        );
        let signed_data = oid(b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02");
        der(0x30, &[&signed_data, &der(0xa0, &[&data])])
    }
}
