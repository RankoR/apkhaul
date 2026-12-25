use std::collections::BTreeMap;

use serde::Deserialize;

use super::parse;
use crate::Error;
use crate::model::{Abi, Checksum, PackageId};

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Apk,
    Xapk,
}

#[derive(Debug, Deserialize)]
struct File {
    kind: Kind,
    size: u64,
}

fn message(json: &str) -> String {
    match parse::<File>("answer", json.as_bytes()) {
        Err(Error::Parse(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[test]
fn valid_json_is_read() {
    let file: File = parse("answer", br#"{"kind": "xapk", "size": 7, "new": []}"#).unwrap();

    assert_eq!((file.kind, file.size), (Kind::Xapk, 7));
}

#[test]
fn error_says_where_and_what_was_expected() {
    for (json, expected) in [
        ("{", "EOF while parsing an object at line 1 column 1"),
        ("<html>", "expected value at line 1 column 1"),
        (
            r#"{"kind": "apk"}"#,
            "missing field `size` at line 1 column 15",
        ),
        (
            "{\"kind\": \"apk\",\n\"size\": -1}",
            "expected u64 at line 2 column 10",
        ),
    ] {
        assert_eq!(message(json), format!("malformed answer: {expected}"));
    }
}

#[test]
fn error_does_not_repeat_the_value() {
    let secret = "https://example.com/hunter2, expected hunter2 at line 1 column 1";
    for json in [
        format!(r#"{{"kind": "apk", "size": "{secret}"}}"#),
        format!(r#"{{"kind": "{secret}", "size": 7}}"#),
        format!(r#""{secret}""#),
    ] {
        let message = message(&json);
        assert!(!message.contains("hunter2"), "{message}");
        assert!(message.contains("expected"), "{message}");
    }
}

/// These repeat the value in their own errors.
#[derive(Debug, Deserialize)]
#[expect(dead_code, reason = "only the errors matter")]
enum Own {
    Package(PackageId),
    Checksum(Checksum),
    Abi(Abi),
}

#[test]
fn error_of_our_own_types_does_not_repeat_the_value() {
    for json in [
        r#"[{"Package": "hunter2"}]"#,
        r#"[{"Checksum": "hunter2"}]"#,
        r#"[{"Checksum": "hunter2:00"}]"#,
        r#"[{"Checksum": "md5:hunter2"}]"#,
        r#"[{"Abi": "hunter2"}]"#,
    ] {
        let Err(Error::Parse(message)) = parse::<Vec<Own>>("answer", json.as_bytes()) else {
            panic!("{json}");
        };
        assert!(
            message.starts_with("malformed answer: invalid value at line 1 column "),
            "{message}"
        );
    }

    // serde_json doesn't know the position of an error about the whole text.
    let error = parse::<PackageId>("answer", br#""hunter2""#).unwrap_err();
    assert_eq!(error.to_string(), "malformed answer: invalid value");
}

#[test]
fn error_about_a_key_says_what_was_expected() {
    let error = parse::<BTreeMap<u64, u64>>("answer", br#"{"a": 1}"#).unwrap_err();

    assert_eq!(
        error.to_string(),
        "malformed answer: invalid value: expected key to be a number in quotes at line 1 column 2"
    );
}
