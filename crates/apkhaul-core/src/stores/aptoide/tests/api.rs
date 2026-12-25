use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use serde_json::{Value, json};

use super::{
    ARM64, PACKAGE, Sample, abis, adapter, apk, bundle, package, parameters, refusal, store,
    success,
};
use crate::Error;
use crate::model::{Abi, ArtifactKind, ResolveQuery, VersionQuery};
use crate::store::Store;
use crate::stores::aptoide::Aptoide;
use crate::stores::aptoide::api::Api;
use crate::tests::server::{Reply, Server, client, config};

/// Part of every URL that must not be repeated.
const SECRET: &str = "hunter2";

/// What is wrong with the files of an upload doesn't matter as long as nobody wants them.
const MALFORMED_FILES: [fn(&mut Value); 4] = [
    |app| app["file"]["path"] = json!({"url": "hunter2"}),
    |app| app["file"]["filesize"] = json!(-1),
    |app| app["aab"] = json!([]),
    |app| app["obb"] = "hunter2".into(),
];

/// Asks a server that always answers with this, and returns the errors of both operations.
async fn failures(reply: Reply) -> ([Error; 2], usize) {
    let server = Server::start(move |_, _| reply.clone()).await;
    let adapter = adapter(&server);
    let query = ResolveQuery::default();
    let resolved = adapter.resolve(&package(), &query).await.unwrap_err();
    let requests = server.requests().len();
    let listed = adapter.list_versions(&package(), &query).await.unwrap_err();
    ([resolved, listed], requests)
}

/// Error for a trusted APK whose description was changed.
async fn error(sample: Sample, edit: fn(&mut Value)) -> Error {
    let (_server, adapter) = store(&[sample.edited(edit)]).await;
    let result = adapter.resolve(&package(), &abis(&[ARM64])).await;
    result.unwrap_err()
}

#[tokio::test]
async fn request_describes_the_device() {
    let (server, adapter) = store(&[apk("1.0", 10, &[])]).await;
    let query = ResolveQuery {
        abis: vec![Abi::X86_64, Abi::Universal, Abi::X86_64],
        target_sdk: Some(29),
        region: Some("pt".into()),
        ..ResolveQuery::default()
    };
    adapter.list_versions(&package(), &query).await.unwrap();
    let only_sdk = ResolveQuery {
        abis: Vec::new(),
        ..query
    };
    adapter.list_versions(&package(), &only_sdk).await.unwrap();
    let query = ResolveQuery::default();
    adapter.list_versions(&package(), &query).await.unwrap();
    let query = ResolveQuery {
        version: VersionQuery::VersionCode(10),
        ..abis(&[Abi::ArmeabiV7a])
    };
    adapter.list_versions(&package(), &query).await.unwrap();

    let sent = server.requests().into_iter().map(|request| {
        let mut parameters = parameters(&request);
        let device = parameters.remove("q").map(|device| {
            let device = BASE64_STANDARD_NO_PAD.decode(device).unwrap();
            String::from_utf8(device).unwrap()
        });
        let mut rest: Vec<_> = parameters.into_iter().collect();
        rest.sort();
        let rest = rest.iter().map(|(key, value)| format!("{key}={value}"));
        let path = request.line.split('?').next().unwrap().to_owned();
        (path, rest.collect::<Vec<_>>().join("&"), device)
    });
    let list = |offset: usize, country: &str, device: &str| {
        (
            "GET /api/listAppVersions".to_owned(),
            format!("aab=1{country}&limit=50&offset={offset}&package_name={PACKAGE}"),
            (!device.is_empty()).then(|| device.to_owned()),
        )
    };
    let mut expected = Vec::new();
    for (country, device) in [
        ("&country=PT", "myCPU=x86_64&maxSdk=29"),
        ("&country=PT", "myCPU=none&maxSdk=29"),
        ("&country=PT", "maxSdk=29"),
        ("", ""),
    ] {
        expected.extend([list(0, country, device), list(1, country, device)]);
    }
    expected.push((
        "GET /api/app/getMeta".to_owned(),
        format!("aab=1&package_name={PACKAGE}&vercode=10"),
        Some("myCPU=armeabi-v7a".to_owned()),
    ));
    assert_eq!(sent.collect::<Vec<_>>(), expected);
}

#[test]
fn the_store_is_asked_over_https() {
    // The checksums are only as good as the connection they come over.
    let adapter = Aptoide::new(client(&config("")));
    let url: url::Url = adapter.api.url.parse().unwrap();

    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("ws75.aptoide.com"));
}

#[test]
fn files_come_over_https_like_the_answers() {
    let ask = |api: &str, file: &str| {
        let api = Api::at(client(&config("")), api);
        let [file, md5] = [file.into(), "0".repeat(32)].map(Some);
        api.artifact(ArtifactKind::Apk, None, file, md5, Some(1))
    };
    let (_, artifact) = ask("https://example.org/", "https://example.net/a").unwrap();
    assert_eq!(artifact.url.expose().as_str(), "https://example.net/a");
    // Only tests ask the API without it.
    ask("http://example.org/", "http://example.net/a").unwrap();

    let error = ask("https://example.org/", "http://example.net/hunter2").unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(!error.to_string().contains(SECRET), "{error}");
    let error = ask("https://example.org/", "hunter2").unwrap_err();
    assert!(!format!("{error} {error:?}").contains(SECRET), "{error}");
}

#[tokio::test]
async fn refusals_are_not_a_missing_package() {
    let page = "<!DOCTYPE html><html><title>hunter2</title></html>";
    let html = |status| Reply::new(status, page).with("content-type", "text/html; charset=UTF-8");
    let (errors, _) = failures(html(403)).await;
    for error in errors {
        assert!(matches!(error, Error::BlockedByAntiBot), "{error:?}");
    }

    let text = Reply::new(404, "404 page not found").with("content-type", "text/plain");
    for (reply, expected) in [
        (html(404), 404),
        // This is what an endpoint that is gone looks like.
        (text, 404),
        (Reply::new(403, ""), 403),
        (Reply::new(403, json!({"errors": []}).to_string()), 403),
        (refusal(404, "APP-2"), 404),
        (refusal(403, "APP-1"), 403),
        (refusal(403, SECRET), 403),
        (refusal(400, "API-3"), 400),
        (refusal(410, "APP-1"), 410),
    ] {
        let (errors, _) = failures(reply).await;
        for error in errors {
            assert!(
                matches!(error, Error::Http { status: Some(status), .. } if status == expected),
                "{error:?}"
            );
            assert!(!format!("{error} {error:?}").contains(SECRET), "{error:?}");
        }
    }

    let (errors, _) = failures(refusal(404, "APP-1")).await;
    for error in errors {
        assert!(matches!(error, Error::NotFound(_)), "{error:?}");
    }
    let (errors, _) = failures(refusal(403, "APP-10")).await;
    for error in errors {
        // The store went by the IP address, so nobody knows which country it is.
        assert!(
            matches!(error, Error::RegionNotAvailable { region: None, .. }),
            "{error:?}"
        );
    }

    let (errors, requests) = failures(Reply::new(429, "").with("retry-after", 0)).await;
    for error in errors {
        assert!(matches!(error, Error::RateLimited { .. }), "{error:?}");
    }
    assert_eq!(requests, 4);
}

#[tokio::test]
async fn unexpected_answers_are_errors() {
    let app = |edit: fn(&mut Value)| {
        let mut app = apk("1.0", 10, &[]).describe("localhost", &super::Device::default());
        edit(&mut app);
        app
    };
    let good = app(|_| {});
    let page = Reply::new(200, "<!DOCTYPE html><title>hunter2</title>");
    let mut replies = vec![
        page,
        Reply::new(200, ""),
        Reply::new(200, "null"),
        Reply::new(200, "{}"),
        Reply::new(200, json!({"info": {"status": "OK"}}).to_string()),
        success("data", json!("hunter2")),
        success("data", json!({"id": "hunter2"})),
    ];
    for edit in [
        (|app| app["package"] = "org.example.hunter2".into()) as fn(&mut Value),
        |app| app["package"] = Value::Null,
        |app| app["id"] = Value::Null,
        |app| app["file"] = Value::Null,
        |app| app["file"]["vercode"] = "hunter2".into(),
    ] {
        replies.push(success("data", app(edit)));
        // One of them is all right, but nobody notices that the other one is missing.
        replies.push(success("list", json!([good, app(edit)])));
    }
    for edit in MALFORMED_FILES {
        replies.push(success("data", app(edit)));
    }
    for reply in replies {
        let body = String::from_utf8_lossy(reply.body()).into_owned();
        let (errors, _) = failures(reply).await;
        for error in errors {
            assert!(matches!(error, Error::Parse(_)), "{body}: {error:?}");
            // The server repeats itself, so this would come even if nothing else were wrong.
            assert!(!error.to_string().contains("repeats itself"), "{body}");
            assert!(!format!("{error} {error:?}").contains(SECRET), "{error:?}");
        }
    }
}

#[tokio::test]
async fn malformed_file_does_not_hide_versions() {
    for edit in MALFORMED_FILES {
        let samples = [
            apk("1.0", 10, &[ARM64]),
            apk("2.0", 20, &[ARM64]).edited(edit),
        ];
        let (_server, adapter) = store(&samples).await;
        let query = abis(&[ARM64]);
        let versions = adapter.list_versions(&package(), &query).await.unwrap();
        assert_eq!(versions.len(), 2);

        let version = |name: &str| ResolveQuery {
            version: VersionQuery::VersionName(name.into()),
            ..query.clone()
        };
        let release = adapter.resolve(&package(), &version("1.0")).await.unwrap();
        assert_eq!(release.version_name.as_deref(), Some("1.0"));
        let error = adapter.resolve(&package(), &version("2.0")).await;
        assert!(matches!(error, Err(Error::Parse(_))), "{error:?}");
    }
}

#[tokio::test]
async fn failure_with_a_successful_status_is_an_error() {
    let app = apk("1.0", 10, &[]).describe("localhost", &super::Device::default());
    let failed = |key: &str, content| {
        let answer = json!({"info": {"status": "FAIL"}, key: content});
        Reply::new(200, answer.to_string())
    };
    let ([resolved, _], _) = failures(failed("data", app.clone())).await;
    let ([_, listed], _) = failures(failed("list", json!([app]))).await;
    for error in [resolved, listed] {
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(error.to_string().contains("a success"), "{error}");
    }
}

#[tokio::test]
async fn length_of_an_answer_is_limited() {
    let too_long = Reply::without_length(200, "").with("content-length", (4 << 20) + 1);
    let (errors, _) = failures(too_long).await;
    for error in errors {
        assert!(error.to_string().contains("longer than"), "{error}");
    }
}

#[tokio::test]
async fn every_cut_off_answer_is_an_error() {
    let app = bundle("1.0", 10, &[ARM64]).describe("localhost", &super::Device::default());
    let whole = success("data", app);
    let len = whole.body().len();
    for len in (0..len).step_by(37) {
        let (errors, _) = failures(Reply::new(200, &whole.body()[..len])).await;
        assert!(
            errors.iter().all(|error| matches!(error, Error::Parse(_))),
            "{len} bytes: {errors:?}"
        );
    }
}

#[tokio::test]
async fn answer_about_another_version_is_an_error() {
    let server = Server::start(|_, request| {
        let host = request.header("host").unwrap();
        let app = apk("1.0", 10, &[]).min_sdk(30);
        success("data", app.describe(host, &super::Device::default()))
    })
    .await;
    let adapter = adapter(&server);
    let query = |code, target_sdk| ResolveQuery {
        version: VersionQuery::VersionCode(code),
        target_sdk,
        ..ResolveQuery::default()
    };
    let versions = adapter
        .list_versions(&package(), &query(10, Some(30)))
        .await;
    assert_eq!(versions.unwrap().len(), 1);
    for query in [query(11, None), query(10, Some(29))] {
        let error = adapter.list_versions(&package(), &query).await;
        assert!(matches!(error, Err(Error::Parse(_))), "{error:?}");
    }
}

#[tokio::test]
async fn file_that_can_not_be_checked_is_an_error() {
    let sample = || bundle("1.0", 10, &[ARM64]);
    let expected = "unexpected answer from Aptoide";
    for edit in [
        (|app| app["file"]["path"] = Value::Null) as fn(&mut Value),
        |app| app["file"]["md5sum"] = Value::Null,
        |app| app["file"]["md5sum"] = "".into(),
        |app| app["file"]["md5sum"] = "hunter2".into(),
        // The length of a SHA-1
        |app| app["file"]["md5sum"] = "0".repeat(40).into(),
        |app| app["file"]["filesize"] = Value::Null,
        |app| app["file"]["filesize"] = 0.into(),
        |app| app["aab"]["splits"][1]["path"] = Value::Null,
        |app| app["aab"]["splits"][1]["md5sum"] = Value::Null,
        |app| app["aab"]["splits"][1]["filesize"] = 0.into(),
        |app| app["obb"] = json!({"main": {}}),
        |app| {
            // Everything else about it is all right.
            let mut file = app["file"].clone();
            file["filename"] = "".into();
            app["obb"] = json!({"patch": file});
        },
        |app| app["obb"] = json!({"main": {"filename": "main.1.a.obb"}}),
    ] {
        let error = error(sample(), edit).await;
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!format!("{error} {error:?}").contains(SECRET), "{error:?}");
    }
    for url in [
        (|app| app["file"]["path"] = "hunter2".into()) as fn(&mut Value),
        |app| app["file"]["path"] = "ftp://example.org/hunter2".into(),
    ] {
        let error = error(sample(), url).await;
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(SECRET), "{error:?}");
    }
}

#[tokio::test]
async fn paid_app_is_unsupported() {
    let error = error(apk("1.0", 10, &[ARM64]), |app| {
        app["pay"] = json!({"price": 1.99});
    })
    .await;
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
}
