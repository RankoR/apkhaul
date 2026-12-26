//! `apkhaul versions`

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;
use serde_json::json;

#[cfg(test)]
mod common;

use common::apk::{Apk, Value};
use common::repo::{Reply, Server, Setup, files, repository};

const APP: &str = "org.example.app";

fn old() -> Apk {
    Apk {
        version_code: 3,
        version_name: Some(Value::Text("1.0-beta")),
        abis: &["arm64-v8a", "x86"],
        ..Apk::default()
    }
}

fn two_stores() -> Setup {
    let servers = [files(&[Apk::default(), old()]), files(&[old()])];
    Setup::new(servers.map(repository).into())
}

#[test]
fn the_versions_of_all_stores_are_listed() {
    let run = two_stores().run(&["versions", APP]);

    assert_eq!(
        run.stdout,
        "org.example.app: 3 versions\n  \
           first   verified_official  7  universal       1.2\n  \
           first   verified_official  3  arm64-v8a, x86  1.0-beta\n  \
           second  verified_official  3  arm64-v8a, x86  1.0-beta\n"
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn the_document_has_the_versions() {
    let run = two_stores().run(&["versions", APP, "--sources", "second", "--format", "json"]);

    assert_eq!(
        run.json(),
        json!({"packages": [{
            "request": APP,
            "status": "ok",
            "versions": [{
                "source": "second",
                "version_name": "1.0-beta",
                "version_code": 3,
                "abis": ["arm64-v8a", "x86"],
                "trust_level": "verified_official",
            }],
            "passed_over": [],
        }]})
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn only_what_matches_is_listed() {
    let setup = two_stores();

    let one = setup.run(&["versions", "org.example.app@1.2"]);
    let arm = setup.run(&["versions", APP, "--abi", "armeabi-v7a,armeabi"]);
    let none = setup.run(&["versions", "org.example.app@code:9"]);

    assert_eq!(one.stdout.lines().count(), 2, "{one:?}");
    assert!(one.stdout.starts_with("org.example.app@1.2: 1 version\n"));
    // The build without native code fits everywhere.
    assert!(arm.stdout.starts_with("org.example.app: 1 version\n"));
    assert_eq!(none.stdout, "");
    assert_eq!(
        none.stderr,
        "error: org.example.app@code:9: no store is known to have it: \
         first (version not found), second (version not found)\n"
    );
    assert_eq!(none.code, Some(3));
}

#[test]
fn a_broken_store_is_only_a_warning_if_another_one_answers() {
    let broken = Server::start(|_| Reply::challenge());
    let setup = Setup::new(vec![broken, repository(files(&[old()]))]);

    let both = setup.run(&["versions", APP, "--quiet", "--format", "json"]);
    let one = setup.run(&["versions", APP, "--sources", "first"]);

    assert_eq!(both.code, Some(0), "{both:?}");
    let package = &both.json()["packages"][0];
    assert_eq!(package["versions"].as_array().unwrap().len(), 1);
    assert_eq!(package["passed_over"][0]["source"], "first");
    assert!(
        both.stderr
            .starts_with("warning: a store failed source=\"first\" "),
        "{both:?}"
    );
    assert_eq!(one.code, Some(1), "{one:?}");
    assert_eq!(one.stdout, "");
}

#[test]
fn a_missing_package_is_a_failure() {
    let setup = two_stores();

    let one = setup.run(&["versions", "org.example.unknown"]);
    let two = setup.run(&["versions", "org.example.unknown", APP]);

    assert_eq!(one.code, Some(3), "{one:?}");
    assert_eq!(two.code, Some(2), "{two:?}");
}

#[test]
fn a_mistake_is_not_blamed_on_a_package() {
    let setup = two_stores();

    let run = setup.run(&["versions", APP, "--region", "Germany", "--format", "json"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(run.json()["error"]["kind"], "usage");
    assert!(
        setup
            .servers
            .iter()
            .all(|server| server.requests().is_empty())
    );
}
