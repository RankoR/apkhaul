use std::sync::Arc;

use crate::Error;
use crate::archive::read_signed_jar;
use crate::tests::apk::{Jar, Key, P256, RSA};
use crate::tests::zip::Zip;

fn read(jar: Vec<u8>, max_len: u64) -> Result<Vec<u8>, Error> {
    read_signed_jar(
        "test.jar",
        Arc::new(jar),
        P256.sha256(),
        "index.json",
        max_len,
    )
}

/// A JAR with two files of 1,000 bytes each.
fn jar(keys: &[&Key]) -> Vec<u8> {
    let content = [b'x'; 1000];
    let zip = Zip::new()
        .deflated("index.json", content)
        .stored("other", content);
    Jar::new(&[("index.json", &content), ("other", &content)])
        .sign(zip, keys)
        .build()
}

#[test]
fn only_the_expected_key_may_sign() {
    assert_eq!(read(jar(&[&P256]), 10_000).unwrap(), [b'x'; 1000]);

    for keys in [&[&*RSA][..], &[&*P256, &*RSA]] {
        let error = read(jar(keys), 10_000).unwrap_err();
        assert!(
            matches!(&error, Error::SignatureMismatch(message)
                if message.contains(&RSA.sha256().to_string())),
            "{error:?}"
        );
    }
}

#[test]
fn limit_is_for_all_files_together() {
    let error = read(jar(&[&P256]), 1500).unwrap_err();
    assert!(
        matches!(&error, Error::Unsupported(message) if message.contains("test.jar")),
        "{error:?}"
    );
}

#[test]
fn missing_file_and_truncated_jar_are_malformed() {
    let zip = Zip::new().stored("other", "");
    let without = Jar::new(&[("other", b"")]).sign(zip, &[&P256]).build();
    let error = read(without, 10_000).unwrap_err();
    assert!(
        matches!(&error, Error::Parse(message) if message.contains("\"index.json\"")),
        "{error:?}"
    );

    let jar = jar(&[&P256]);
    for len in 0..jar.len() {
        let error = read(jar[..len].to_vec(), 10_000).unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{len}: {error:?}");
    }
}
