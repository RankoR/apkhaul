//! Which store delivers, and what is reported about the others.

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::{Setup, http_error, not_found, package, release, request, sha256, variant};
use crate::Error;
use crate::error::describe;
use crate::model::{Abi, ArtifactKind, Checksum, ResolveQuery, TrustLevel, VersionQuery};
use crate::resolver::{
    Cause, Event, EventCallback, Failure, MAX_FILES, Outcome, PackageRequest, PassedOver, Resolver,
    ResolverError,
};
use crate::tests::apk::{Apk, P256};
use crate::tests::log::Log;
use crate::tests::server::Reply;

const UNTRUSTED: TrustLevel = TrustLevel::ThirdPartyUntrusted;

fn version_not_found() -> Error {
    Error::VersionNotFound {
        package: package(),
        version: VersionQuery::Latest,
    }
}

fn outcomes(error: &ResolverError) -> Vec<(&str, Outcome)> {
    let passed_over = error.passed_over.iter();
    passed_over
        .map(|it| (it.source.as_str(), it.outcome))
        .collect()
}

#[tokio::test]
async fn first_store_that_has_the_release_delivers() {
    let mut setup = Setup::new().await;
    setup.store("first", |_| Err(not_found()));
    setup.offer_app("second");
    setup.offer_app("third");

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    assert_eq!(setup.asked(), ["first", "second"]);
    assert_eq!(setup.tree(), ["second/second.apk"]);
}

#[tokio::test]
async fn report_describes_every_file() {
    let mut setup = Setup::new().await;
    let base = Apk::default();
    let split = Apk {
        abis: &["arm64-v8a"],
        ..Apk::split("config.arm64_v8a")
    };
    let obb = setup.file(ArtifactKind::Obb, "main.obb", "obb");
    let files = vec![
        setup.base("base.apk", &base),
        setup.split("split.apk", &split),
        obb,
    ];
    setup.store("first", |_| Err(not_found()));
    setup.offer("second", files);

    let report = setup.download(&request()).await.unwrap();

    let path = |name: &str| setup.path("second").join(name);
    let signer = P256.sha256();
    let package = |split: Option<&str>, name: Option<&str>, abi: &str| {
        json!({
            "package_id": "org.example.app",
            "version_code": 7,
            "version_name": name,
            "split": split,
            "abis": [abi],
            "signers": [signer],
            "past_signers": [],
        })
    };
    let file = |name: &str, kind: &str, signature: &str, package: serde_json::Value| {
        let content = std::fs::read(path(name)).unwrap();
        json!({
            "path": path(name),
            "kind": kind,
            "size": content.len(),
            "sha256": sha256(&content),
            "signature": signature,
            "package": package,
        })
    };
    let split = Some("config.arm64_v8a");
    let expected = json!({
        "source": "second",
        "package_id": "org.example.app",
        "version_name": "1.2",
        "trust_level": "official_store",
        "signer_check": { "status": "off" },
        "variants": [{
            "package": package(None, Some("1.2"), "arm64-v8a"),
            "files": [
                file("base.apk", "apk", "file", package(None, Some("1.2"), "universal")),
                file("split.apk", "split_apk", "file", package(split, None, "arm64-v8a")),
                file("main.obb", "obb", "nothing", json!(null)),
            ],
        }],
        "passed_over": [{
            "source": "first",
            "outcome": "unavailable",
            "error": { "kind": "not_found", "message": "package org.example.app not found" },
        }],
    });
    assert_eq!(serde_json::to_value(report).unwrap(), expected);
}

/// Not a part of a download, because macOS doesn't accept such names.
#[cfg(unix)]
#[tokio::test]
async fn path_that_is_not_unicode_does_not_spoil_the_json() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    let mut setup = Setup::new().await;
    setup.offer_app("store");
    let mut report = setup.download(&request()).await.unwrap();
    let path = PathBuf::from(OsString::from_vec(b"/a/\xff.apk".to_vec()));
    report.variants[0].files[0].path.clone_from(&path);
    report.passed_over.push(PassedOver {
        source: "other".into(),
        outcome: Outcome::Failed,
        error: Error::AlreadyExists(path),
    });

    let json = serde_json::to_value(report).unwrap();

    assert_eq!(json["variants"][0]["files"][0]["path"], "/a/\u{fffd}.apk");
    let message = json["passed_over"][0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("/a/\u{fffd}.apk"), "{message}");
}

type MakeError = fn() -> Error;

/// Every error of a store, and what it means. `None` ends the search.
fn errors() -> Vec<(MakeError, Option<Outcome>)> {
    vec![
        (not_found, Some(Outcome::Unavailable)),
        (version_not_found, Some(Outcome::Unavailable)),
        (
            || Error::ArchNotAvailable {
                package: package(),
                requested: vec![Abi::X86],
            },
            Some(Outcome::Unavailable),
        ),
        (
            || Error::RegionNotAvailable {
                package: package(),
                region: None,
            },
            Some(Outcome::Unavailable),
        ),
        (
            || Error::Unsupported("this".into()),
            Some(Outcome::Unsupported),
        ),
        (
            || Error::RateLimited { retry_after: None },
            Some(Outcome::Failed),
        ),
        (|| Error::BlockedByAntiBot, Some(Outcome::Failed)),
        (http_error, Some(Outcome::Failed)),
        (|| Error::Parse("what?".into()), Some(Outcome::Failed)),
        (
            || Error::ChecksumMismatch {
                expected: Checksum::Md5([0; 16]),
                actual: Checksum::Md5([1; 16]),
            },
            Some(Outcome::Rejected),
        ),
        (
            || Error::SizeMismatch {
                expected: 1,
                actual: 2,
            },
            Some(Outcome::Rejected),
        ),
        (
            || Error::SignatureMismatch("who?".into()),
            Some(Outcome::Rejected),
        ),
        (
            || Error::PackageMismatch("what?".into()),
            Some(Outcome::Rejected),
        ),
        (|| Error::InvalidConfig("no".into()), None),
        (|| Error::AuthRequired("no".into()), None),
        (
            || Error::Io {
                context: "disk".into(),
                source: std::io::Error::other("full"),
            },
            None,
        ),
        (|| Error::AlreadyExists("app.apk".into()), None),
    ]
}

#[tokio::test]
async fn error_decides_whether_the_next_store_is_asked() {
    for (error, outcome) in errors() {
        let kind = error().kind();
        let mut setup = Setup::new().await;
        setup.store("before", |_| Err(not_found()));
        setup.store("first", move |_| Err(error()));
        setup.offer_app("second");

        let result = setup.download(&request()).await;

        if let Some(outcome) = outcome {
            let report = result.unwrap();
            assert_eq!(report.source, "second", "{kind}");
            let passed_over = &report.passed_over[1];
            assert_eq!(passed_over.source, "first");
            assert_eq!(passed_over.outcome, outcome, "{kind}");
            assert_eq!(passed_over.error.kind(), kind);
        } else {
            let failure = result.unwrap_err();
            assert_eq!(outcomes(&failure), [("before", Outcome::Unavailable)]);
            let is_local = matches!(kind, "io" | "already_exists");
            assert_eq!(failure.ends_a_batch(), !is_local, "{kind}");
            let Cause::Stopped { source, error } = failure.cause else {
                panic!("{kind}: {failure:?}");
            };
            assert_eq!(source.as_deref(), Some("first"));
            assert_eq!(error.kind(), kind);
            assert_eq!(setup.asked(), ["before", "first"]);
            assert!(setup.tree().is_empty());
        }
    }
}

#[test]
fn unreadable_package_is_refused_unless_the_disk_is_the_reason() {
    for (error, outcome) in errors() {
        let failure = Failure::of_inspection(error());
        assert_eq!(failure.outcome, outcome.map(|_| Outcome::Rejected));
    }
}

#[tokio::test]
async fn failure_of_all_stores_is_summed_up() {
    let unsupported: MakeError = || Error::Unsupported("this".into());
    let rejected: MakeError = || Error::SignatureMismatch("who?".into());
    let cases: [(Vec<MakeError>, &str); 8] = [
        (vec![not_found, version_not_found], "not_found"),
        (vec![unsupported, not_found], "not_found"),
        (vec![unsupported, unsupported], "unsupported"),
        (vec![not_found, rejected, unsupported], "rejected"),
        (vec![not_found, http_error, not_found], "failed"),
        (vec![http_error, rejected], "failed"),
        (vec![rejected, http_error], "failed"),
        (vec![unsupported, http_error], "failed"),
    ];
    for (errors, cause) in cases {
        let mut setup = Setup::new().await;
        let count = errors.len();
        for error in errors {
            setup.store("store", move |_| Err(error()));
        }

        let failure = setup.download(&request()).await.unwrap_err();

        assert_eq!(failure.passed_over.len(), count);
        let json = serde_json::to_value(&failure).unwrap();
        assert_eq!(json["cause"], cause, "{failure:?}");
        assert!(!failure.ends_a_batch());
    }
}

#[tokio::test]
async fn error_that_ends_the_search_is_in_the_json_and_in_the_message() {
    let mut setup = Setup::new().await;
    setup.store("first", |_| Err(http_error()));
    setup.store("second", |_| Err(Error::AuthRequired("no token".into())));

    let failure = setup.download(&request()).await.unwrap_err();

    assert_eq!(
        describe(&failure),
        "the search stopped at second: authentication required: no token"
    );
    let expected = json!({
        "cause": "stopped",
        "source": "second",
        "error": { "kind": "auth_required", "message": "authentication required: no token" },
        "passed_over": [{
            "source": "first",
            "outcome": "failed",
            "error": { "kind": "http", "message": "the server is on fire" },
        }],
    });
    assert_eq!(serde_json::to_value(failure).unwrap(), expected);
}

#[tokio::test]
async fn store_that_can_not_be_trusted_enough_is_not_asked() {
    let mut setup = Setup::new().await;
    let file = setup.base("app.apk", &Apk::default());
    let mut untrusted = release("untrusted", vec![variant(vec![file])]);
    untrusted.trust_level = UNTRUSTED;
    setup.store_with_trust("untrusted", UNTRUSTED, move |_| Ok(untrusted.clone()));

    let failure = setup.download(&request()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::NotFound), "{failure:?}");
    assert_eq!(outcomes(&failure), [("untrusted", Outcome::Untrusted)]);
    assert!(setup.asked().is_empty());

    let request = PackageRequest {
        min_trust: UNTRUSTED,
        ..request()
    };
    let report = setup.download(&request).await.unwrap();
    assert_eq!(report.trust_level, UNTRUSTED);
}

#[tokio::test]
async fn release_that_is_not_trusted_enough_is_not_downloaded() {
    let mut setup = Setup::new().await;
    let file = setup.base("app.apk", &Apk::default());
    for (id, trust_level) in [
        ("first", UNTRUSTED),
        ("second", TrustLevel::ThirdPartyTrusted),
        ("third", TrustLevel::OfficialStore),
    ] {
        let mut release = release(id, vec![variant(vec![file.clone()])]);
        release.trust_level = trust_level;
        setup.offer_release(release);
    }

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    let passed_over = &report.passed_over[0];
    assert_eq!(passed_over.outcome, Outcome::Untrusted);
    let level =
        "the trust level is third_party_untrusted, but at least third_party_trusted is required";
    assert_eq!(passed_over.error.to_string(), level);
    assert_eq!(setup.asked(), ["first", "second"]);
    assert_eq!(setup.server.requests().len(), 1);

    let request = PackageRequest {
        min_trust: TrustLevel::OfficialStore,
        ..request()
    };
    assert_eq!(setup.download(&request).await.unwrap().source, "third");
}

#[tokio::test]
async fn next_store_may_have_a_build_for_the_abi() {
    let mut setup = Setup::new().await;
    setup.store("arm", |query| {
        assert_eq!(query.abis, [Abi::X86]);
        Err(Error::ArchNotAvailable {
            package: package(),
            requested: query.abis.clone(),
        })
    });
    let app = Apk {
        abis: &["x86"],
        ..Apk::default()
    };
    let file = setup.base("x86.apk", &app);
    setup.offer("x86", vec![file]);
    let mut request = request();
    request.query.abis = vec![Abi::X86];

    let report = setup.download(&request).await.unwrap();

    assert_eq!(report.source, "x86");
    assert_eq!(report.passed_over[0].error.kind(), "arch_not_available");
}

#[tokio::test]
async fn malformed_query_reaches_no_store() {
    let mut setup = Setup::new().await;
    setup.offer_app("store");
    let mut request = request();
    request.query = ResolveQuery {
        region: Some("Germany".into()),
        ..ResolveQuery::default()
    };

    let failure = setup.download(&request).await.unwrap_err();

    let message = describe(&failure);
    assert!(message.starts_with("the request is invalid: "), "{message}");
    assert!(matches!(failure.cause, Cause::Stopped { source: None, .. }));
    assert!(failure.ends_a_batch());
    assert!(setup.asked().is_empty());
}

#[test]
fn resolver_needs_a_store() {
    let result = Resolver::new(Vec::new());

    assert!(matches!(result, Err(Error::InvalidConfig(_))), "{result:?}");
}

#[tokio::test]
async fn release_without_files_is_a_failure() {
    for variants in [vec![], vec![variant(vec![])]] {
        let mut setup = Setup::new().await;
        setup.offer_release(release("store", variants));

        let failure = setup.download(&request()).await.unwrap_err();

        assert_eq!(outcomes(&failure), [("store", Outcome::Failed)]);
        assert!(matches!(failure.cause, Cause::Failed));
    }
}

#[tokio::test]
async fn number_of_files_is_limited() {
    for (count, source) in [(MAX_FILES, "store"), (MAX_FILES + 1, "next")] {
        let mut setup = Setup::new().await;
        let files: Vec<_> = (0..count)
            .map(|number| match number % 10 {
                0 => setup.base(&format!("{number}."), &Apk::default()),
                _ => setup.file(ArtifactKind::Obb, &format!("{number}."), "obb"),
            })
            .collect();
        let variants = files.chunks(10).map(|files| variant(files.to_vec()));
        let variants = variants.collect();
        setup.offer_release(release("store", variants));
        setup.offer_app("next");

        let report = setup.download(&request()).await.unwrap();

        assert_eq!(report.source, source, "{count}");
        if source == "next" {
            let PassedOver { outcome, error, .. } = &report.passed_over[0];
            assert_eq!(*outcome, Outcome::Failed);
            assert!(error.to_string().contains("101 files"), "{error}");
            assert_eq!(setup.server.requests().len(), 1);
        } else {
            assert_eq!(setup.tree().len(), count);
        }
    }
}

#[tokio::test]
async fn file_server_that_wants_a_login_is_a_failure_of_the_store() {
    let mut setup = Setup::new().await;
    setup.offer_app("first");
    setup.offer_app("second");
    setup.reply("/first.apk", |_| Reply::new(401, "no"));

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    assert_eq!(report.passed_over[0].outcome, Outcome::Failed);
    let json = serde_json::to_value(&report.passed_over[0].error).unwrap();
    assert_eq!(json["kind"], "http");
}

#[tokio::test]
async fn failures_and_refusals_are_logged_as_warnings() {
    let mut setup = Setup::new().await;
    setup.store("missing", |_| Err(not_found()));
    setup.store("broken", |_| Err(http_error()));
    let file = setup.base(
        "wrong.apk",
        &Apk {
            package: "org.example.other",
            ..Apk::default()
        },
    );
    setup.offer("wrong", vec![file]);
    let (log, _guard) = Log::start();

    setup.download(&request()).await.unwrap_err();

    let log = log.text();
    let warnings: Vec<_> = log.split("WARN ").skip(1).collect();
    assert_eq!(warnings.len(), 2, "{log}");
    assert!(warnings[0].contains("source=\"broken\"") && warnings[0].contains("on fire"));
    assert!(warnings[1].contains("source=\"wrong\"") && warnings[1].contains("org.example.other"));
    assert!(log.contains("DEBUG") && log.contains("source=\"missing\""));
}

#[tokio::test]
async fn failed_download_does_not_reveal_the_url() {
    let mut setup = Setup::new().await;
    setup.offer_app("first");
    setup.reply("/first.apk", |_| Reply::new(403, "no"));
    let (log, _guard) = Log::start();

    let failure = setup.download(&request()).await.unwrap_err();

    assert_eq!(outcomes(&failure), [("first", Outcome::Failed)]);
    assert_eq!(setup.server.requests().len(), 1);
    let json = serde_json::to_string(&failure).unwrap();
    for text in [json, format!("{failure:?}"), log.text()] {
        assert!(text.contains("403") && !text.contains("secret"), "{text}");
    }
}

#[tokio::test]
async fn events_name_the_store_and_the_file() {
    let mut setup = Setup::new().await;
    setup.store("first", |_| Err(not_found()));
    setup.store_with_trust("untrusted", UNTRUSTED, |_| Err(not_found()));
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        setup.file(ArtifactKind::Obb, "main.obb", "obb"),
    ];
    setup.offer("second", files);
    let events: Arc<Mutex<Vec<String>>> = Arc::default();
    let on_event: EventCallback = Arc::new({
        let events = Arc::clone(&events);
        move |event| {
            let text = match event {
                Event::Source(id) => format!("asks {id}"),
                Event::File(file) => {
                    let is_complete = Some(file.progress.downloaded) == file.progress.total;
                    let name = file.path.file_name().unwrap().display();
                    let (source, kind) = (file.source, file.kind);
                    let place = format!("{}/{}", file.number, file.count);
                    format!("{source} {name} {kind:?} {place} {is_complete}")
                }
            };
            let mut events = events.lock().unwrap();
            if events.last() != Some(&text) {
                events.push(text);
            }
        }
    });

    let destination = super::by_source(setup.dir.path());
    setup
        .resolver()
        .download(&request(), &*destination, Some(&on_event))
        .await
        .unwrap();

    let expected = [
        "asks first",
        "asks second",
        "second base.apk Apk 1/2 false",
        "second base.apk Apk 1/2 true",
        "second main.obb Obb 2/2 false",
        "second main.obb Obb 2/2 true",
    ];
    assert_eq!(*events.lock().unwrap(), expected);
}

#[tokio::test]
async fn download_can_run_as_a_task() {
    let mut setup = Setup::new().await;
    setup.offer_app("store");
    let (resolver, dir) = (setup.resolver(), setup.dir.path().to_owned());

    let task = tokio::spawn(async move {
        let destination = super::by_source(&dir);
        resolver.download(&request(), &*destination, None).await
    });

    assert_eq!(task.await.unwrap().unwrap().source, "store");
}
