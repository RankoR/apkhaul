//! What must not pass as the index of a repository.

use serde_json::{Value, json};

use super::{Files, Repo, app, latest, sample, sha256, signed, version};
use crate::Error;
use crate::tests::apk::{Key, P256, P384};
use crate::tests::zip::Zip;

async fn error(files: Files) -> Error {
    let repo = Repo::start(files).await;
    latest(&repo.store(None)).await.unwrap_err()
}

fn assert_mismatch(error: &Error, expected: &str) {
    assert!(
        matches!(error, Error::SignatureMismatch(message) if message.contains(expected)),
        "{error:?}"
    );
}

/// The entry of the sample repository.
fn entry() -> Value {
    let index = &Files::v2(1, &sample()).0[1].1;
    json!({"timestamp": 1, "index": {
        "name": "/index-v2.json", "sha256": sha256(index), "size": index.len(),
    }})
}

fn index_v1() -> Value {
    json!({"repo": {"timestamp": 1}, "apps": [], "packages": {"org.example.app": [{
        "apkName": "a.apk", "hash": "00".repeat(32), "hashType": "sha256", "size": 1,
        "versionCode": 22,
    }]}})
}

fn with_entry(entry: &Value, keys: &[&Key]) -> Files {
    Files::v2(1, &sample()).with("entry.jar", signed("entry.json", entry, keys))
}

fn with_v1(index: &Value, keys: &[&Key]) -> Files {
    Files::default().with("index-v1.jar", signed("index-v1.json", index, keys))
}

#[tokio::test]
async fn only_the_key_of_the_repository_counts() {
    // The same files are fine with the right key.
    for files in [
        with_entry(&entry(), &[&P256]),
        with_v1(&index_v1(), &[&P256]),
    ] {
        let repo = Repo::start(files).await;
        latest(&repo.store(None)).await.unwrap();
    }

    for keys in [&[&*P384][..], &[&*P256, &*P384]] {
        for (files, name) in [
            (with_entry(&entry(), keys), "entry.jar is signed by"),
            (with_v1(&index_v1(), keys), "index-v1.jar is signed by"),
        ] {
            let error = error(files).await;
            assert_mismatch(&error, name);
            assert_mismatch(&error, &P384.sha256().to_string());
        }
    }
}

#[tokio::test]
async fn unsigned_or_changed_jar_is_rejected() {
    let entry = entry().to_string();
    let unsigned = Zip::new().deflated("entry.json", &entry).build();
    let files = Files::v2(1, &sample());
    assert_mismatch(
        &error(files.clone().with("entry.jar", unsigned)).await,
        "isn't signed",
    );

    // Another file with a valid signature of something else
    let other = signed("other.json", &json!({}), &[&P256]);
    let error_of = error(files.clone().with("entry.jar", other)).await;
    assert!(matches!(error_of, Error::Parse(_)), "{error_of:?}");

    // The digest in the manifest belongs to the original.
    let jar = crate::tests::apk::Jar::new(&[("entry.json", entry.as_bytes())]);
    let zip = Zip::new().deflated(
        "entry.json",
        entry.replace("\"timestamp\":1", "\"timestamp\":9"),
    );
    let changed = jar.sign(zip, &[&P256]).build();
    assert_mismatch(
        &error(files.with("entry.jar", changed)).await,
        "was changed after",
    );
}

#[tokio::test]
async fn index_has_to_be_the_one_in_the_entry() {
    let files = Files::v2(1, &sample());
    let index = files.0[1].1.clone();

    let mut other = index.clone();
    let end = other.len() - 1;
    other[end] = b' ';
    let wrong = error(files.clone().with("index-v2.json", other)).await;
    assert!(matches!(wrong, Error::ChecksumMismatch { .. }), "{wrong:?}");

    let short = error(files.clone().with("index-v2.json", index[..end].to_vec())).await;
    assert!(
        matches!(short, Error::SizeMismatch { expected, actual } if expected == actual + 1),
        "{short:?}"
    );

    let long = [&index[..], b" "].concat();
    let long = error(files.clone().with("index-v2.json", long)).await;
    assert!(
        matches!(
            long,
            Error::Http {
                status: Some(200),
                ..
            }
        ),
        "{long:?}"
    );

    let missing = Files(files.0[..1].to_vec());
    let missing = error(missing).await;
    assert!(
        matches!(
            missing,
            Error::Http {
                status: Some(404),
                ..
            }
        ),
        "{missing:?}"
    );
}

#[tokio::test]
async fn index_of_an_absurd_size_is_not_requested() {
    let mut entry = entry();
    entry["index"]["size"] = json!(u64::MAX);
    let repo = Repo::start(with_entry(&entry, &[&P256])).await;
    let error = latest(&repo.store(None)).await.unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    assert_eq!(repo.requested(), ["entry.jar"]);
}

#[tokio::test]
async fn malformed_content_is_a_parse_error() {
    let mut bad_checksum = version(1, "1", json!([]));
    bad_checksum["file"]["sha256"] = json!("00");
    let mut no_checksum = version(1, "1", json!([]));
    no_checksum["file"]
        .as_object_mut()
        .unwrap()
        .remove("sha256");
    let mut no_code = version(1, "1", json!([]));
    no_code["manifest"]
        .as_object_mut()
        .unwrap()
        .remove("versionCode");
    for version in [bad_checksum, no_checksum, no_code] {
        let error = error(Files::v2(1, &super::package(&[version]))).await;
        assert!(
            matches!(&error, Error::Parse(message) if message.starts_with("malformed index-v2.json")),
            "{error:?}"
        );
    }

    let error_of = error(with_entry(&json!({"timestamp": 1}), &[&P256])).await;
    assert!(matches!(error_of, Error::Parse(_)), "{error_of:?}");

    let mut index = index_v1();
    index["packages"][app().as_str()][0]["hash"] = json!("xyz");
    let error_of = error(with_v1(&index, &[&P256])).await;
    assert!(matches!(error_of, Error::Parse(_)), "{error_of:?}");
}

#[tokio::test]
async fn weak_checksums_are_refused() {
    let mut index = index_v1();
    index["packages"][app().as_str()][0]["hashType"] = json!("md5");
    let error = error(with_v1(&index, &[&P256])).await;
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
}
