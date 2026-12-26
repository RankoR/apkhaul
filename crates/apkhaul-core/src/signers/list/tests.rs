use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::{HEADER_LEN, MAX_LEN, NAME_LEN, SIGNATURE_LEN, SignerList, YEAR_10000};
use crate::model::Checksum;
use crate::signers::{SignerLookup, SignerSource};
use crate::tests::signer_list::{list, public_key, sign, unsigned};
use crate::{Error, Result};

const ONE: Checksum = Checksum::Sha256([1; 32]);
const TWO: Checksum = Checksum::Sha256([2; 32]);
const APPS: [(&str, Checksum); 4] = [
    ("org.example.app", ONE),
    ("org.example.other", TWO),
    ("org.example.several", TWO),
    ("org.example.several", ONE),
];

fn parse(content: Vec<u8>) -> Result<SignerList> {
    SignerList::parse(content, public_key())
}

/// Changes the list and signs the result.
fn changed(change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut content = unsigned(5, &APPS);
    change(&mut content);
    sign(content)
}

async fn open(dir: &Path) -> Result<Option<SignerList>> {
    SignerList::open_signed_with(public_key(), dir).await
}

#[tokio::test]
async fn finds_the_signers_of_each_app() {
    let dir = tempfile::tempdir().unwrap();
    assert!(open(dir.path()).await.unwrap().is_none());
    fs::write(SignerList::path_in(dir.path()), list(5, &APPS)).unwrap();

    let list = open(dir.path()).await.unwrap().unwrap();

    assert_eq!(list.source(), SignerSource::LocalList);
    assert_eq!(list.built(), UNIX_EPOCH + Duration::from_secs(5));
    for (app, signers) in [
        ("org.example.app", vec![ONE]),
        ("org.example.other", vec![TWO]),
        ("org.example.several", vec![ONE, TWO]),
    ] {
        assert_eq!(list.signers(&app.parse().unwrap()).await.unwrap(), signers);
    }
    for app in ["org.example.App", "org.example", "org.example.missing"] {
        let error = list.signers(&app.parse().unwrap()).await.unwrap_err();
        assert!(matches!(error, Error::NotFound(id) if id.as_str() == app));
    }
}

#[tokio::test]
async fn list_can_be_empty() {
    let list = parse(list(5, &[])).unwrap();

    let error = list.signers(&"org.example.app".parse().unwrap()).await;
    assert!(matches!(error, Err(Error::NotFound(_))));
}

#[test]
fn every_change_makes_the_signature_invalid() {
    let content = list(5, &APPS);
    for at in 0..content.len() {
        let mut damaged = content.clone();
        damaged[at] ^= 1;
        let error = parse(damaged).unwrap_err();
        assert!(
            matches!(error, Error::SignatureMismatch(_)),
            "{at}: {error}"
        );
    }
    for len in 0..content.len() {
        let error = parse(content[..len].to_vec()).unwrap_err();
        let is_right = match error {
            Error::Parse(_) => len < SIGNATURE_LEN,
            Error::SignatureMismatch(_) => len >= SIGNATURE_LEN,
            _ => false,
        };
        assert!(is_right, "{len}: {error}");
    }
    let longer = [&content[..], b"\0"].concat();
    assert!(matches!(parse(longer), Err(Error::SignatureMismatch(_))));
}

#[test]
fn only_the_publisher_can_sign_a_list() {
    let error = SignerList::parse(list(5, &APPS), super::PUBLIC_KEY).unwrap_err();
    assert!(matches!(error, Error::SignatureMismatch(_)), "{error}");
}

#[test]
fn signed_list_with_a_wrong_format_is_refused() {
    let count_of = |count: u32| changed(|list| list[12..16].copy_from_slice(&count.to_be_bytes()));
    let built_in = |time: u64| changed(|list| list[16..24].copy_from_slice(&time.to_be_bytes()));
    assert!(parse(built_in(YEAR_10000 - 1)).is_ok());
    let move_first_to_end = |list: &mut Vec<u8>| {
        let names = &mut list[HEADER_LEN..HEADER_LEN + APPS.len() * NAME_LEN];
        names.rotate_left(NAME_LEN);
    };
    for (content, message) in [
        (sign(Vec::new()), "too short"),
        (changed(|list| list.truncate(HEADER_LEN - 1)), "too short"),
        (changed(|list| list[0] = b'a'), "isn't one"),
        (changed(|list| list[11] = 2), "can't read"),
        (changed(|list| list[8] = 1), "can't read"),
        (changed(|list| list[16] = 0xff), "impossible date"),
        (built_in(YEAR_10000), "impossible date"),
        (count_of(3), "another length"),
        (count_of(5), "another length"),
        (count_of(u32::MAX), "another length"),
        (changed(|list| list.push(0)), "another length"),
        (changed(|list| list.truncate(HEADER_LEN)), "another length"),
        (changed(move_first_to_end), "isn't sorted"),
    ] {
        let error = parse(content).unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(error.to_string().contains(message), "{error}: {message}");
    }
}

#[tokio::test]
async fn error_about_a_local_list_has_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = SignerList::path_in(dir.path());
    let mut damaged = list(5, &APPS);
    damaged[HEADER_LEN] ^= 1;
    for (content, kind) in [
        (damaged, "signature_mismatch"),
        (changed(|list| list[11] = 2), "parse"),
        (Vec::new(), "parse"),
    ] {
        fs::write(&path, content).unwrap();
        let error = open(dir.path()).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(
            error.to_string().contains(path.to_str().unwrap()),
            "{error}"
        );
    }

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let error = open(dir.path()).await.unwrap_err();
    assert!(matches!(error, Error::Io { .. }), "{error:?}");
}

#[tokio::test]
async fn local_list_that_is_too_long_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = fs::File::create(SignerList::path_in(dir.path())).unwrap();
    file.set_len(MAX_LEN + 1).unwrap();

    let error = open(dir.path()).await.unwrap_err();

    assert!(error.to_string().contains("too long"), "{error}");
}
