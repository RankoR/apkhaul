use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::super::app;
use super::{assert_invalid, assert_malformed, assert_unsupported, sorted, verify_bytes};
use crate::Error;
use crate::model::Checksum;
use crate::tests::apk::{
    Jar, Key, OID_SHA384, OID_SHA512, P256, P384, P521, Pkcs7, RSA, manifest, sha256_attribute,
};
use crate::tests::zip::Zip;

const LONG_NAME: &str = "res/a-name-that-does-not-fit-into-a-line-of-72-bytes/and-goes-on-in-the-next-one/and-the-one-after-that-because-it-is-so-long.xml";

/// Unsigned files of an APK and what signs them.
fn sample() -> (Zip, Jar) {
    let zip = app(None).deflated(LONG_NAME, "long").stored("empty", "");
    let jar = Jar::new(&[
        ("AndroidManifest.xml", &manifest(None)),
        ("classes.dex", b"code"),
        (LONG_NAME, b"long"),
        ("empty", b""),
    ]);
    (zip, jar)
}

fn signature_file(jar: &Jar) -> String {
    let digest = sha256_attribute("Digest-Manifest", jar.manifest.as_bytes());
    format!("Signature-Version: 1.0\r\n{digest}\r\n{}", jar.sections())
}

fn sign(change: impl FnOnce(&mut Jar), keys: &[&Key]) -> Vec<u8> {
    let (zip, mut jar) = sample();
    change(&mut jar);
    jar.sign(zip, keys).build()
}

fn assert_signed_by(apk: &[u8], keys: &[&Key]) {
    let signers = verify_bytes(apk).unwrap();
    assert_eq!(signers.current, sorted(keys));
    assert_eq!(signers.past, []);
}

#[test]
fn every_kind_of_key_is_verified() {
    for key in [&*RSA, &*P256, &*P384, &*P521] {
        for signed_attributes in [false, true] {
            let apk = sign(
                |jar| jar.pkcs7.signed_attributes = signed_attributes,
                &[key],
            );
            assert_signed_by(&apk, &[key]);
        }
    }
    assert_signed_by(&sign(|_| (), &[&P256, &RSA]), &[&RSA, &P256]);
}

#[test]
fn algorithm_may_name_its_hash_function() {
    const RSA_WITH_SHA256: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0b";
    const RSA_WITH_SHA384: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0c";
    const RSA_WITH_SHA512: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0d";
    const ECDSA_WITH_SHA256: &[u8] = b"\x2a\x86\x48\xce\x3d\x04\x03\x02";
    const ECDSA_WITH_SHA384: &[u8] = b"\x2a\x86\x48\xce\x3d\x04\x03\x03";
    const ECDSA_WITH_SHA512: &[u8] = b"\x2a\x86\x48\xce\x3d\x04\x03\x04";
    let sign_with = |key: &Key, hash, algorithm| {
        let change = |jar: &mut Jar| {
            jar.pkcs7.hash = hash;
            jar.pkcs7.algorithm = Some(algorithm);
        };
        sign(change, &[key])
    };

    for (key, hash, algorithm) in [
        (&*RSA, None, RSA_WITH_SHA256),
        (&*RSA, Some(OID_SHA384), RSA_WITH_SHA384),
        (&*RSA, Some(OID_SHA512), RSA_WITH_SHA512),
        (&*P256, None, ECDSA_WITH_SHA256),
        (&*P384, None, ECDSA_WITH_SHA384),
        (&*P521, None, ECDSA_WITH_SHA512),
    ] {
        assert_signed_by(&sign_with(key, hash, algorithm), &[key]);
    }

    let contradiction = sign_with(&RSA, None, RSA_WITH_SHA512);
    assert_unsupported(&contradiction, "algorithm with another hash function");
    let dsa = sign_with(&RSA, None, b"\x2a\x86\x48\xce\x38\x04\x03");
    assert_unsupported(&dsa, "DSA");
    let md5 = Some(&b"\x2a\x86\x48\x86\xf7\x0d\x02\x05"[..]);
    let md5 = sign(|jar| jar.pkcs7.hash = md5, &[&RSA]);
    assert_unsupported(&md5, "MD5");
}

#[test]
fn unsigned_apk_is_refused() {
    let (zip, jar) = sample();
    assert_invalid(&zip.build(), "nothing");
    assert_invalid(&jar.sign(zip.clone(), &[]).build(), "only a manifest");

    let block = Pkcs7::default().sign(&RSA, b"");
    let without_file = jar.sign(zip.clone(), &[]);
    let without_file = without_file.stored("META-INF/CERT.RSA", &block);
    assert_invalid(&without_file.build(), "no signature file");
    let without_manifest = zip
        .stored("META-INF/CERT.SF", "")
        .stored("META-INF/CERT.RSA", &block);
    assert_invalid(&without_manifest.build(), "no manifest");
}

#[test]
fn zip64_apk_is_refused() {
    let (zip, jar) = sample();
    let apk = jar.sign(zip.zip64(), &[&RSA]).build();
    assert_unsupported(&apk, "ZIP64");
}

#[test]
fn every_file_must_be_the_signed_one() {
    let (zip, jar) = sample();
    for (name, content, what) in [
        ("classes2.dex", "new", "added file"),
        ("lib/x86/liba.so", "", "added empty file"),
        ("Meta-inf/file", "", "file outside of META-INF"),
    ] {
        let zip = zip.clone().stored(name, content);
        assert_invalid(&jar.sign(zip, &[&RSA]).build(), what);
    }
    let changed = Zip::new()
        .deflated("AndroidManifest.xml", manifest(None))
        .stored("classes.dex", "Code")
        .stored(LONG_NAME, "long")
        .stored("empty", "");
    assert_invalid(&jar.sign(changed, &[&RSA]).build(), "changed file");
    assert_invalid(&jar.sign(app(None), &[&RSA]).build(), "missing files");
    let unknown = |jar: &mut Jar| jar.manifest = jar.manifest.replace("SHA-256", "MD5");
    assert_invalid(&sign(unknown, &[&RSA]), "digests of an unknown kind");
}

#[test]
fn files_that_need_no_signature_are_ignored() {
    let (zip, mut jar) = sample();
    jar.manifest += "Name: META-INF/listed\r\n\r\nName: directory/\r\n\r\n";
    // Not a signature, because it is outside of META-INF
    for name in ["raw/file.SF", "raw/file.RSA"] {
        jar.manifest += &format!("Name: {name}\r\n{}\r\n", sha256_attribute("Digest", b"x"));
    }
    let zip = zip
        .stored("raw/file.SF", "x")
        .stored("raw/file.RSA", "x")
        .stored("directory/", "")
        .stored("other/", "")
        .stored("META-INF/listed", "x")
        .stored("META-INF/services/service", "x")
        .stored("META-INF/UNUSED.RSA", "x")
        // Android goes by the exact names.
        .stored("META-INF/cert.sf", "x")
        .stored("META-INF/cert.rsa", "x");

    assert_signed_by(&jar.sign(zip, &[&RSA]).build(), &[&RSA]);

    for gone in ["META-INF/gone", "gone/"] {
        let apk = sign(
            |jar| jar.manifest += &format!("Name: {gone}\r\n\r\n"),
            &[&RSA],
        );
        assert_invalid(&apk, gone);
    }
}

#[test]
fn signature_may_be_in_a_subdirectory() {
    let (zip, jar) = sample();
    let text = signature_file(&jar);
    let block = Pkcs7::default().sign(&P256, text.as_bytes());
    let zip = jar
        .sign(zip, &[&RSA])
        .stored("META-INF/sub/CERT.SF", text)
        .stored("META-INF/sub/CERT.EC", block);

    assert_signed_by(&zip.build(), &[&RSA, &P256]);
}

#[test]
fn text_may_have_any_line_breaks() {
    for line_break in ["\n", "\r"] {
        let (zip, mut jar) = sample();
        jar.manifest = jar.manifest.replace("\r\n", line_break) + line_break;

        assert_signed_by(&jar.sign(zip, &[&RSA]).build(), &[&RSA]);
    }
    let without_last_break = |text: String| text.trim_end().to_owned();
    let apk = sign(|jar| jar.signature_file = without_last_break, &[&RSA]);
    assert_signed_by(&apk, &[&RSA]);
}

#[test]
fn signature_file_must_be_about_the_manifest() {
    type Change = fn(String) -> String;
    let cases: [(Change, &str); 6] = [
        (|_| "Signature-Version: 1.0\r\n\r\n".into(), "no digest"),
        (
            |text| text.replacen("Digest-Manifest: ", "Digest-Manifest: x", 1),
            "digest",
        ),
        (
            |text| text.replace("Signature-Version", "Version"),
            "no version",
        ),
        (
            |text| sha256_attribute("Digest-Manifest-Main-Attributes", b"other") + &text,
            "digest of the main attributes",
        ),
        (
            |text| text.replace("Name: classes.dex", "Name: other.dex"),
            "file that isn't listed",
        ),
        // The strongest digest counts, even if a weaker one is right.
        (
            |text| format!("SHA-512-Digest-Manifest: x\r\n{text}"),
            "stronger digest",
        ),
    ];
    for (signature_file, what) in cases {
        let apk = sign(|jar| jar.signature_file = signature_file, &[&RSA]);
        assert_invalid(&apk, what);
    }

    let main = |text: String| {
        let digest = sha256_attribute(
            "Digest-Manifest-Main-Attributes",
            b"Manifest-Version: 1.0\r\n\r\n",
        );
        digest + &text
    };
    assert_signed_by(&sign(|jar| jar.signature_file = main, &[&RSA]), &[&RSA]);
}

#[test]
fn removed_newer_signature_is_noticed() {
    let cases: [fn(String) -> String; 4] = [
        |text| format!("X-Android-APK-Signed: 2\r\n{text}"),
        |text| format!("X-Android-APK-Signed: 3\r\n{text}"),
        |text| format!("x-android-apk-signed: 7, 2 ,x\r\n{text}"),
        |text| format!("X-Android-APK-Signed: 02\r\n{text}"),
    ];
    for signature_file in cases {
        let apk = sign(|jar| jar.signature_file = signature_file, &[&RSA]);
        assert_invalid(&apk, "newer signature");
    }

    let unknown = |text| format!("X-Android-APK-Signed: 20, , x\r\n{text}");
    let apk = sign(|jar| jar.signature_file = unknown, &[&RSA]);
    assert_signed_by(&apk, &[&RSA]);
}

#[test]
fn malformed_text_is_an_error() {
    let (_, jar) = sample();
    let entry = "Name: classes.dex\r\n\r\n";
    for (manifest, what) in [
        (format!(" x{}", jar.manifest), "continuation of nothing"),
        (format!("x\r\n{}", jar.manifest), "line without a value"),
        (jar.manifest.clone() + entry, "file listed twice"),
        (
            jar.manifest.clone() + "Digest: x\r\n\r\n",
            "section without a name",
        ),
    ] {
        assert_malformed(&sign(|jar| jar.manifest = manifest, &[&RSA]), what);
    }
    let signature_file = |text| format!("x\r\n{text}");
    let apk = sign(|jar| jar.signature_file = signature_file, &[&RSA]);
    assert_malformed(&apk, "signature file with a line without a value");

    // Together with the version
    let many = |count| "A: b\n".repeat(count) + &jar.manifest;
    verify_bytes(&sign(|jar| jar.manifest = many(999), &[&RSA])).unwrap();
    let too_many = sign(|jar| jar.manifest = many(1000), &[&RSA]);
    assert_malformed(&too_many, "too many attributes");

    let not_text = b"Manifest-Version: \xff\r\n\r\n";
    let signature_file = format!(
        "Signature-Version: 1.0\r\n{}",
        sha256_attribute("Digest-Manifest", not_text)
    );
    let zip = Zip::new()
        .stored("META-INF/MANIFEST.MF", not_text)
        .stored("META-INF/CERT.SF", &signature_file)
        .stored(
            "META-INF/CERT.RSA",
            Pkcs7::default().sign(&RSA, signature_file.as_bytes()),
        );
    assert_malformed(&zip.build(), "manifest that isn't valid UTF-8");
}

#[test]
fn signature_must_be_about_the_signature_file() {
    let (zip, jar) = sample();
    let other = Pkcs7::default().sign(&RSA, b"other");
    let with_attributes = Pkcs7 {
        signed_attributes: true,
        ..Pkcs7::default()
    };
    let other_with_attributes = with_attributes.sign(&RSA, b"other");
    for block in [other, other_with_attributes] {
        let zip = jar
            .sign(zip.clone(), &[])
            .stored("META-INF/CERT.SF", signature_file(&jar))
            .stored("META-INF/CERT.RSA", block);
        assert_invalid(&zip.build(), "signature of another file");
    }

    let other_type = |jar: &mut Jar| {
        jar.pkcs7 = with_attributes;
        jar.pkcs7.content_type = b"\x2a\x03";
    };
    assert_invalid(&sign(other_type, &[&RSA]), "other type of the content");
    let missing = sign(|jar| jar.pkcs7.serial = Some(77), &[&RSA]);
    assert_invalid(&missing, "certificate that isn't there");
    let missing = sign(|jar| jar.pkcs7.issuer = b"\x31\x00", &[&RSA]);
    assert_invalid(&missing, "certificate of another issuer");
    // The certificate with this number is there, but for the same key and another name.
    let wrong = sign(|jar| jar.pkcs7.serial = Some(99), &[&RSA]);
    assert_ne!(verify_bytes(&wrong).unwrap().current, [RSA.sha256()]);
}

#[test]
fn number_of_signers_is_limited() {
    let two = sign(|jar| jar.pkcs7.signers = 2, &[&RSA]);
    assert_unsupported(&two, "two signers in one file");
    let none = sign(|jar| jar.pkcs7.signers = 0, &[&RSA]);
    assert_malformed(&none, "no signer in the file");

    assert_invalid(&sign(|_| (), &[&*P256; 11]), "too many signers");
    verify_bytes(&sign(|_| (), &[&*P256; 10])).unwrap();
    // Android counts these too, although nothing is signed with them.
    let (zip, jar) = sample();
    let unused = (0..10).fold(jar.sign(zip, &[&P256]), |zip, number| {
        zip.stored(format!("META-INF/{number}.RSA"), "")
    });
    assert_invalid(&unused.build(), "too many files with signatures");
}

#[test]
fn damaged_pkcs7_is_never_accepted_for_another_signer() {
    let (zip, jar) = sample();
    let text = signature_file(&jar);
    let zip = jar.sign(zip, &[]).stored("META-INF/CERT.SF", &text);
    let verify = |block: &[u8]| {
        let zip = zip.clone().stored("META-INF/CERT.EC", block);
        verify_bytes(&zip.build())
    };
    for signed_attributes in [false, true] {
        let pkcs7 = Pkcs7 {
            signed_attributes,
            ..Pkcs7::default()
        };
        let block = pkcs7.sign(&P256, text.as_bytes());
        assert_eq!(verify(&block).unwrap().current, [P256.sha256()]);

        for len in 0..block.len() {
            assert!(verify(&block[..len]).is_err(), "{len}");
        }
        // Android ignores what else a certificate says, so a changed one counts as another one.
        let certificate = block
            .windows(P256.certificate.len())
            .position(|data| data == P256.certificate)
            .unwrap();
        let certificate = certificate..certificate + P256.certificate.len();
        // Everything after the signature's tag and length
        let signature = block.len() - 60;
        for position in 0..block.len() {
            for value in [0, 1, 0x30, 0x80, 0x83, 0xff] {
                let mut damaged = block.clone();
                if damaged[position] == value {
                    continue;
                }
                damaged[position] = value;
                if let Ok(signers) = verify(&damaged) {
                    let is_same = signers.current == [P256.sha256()];
                    assert_ne!(is_same, certificate.contains(&position), "{position}");
                    assert!(position < signature, "{position}");
                }
            }
        }
    }
}

#[test]
fn malformed_signed_attributes_are_errors() {
    let attributes = Pkcs7 {
        signed_attributes: true,
        ..Pkcs7::default()
    };
    let (zip, jar) = sample();
    let text = signature_file(&jar);
    let zip = jar.sign(zip, &[]).stored("META-INF/CERT.SF", &text);
    // The first two attributes have 75 bytes, and what follows them isn't needed.
    for len in (0..80).filter(|len| *len != 75) {
        let edit = |data: &mut Vec<u8>| data.truncate(len);
        let block = attributes.sign_edited(&P256, text.as_bytes(), edit);
        let zip = zip.clone().stored("META-INF/CERT.EC", block);
        assert!(verify_bytes(&zip.build()).is_err(), "{len}");
    }
    for position in 0..75 {
        for change in [1, 0x40, 0x7f] {
            let edit = |data: &mut Vec<u8>| data[position] ^= change;
            let block = attributes.sign_edited(&P256, text.as_bytes(), edit);
            let zip = zip.clone().stored("META-INF/CERT.EC", block);
            assert!(verify_bytes(&zip.build()).is_err(), "{position}");
        }
    }
}

/// Signs `classes.dex` with SHA-1, which aws-lc-rs can only verify. OpenSSL made the signatures with
/// throwaway keys.
#[test]
fn old_signatures_with_sha1_are_verified() {
    const RSA_1024: (&str, &str) = (
        "MIIC0wYJKoZIhvcNAQcCoIICxDCCAsACAQExCTAHBgUrDgMCGjALBgkqhkiG9w0BBwGgggHXMIIB0zCCATygAwIBAgIUbNlnR9k0SmZqhPI/390AbSlNC6cwDQYJKoZIhvcNAQELBQAwDDEKMAgGA1UEAwwBYTAeFw0yNjEyMjUxNTAyNTZaFw0yNjEyMjYxNTAyNTZaMAwxCjAIBgNVBAMMAWEwgZ8wDQYJKoZIhvcNAQEBBQADgY0AMIGJAoGBAMJLw0ZRAvWKQrpkn87WlslZ4B5GYC4Ec6uRuNGjA/EohNvbv7EvhUZcD0uRbAlGx9g2iO8V6bkSfPHmZFf2UxQmPL5CeQdPuq+lBG2D7+88mgw34KGslSAaCSQblz1ZefaNK1/rwCt9eTialF2S+8NEduQRf5ON3jPGWrgLqsNHAgMBAAGjMjAwMB0GA1UdDgQWBBTzmYnl9ac7BeMXExqhX7hMW2gX3TAPBgNVHRMBAf8EBTADAQH/MA0GCSqGSIb3DQEBCwUAA4GBABACpr1QuiRxkaHd5L5hRjIMWWDG4LQoO641AMF8eojDeQ7A2sfVCCekeihOtoABWRxR1vFg6UyQ0RiUHokxuyfDnTHS9khY0a7I8+jMsvUNgFIaNEL8bCcWHtHXUBdPVU7Kt0kHcyh34U2xUlyPGDRrY5xrJnieVpWdEpgi5UGAMYHHMIHEAgEBMCQwDDEKMAgGA1UEAwwBYQIUbNlnR9k0SmZqhPI/390AbSlNC6cwBwYFKw4DAhowDQYJKoZIhvcNAQEBBQAEgYAevo2ImjDYvR4CZcJOV8oTtG4mxh/zuJ8BARtQJXdh8TP94hAPyHMWsmo4QOPq+SqDn/LkuH/Qq9WJ0mTuf9OJC04yLc0Y+Mw/2yxC8xE/hl7D0dwzn97MbrYaYIaSZCe9MEvS1WCBdMz+NWc8FbdPdiEx0Qw3klWpgFD6H1KnKw==",
        "1021dd59f79767987de7b3a95cceb10eed2d8b910d2e4972f343f7cc413c26dc",
    );
    const P256: (&str, &str) = (
        "MIICDgYJKoZIhvcNAQcCoIIB/zCCAfsCAQExCTAHBgUrDgMCGjALBgkqhkiG9w0BBwGgggFPMIIBSzCB8qADAgECAhRXRlTPJoiTAv898h3N3KAnUslozjAKBggqhkjOPQQDAjAMMQowCAYDVQQDDAFiMB4XDTI2MTIyNTE1MDI1NloXDTI2MTIyNjE1MDI1NlowDDEKMAgGA1UEAwwBYjBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABNnrsmwoAAvkmnXXChkgqQVcHB1ygx+1QQ4DMFwaZtajiU/EV9R8bHwkjhUaDe7MOH5hCCrTnmbp2BLcjpIzjyejMjAwMB0GA1UdDgQWBBSX1wlPBTaACqyWGmm3SRVgR8EcvjAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIH8wRWDnHnlcCqUPhJVsxwmUynpS8Gr0c+8WmMWTebG+AiEAi00hMN3tbfTkAyLaaqRft+kMYpwtImrje7tNzU2wJKgxgYowgYcCAQEwJDAMMQowCAYDVQQDDAFiAhRXRlTPJoiTAv898h3N3KAnUslozjAHBgUrDgMCGjAJBgcqhkjOPQQBBEgwRgIhAORCLbDzorV2qGYUu/GYaDqINtFST/po/kwXTU1XLGOPAiEAy3rCaAvkWY+t5iseuN5uIEUMfDAwScoU/4JEBzi3JPY=",
        "17917fa8cd628f9d598177a31cc3620b6c4dafbef52f53a7bb03bba828e103d6",
    );
    const RSA_ENCRYPTION: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01\x05\x00\x04";
    let verify = |block: &[u8], code: &str| {
        let manifest = "Manifest-Version: 1.0\r\n\r\nName: classes.dex\r\n\
                        SHA1-Digest: 5vsGIQ+vwC/XR53b7S0ELMOlFV4=\r\n\r\n";
        let signature_file = "Signature-Version: 1.0\r\n\
                              SHA1-Digest-Manifest: Yp5OxCj36/U2hB676p8cL/jCqLs=\r\n\r\n\
                              Name: classes.dex\r\n\
                              SHA1-Digest: 5vsGIQ+vwC/XR53b7S0ELMOlFV4=\r\n\r\n";
        let zip = Zip::new()
            .stored("classes.dex", code)
            .stored("META-INF/MANIFEST.MF", manifest)
            .stored("META-INF/CERT.SF", signature_file)
            .stored("META-INF/CERT.RSA", block);
        verify_bytes(&zip.build())
    };
    for (block, certificate) in [RSA_1024, P256] {
        let block = BASE64_STANDARD.decode(block).unwrap();
        let certificate: Checksum = format!("sha256:{certificate}").parse().unwrap();
        assert_eq!(verify(&block, "code").unwrap().current, [certificate]);
        let result = verify(&block, "Code");
        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{result:?}"
        );
    }

    // Some tools name the hash function in the algorithm too: sha1WithRSAEncryption.
    let mut block = BASE64_STANDARD.decode(RSA_1024.0).unwrap();
    let algorithm = block
        .windows(RSA_ENCRYPTION.len())
        .rposition(|data| data == RSA_ENCRYPTION)
        .unwrap();
    block[algorithm + 8] = 5;
    verify(&block, "code").unwrap();
}
