use std::collections::HashSet;

use crate::Error;
use crate::archive::{PackageInfo, inspect};
use crate::resolver::SignerPin;
use crate::tests::apk::{
    Apk, Key, P256, P384, P521, PROOF_OF_ROTATION, RSA, SchemeSigner, V2, V3,
    proof_with_capabilities,
};

/// Writes an APK to a file.
fn file(apk: &Apk) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), apk.build()).unwrap();
    file
}

fn pin(keys: &[&Key]) -> SignerPin {
    SignerPin::new(keys.iter().map(|key| key.sha256().to_string())).unwrap()
}

#[test]
fn certificates_are_read_the_way_other_tools_print_them() {
    let expected = pin(&[&P256]);
    let text = P256.sha256().to_string();
    let digits = text.strip_prefix("sha256:").unwrap();
    let pairs: Vec<_> = digits
        .as_bytes()
        .chunks(2)
        .map(|pair| str::from_utf8(pair).unwrap().to_uppercase())
        .collect();

    for text in [digits.to_owned(), pairs.join(":"), pairs.join(" ")] {
        assert_eq!(SignerPin::new([format!(" {text}\n")]).unwrap(), expected);
    }
}

#[test]
fn malformed_pin_is_an_error() {
    let digits = "ab".repeat(32);
    let sha1 = format!("sha1:{}", "ab".repeat(20));
    for certificates in [
        vec![],
        vec![""],
        vec!["ab"],
        vec![sha1.as_str()],
        vec![digits.as_str(), "x"],
    ] {
        let result = SignerPin::new(&certificates);
        assert!(
            matches!(result, Err(Error::InvalidConfig(_))),
            "{certificates:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn signers_must_be_exactly_the_pinned_ones() {
    let both = vec![
        SchemeSigner::v2(&P256, 0x0201),
        SchemeSigner::v2(&RSA, 0x0103),
    ];
    let both = Apk {
        signatures: vec![(V2, both)],
        ..Apk::default()
    };
    let one = inspect(file(&Apk::default()).path()).await.unwrap();
    let two = inspect(file(&both).path()).await.unwrap();

    pin(&[&P256]).check(&one).unwrap();
    pin(&[&RSA, &P256]).check(&two).unwrap();
    for (pin, package) in [
        (pin(&[&RSA]), &one),
        (pin(&[&P256, &RSA]), &one),
        (pin(&[&P256]), &two),
        (pin(&[&P256, &RSA, &P384]), &two),
    ] {
        let result = pin.check(package);
        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{result:?}"
        );
    }
}

#[test]
fn order_of_the_signers_does_not_matter() {
    let pins = HashSet::from([pin(&[&P256, &RSA]), pin(&[&RSA, &P256, &RSA])]);

    assert_eq!(pins.len(), 1);
    assert!(!pins.contains(&pin(&[&P256])));
}

#[tokio::test]
async fn replaced_signer_matches_only_alone() {
    let current = inspect(file(&Apk::default()).path()).await.unwrap();
    let package = PackageInfo {
        past_signers: vec![RSA.sha256(), P384.sha256()],
        ..current
    };

    for key in [&*RSA, &*P384, &*P256] {
        pin(&[key]).check(&package).unwrap();
    }
    for keys in [&[&*RSA, &*P384][..], &[&*RSA, &*P256], &[&*P521]] {
        pin(keys).check(&package).unwrap_err();
    }
}

#[tokio::test]
async fn signers_can_come_from_a_file() {
    let apk = file(&Apk::default());

    let from_file = SignerPin::of_file(apk.path()).await.unwrap();

    assert_eq!(from_file, pin(&[&P256]));
}

#[tokio::test]
async fn file_with_an_invalid_signature_pins_nothing() {
    let unsigned = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(unsigned.path(), Apk::default().zip().build()).unwrap();

    let result = SignerPin::of_file(unsigned.path()).await;

    assert!(
        matches!(result, Err(Error::SignatureMismatch(_))),
        "{result:?}"
    );
}

/// Signed by P-256, which replaced RSA.
fn rotated(capabilities: u32) -> Apk {
    let proof = proof_with_capabilities(&[(&RSA, 0x0103), (&P256, 0x0201)], capabilities);
    let signer = SchemeSigner::v3(&P256, 0x0201).with_attribute(PROOF_OF_ROTATION, proof);
    Apk {
        signatures: vec![(V3, vec![signer])],
        ..Apk::default()
    }
}

#[tokio::test]
async fn replaced_signer_counts_only_if_the_package_may_update_it() {
    for (capabilities, is_accepted) in [(0x17, true), (1, true), (0x16, false), (0, false)] {
        let package = inspect(file(&rotated(capabilities)).path()).await.unwrap();
        let result = pin(&[&RSA]).check(&package);
        assert_eq!(result.is_ok(), is_accepted, "{capabilities:#x}: {result:?}");
        pin(&[&P256]).check(&package).unwrap();
    }
}

#[tokio::test]
async fn replaced_signers_of_a_file_are_not_pinned() {
    let apk = file(&rotated(0x17));

    let from_file = SignerPin::of_file(apk.path()).await.unwrap();

    assert_eq!(from_file, pin(&[&P256]));
}
