use serde_json::{Value, json};
use url::form_urlencoded;

use super::{
    Edit, ID, OTHER_ID, PACKAGE, Stores, adapter, app, endpoints, in_country, package, resolve,
    sample, start, target,
};
use crate::Error;
use crate::config::Config;
use crate::model::{Abi, ResolveQuery};
use crate::store::Store;
use crate::stores::xiaomi_getapps::XiaomiGetApps;
use crate::stores::xiaomi_getapps::api::Endpoints;
use crate::tests::log::Log;
use crate::tests::server::{Reply, Server, client, config};

/// The answer to every request, whatever it is.
async fn answering(status: u16, answer: impl Into<Vec<u8>>) -> Server {
    let answer = answer.into();
    Server::start(move |_, _| Reply::new(status, answer.clone())).await
}

async fn error_of(server: &Server, country: &str) -> Error {
    let adapter = adapter(server, "");
    let result = adapter.resolve(&package(), &in_country(country)).await;
    result.unwrap_err()
}

#[tokio::test]
async fn requests_have_the_confirmed_parameters() {
    let stores = Stores {
        china: vec![sample("1.0", 10, &[Abi::X86])],
        ..Stores::global(&[sample("1.0", 10, &[Abi::X86])], &["RU"])
    };
    let server = start(stores).await;
    let adapter = adapter(&server, "");
    for country in ["CN", "RU"] {
        let query = ResolveQuery {
            abis: vec![Abi::X86],
            target_sdk: Some(30),
            version: super::coded(10).version,
            ..in_country(country)
        };
        adapter.resolve(&package(), &query).await.unwrap();
    }

    let requests = server.requests();
    assert_eq!(requests[0].line, "POST /china/lookup?lo=CN");
    assert_eq!(
        requests[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let form: Vec<_> = form_urlencoded::parse(&requests[0].body)
        .into_owned()
        .collect();
    let pairs = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        let pairs = pairs.iter();
        pairs
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect()
    };
    assert_eq!(
        form,
        pairs(&[
            ("lo", "CN"),
            ("os", "OS2.0"),
            ("sdk", "1000"),
            ("cpuArchitecture", "arm64-v8a"),
            ("packageName", PACKAGE),
            ("versionCode", "0"),
            ("showUnfitnessApp", "true"),
        ])
    );
    assert_eq!(
        requests[3].line,
        format!("GET /global/lookup?packageName={PACKAGE}&lo=RU&la=en")
    );

    let signature = ["_n", "_s", "_v"];
    for (request, id, country, language, more) in [
        (
            &requests[1],
            ID,
            "CN",
            "zh",
            &["targetVersionCode", "_n", "_s", "_v"][..],
        ),
        (&requests[4], OTHER_ID, "RU", "en", &[]),
    ] {
        let url = target(request);
        assert!(url.path().ends_with(&format!("/download/{id}")));
        let mut parameters: Vec<_> = url.query_pairs().into_owned().collect();
        let others = parameters.split_off(7);
        let expected = [
            ("lo", country),
            ("la", language),
            ("os", "OS2.0"),
            ("sdk", "30"),
            ("cpuArchitecture", "x86"),
            ("marketVersion", "40007460"),
            ("packageName", PACKAGE),
        ];
        assert_eq!(parameters, pairs(&expected));
        let names: Vec<_> = others.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, more);
        for (name, value) in others {
            match name.as_str() {
                "targetVersionCode" => assert_eq!(value, "10"),
                // 32 bytes in Base64
                "_s" => assert_eq!(value.len(), 43),
                _ => {}
            }
        }
    }
    for request in &requests[2..] {
        let url = target(request);
        let mut names = url.query_pairs().map(|(name, _)| name);
        let is_signed = names.any(|name| signature.contains(&name.as_ref()));
        assert_eq!(is_signed, url.path().starts_with("/china/"), "{url}");
    }
}

#[tokio::test]
async fn malformed_files_are_errors_that_do_not_repeat_them() {
    let edits: [(Edit, &str); 13] = [
        (|file| file["hash"] = json!(null), "valid MD5"),
        (|file| file["hash"] = json!(""), "valid MD5"),
        (|file| file["hash"] = json!("secret"), "valid MD5"),
        (|file| file["hash"] = json!("0".repeat(40)), "valid MD5"),
        (|file| file["size"] = json!(null), "expected u64"),
        (|file| file["size"] = json!(0), "without a size"),
        (|file| file["size"] = json!(-1), "expected u64"),
        (|file| file["size"] = json!("secret"), "expected u64"),
        (|file| file["url"] = json!(null), "without a URL"),
        (|file| file["url"] = json!(""), "without a URL"),
        (
            |file| file["url"] = json!("https://secret:x/"),
            "malformed URL",
        ),
        (
            |file| file["type"] = json!("secret"),
            "exactly one base APK",
        ),
        (
            |file| file["module"] = json!("secret"),
            "exactly one base APK",
        ),
    ];
    for (edit, expected) in edits {
        let mut answer = sample("1.0", 10, &[]).download(ID, "https://cdn.example/");
        edit(&mut answer["apks"][0]);
        check_malformed(&answer, expected).await;
    }

    let edits: [(Edit, &str); 10] = [
        (|it| it["apks"] = json!(null), "exactly one base APK"),
        (|it| it["apks"] = json!([]), "exactly one base APK"),
        (|it| it["host"] = json!(null), "malformed URL"),
        (|it| it["host"] = json!("secret"), "malformed URL"),
        (
            |it| it["host"] = json!("ftp://secret/"),
            "not http or https",
        ),
        (|it| it["id"] = json!(OTHER_ID), "another package"),
        (
            |it| it["packageName"] = json!("org.secret"),
            "another package",
        ),
        (|it| it["packageName"] = json!(null), "another package"),
        (|it| it["versionCode"] = json!(0), "without a versionCode"),
        (|it| it["id"] = json!(null), "expected u64"),
    ];
    for (edit, expected) in edits {
        let mut answer = sample("1.0", 10, &[]).download(ID, "https://cdn.example/");
        edit(&mut answer);
        check_malformed(&answer, expected).await;
    }
}

/// The Chinese store with this answer to a download request.
async fn offering(answer: &Value) -> Server {
    let answer = answer.to_string();
    Server::start(move |_, request| {
        let is_lookup = target(request).path() == "/china/lookup";
        let lookup = json!({ "listApp": [app(ID, "1.0", 10)] }).to_string();
        Reply::new(200, if is_lookup { lookup } else { answer.clone() })
    })
    .await
}

async fn check_malformed(answer: &Value, expected: &str) {
    let server = offering(answer).await;
    let error = error_of(&server, "CN").await;
    assert!(matches!(error, Error::Parse(_)), "{expected}: {error:?}");
    let message = error.to_string();
    assert!(message.contains(expected), "{expected}: {message}");
    assert!(!message.contains("secret"), "{message}");
}

#[tokio::test]
async fn incomplete_split_packages_are_errors() {
    let split = json!({
        "module": "main", "name": "config.en", "type": "en", "url": "en",
        "hash": "0".repeat(32), "size": 1,
    });
    let mut answer = sample("1.0", 10, &[]).download(ID, "https://cdn.example/");
    answer["apks"].as_array_mut().unwrap().push(split);
    check_malformed(&answer, "a complete APK with splits").await;

    answer["apks"][0]["type"] = json!("base");
    for (field, value, expected) in [
        ("name", json!(null), "without a name"),
        ("name", json!(""), "without a name"),
        ("size", json!(0), "without a size"),
        ("hash", json!("x"), "valid MD5"),
        ("url", json!(null), "without a URL"),
        ("type", json!("base"), "exactly one base APK"),
    ] {
        let mut answer = answer.clone();
        answer["apks"][1][field] = value;
        check_malformed(&answer, expected).await;
    }

    let mut twice = answer.clone();
    twice["apks"][1]["name"] = json!("secret");
    let split = twice["apks"][1].clone();
    twice["apks"].as_array_mut().unwrap().push(split);
    check_malformed(&twice, "two split APKs with the same name").await;
}

/// What becomes of the host and the path of a file.
async fn file_url(host: &str, path: &str) -> crate::Result<String> {
    let mut answer = sample("1.0", 10, &[]).download(ID, host);
    answer["apks"][0]["url"] = json!(path);
    let server = offering(&answer).await;
    let release = adapter(&server, "")
        .resolve(&package(), &ResolveQuery::default())
        .await?;
    Ok(release.variants[0].artifacts[0].url.expose().to_string())
}

#[tokio::test]
async fn path_of_a_file_is_appended_to_the_host() {
    for (host, path) in [
        ("https://cdn.example/download/", "a/b"),
        ("https://cdn.example/download", "a/b"),
        ("https://cdn.example/download/", "/a/b"),
        ("https://cdn.example/download", "/a/b"),
    ] {
        let url = file_url(host, path).await.unwrap();
        assert_eq!(url, "https://cdn.example/download/a/b", "{host} {path}");
    }
    for host in ["https://cdn.example", "https://cdn.example/"] {
        assert_eq!(file_url(host, "a").await.unwrap(), "https://cdn.example/a");
    }
}

#[tokio::test]
async fn path_of_a_file_can_not_lead_elsewhere() {
    for path in [
        "https://secret.example/a",
        "http://secret.example/a",
        "https://cdn.example/download/a",
        "secret:a",
        "//secret.example/a",
        "///secret.example/a",
        r"\\secret.example\a",
        r"/\secret.example\a",
        "..",
        "../secret",
        "/../secret",
        "a/../secret",
        "%2e%2e/secret",
        r"..\secret",
    ] {
        for host in ["https://cdn.example/download/", "https://cdn.example/"] {
            // Written like this, some of them stay on the server, where nothing is above the root.
            if host.ends_with("example/") && path.contains(['%', '\\']) {
                continue;
            }
            let error = file_url(host, path).await.unwrap_err();
            assert!(matches!(error, Error::Parse(_)), "{path}: {error:?}");
            let message = error.to_string();
            assert!(message.contains("malformed URL"), "{path}: {message}");
            assert!(!message.contains("secret"), "{message}");
        }
    }
    let error = file_url("https://cdn.example/download/?secret=", "a").await;
    assert!(matches!(error, Err(Error::Parse(_))), "{error:?}");
}

#[tokio::test]
async fn malformed_build_that_is_not_chosen_does_no_harm() {
    let stores = Stores::china(&[
        sample("2.0", 20, &[Abi::Arm64V8a]),
        sample("1.0", 10, &[Abi::X86]),
    ])
    .edited(|answer| {
        if answer["versionCode"] == 10 {
            answer["apks"] = json!([]);
        }
    });
    let query = super::abis(&[Abi::X86, Abi::Arm64V8a]);
    let (result, _) = resolve(stores.clone(), &query).await;
    assert_eq!(super::code(result), 20);

    let (result, _) = resolve(stores, &super::abis(&[Abi::X86])).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
}

#[tokio::test]
async fn expansion_files_are_not_dropped_silently() {
    let stores = Stores::china(&[sample("1.0", 10, &[])]).edited(|answer| {
        answer["obb"] = json!([{ "url": "secret" }]);
    });

    let (result, _) = resolve(stores, &ResolveQuery::default()).await;

    let error = result.unwrap_err();
    assert!(matches!(&error, Error::Unsupported(_)), "{error:?}");
    assert!(error.to_string().contains("expansion files"), "{error}");
}

#[tokio::test]
async fn unexpected_answer_to_a_lookup_is_not_a_missing_package() {
    let other = json!({ "packageName": "org.secret", "appId": 1, "versionCode": 1 });
    let without_id = json!({ "packageName": PACKAGE, "appId": 0, "versionCode": 1 });
    let without_code = json!({ "packageName": PACKAGE, "appId": 1 });
    for (country, answer) in [
        ("CN", json!({})),
        ("CN", json!({ "listApp": [], "invalidPackage": [] })),
        (
            "CN",
            json!({ "listApp": [], "invalidPackage": ["org.secret"] }),
        ),
        (
            "CN",
            json!({ "listApp": [], "support64Pkgs": ["org.secret"] }),
        ),
        ("CN", json!({ "listApp": [other] })),
        ("CN", json!({ "listApp": [without_id] })),
        ("CN", json!({ "listApp": [without_code] })),
        ("ID", json!({ "app": other })),
        ("ID", json!({ "app": without_id })),
        ("ID", json!({ "app": "secret" })),
        ("ID", json!([])),
    ] {
        let server = answering(200, answer.to_string()).await;
        let error = error_of(&server, country).await;
        assert!(matches!(error, Error::Parse(_)), "{answer}: {error:?}");
        assert!(!error.to_string().contains("secret"), "{error}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn package_that_the_store_knows_but_does_not_offer_is_not_missing() {
    let answer = json!({ "listApp": [], "invalidPackage": [], "support64Pkgs": [PACKAGE] });
    let server = answering(200, answer.to_string()).await;

    let error = error_of(&server, "CN").await;

    assert!(matches!(&error, Error::Unsupported(_)), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("doesn't offer it here"), "{message}");
    assert!(message.contains(PACKAGE), "{message}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn too_long_answer_is_an_error() {
    let stores = Stores {
        china: vec![sample("1.0", 10, &[])],
        ..Stores::global(&[sample("1.0", 10, &[])], &["ID"])
    };
    for path in [
        "/china/lookup".into(),
        format!("/china/download/{ID}"),
        "/global/lookup".into(),
        format!("/global/download/{OTHER_ID}"),
    ] {
        let stores = stores.clone();
        let country = if path.starts_with("/china") {
            "CN"
        } else {
            "ID"
        };
        let long_path = path.clone();
        let server = Server::start(move |_, request| {
            let reply = stores.answer(request);
            if target(request).path() != long_path {
                return reply;
            }
            // It stays valid.
            let padding = b" ".repeat(4 << 20);
            Reply::new(200, [reply.body(), &padding].concat())
        })
        .await;

        let error = error_of(&server, country).await;

        assert!(matches!(error, Error::Http { .. }), "{path}: {error:?}");
        assert!(error.to_string().contains("longer than"), "{path}: {error}");
        assert_eq!(super::paths(&server).last(), Some(&path));
    }
}

#[tokio::test]
async fn failure_of_the_second_lookup_does_not_mean_that_the_package_is_missing() {
    let server = Server::start(|_, request| {
        let is_default = target(request)
            .query_pairs()
            .any(|it| it == ("lo".into(), "ID".into()));
        Reply::new(if is_default { 400 } else { 200 }, "{}")
    })
    .await;

    let error = error_of(&server, "US").await;

    assert!(
        matches!(
            error,
            Error::Http {
                status: Some(400),
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn failed_requests_keep_their_reason() {
    for country in ["CN", "ID"] {
        let server = answering(200, "<!DOCTYPE html><title>secret</title>").await;
        let error = error_of(&server, country).await;
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(!error.to_string().contains("secret"), "{error}");

        let server = answering(429, "").await;
        let error = error_of(&server, country).await;
        assert!(matches!(error, Error::RateLimited { .. }), "{error:?}");

        for status in [400, 403, 404, 421] {
            let server = answering(status, r#"{"errDesc":"secret","errCode":1}"#).await;
            let error = error_of(&server, country).await;
            assert!(
                matches!(error, Error::Http { status: Some(it), .. } if it == status),
                "{error:?}"
            );
            assert!(!error.to_string().contains("secret"), "{error}");
        }
    }
}

#[tokio::test]
async fn signature_is_neither_in_errors_nor_in_the_log() {
    let (log, _guards) = Log::start();
    // The second one is tried again, which is logged.
    for status in [400, 500] {
        let server = Server::start(move |_, request| {
            if target(request).path() == "/china/lookup" {
                Reply::new(200, json!({ "listApp": [app(ID, "1.0", 10)] }).to_string())
            } else {
                Reply::new(status, "")
            }
        })
        .await;

        let error = error_of(&server, "CN").await;

        let text = format!("{error:?} {}", serde_json::to_string(&error).unwrap());
        assert!(text.contains(&status.to_string()), "{text}");
        assert!(
            !text.contains("_s=") && !text.contains("/download/"),
            "{text}"
        );
        assert!(server.requests().last().unwrap().line.contains("_s="));
    }
    let server = start(Stores::china(&[sample("1.0", 10, &[Abi::X86])])).await;
    let query = super::abis(&[Abi::X86]);
    adapter(&server, "")
        .resolve(&package(), &query)
        .await
        .unwrap();

    let log = log.text();
    assert!(log.contains("retrying"), "{log}");
    assert!(!log.contains("_s=") && !log.contains("/download/"), "{log}");
}

#[tokio::test]
async fn files_come_only_over_https() {
    let stores = Stores::china(&[sample("1.0", 10, &[])]);
    let with_host = |edit| stores.clone().edited(edit);
    let query = ResolveQuery::default();
    let ask = async |stores| {
        let server = start(stores).await;
        let endpoints = Endpoints {
            is_encrypted: true,
            ..endpoints(&server)
        };
        let config = config("");
        let adapter = XiaomiGetApps::at(endpoints, &config, client(&config));
        adapter.resolve(&package(), &query).await
    };

    let secure: [Edit; 2] = [
        |answer| answer["host"] = json!("https://cdn.example/download/"),
        |answer| answer["host"] = json!("http://cdn.example/download/"),
    ];
    for edit in secure {
        let release = ask(with_host(edit)).await.unwrap();
        let url = release.variants[0].artifacts[0].url.expose();
        assert_eq!(url.as_str(), "https://cdn.example/download/10");
    }
    let error = ask(with_host(|answer| {
        answer["host"] = json!("http://secret.example:8080/")
    }));
    let error = error.await.unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(!error.to_string().contains("secret"), "{error}");
}

#[test]
fn real_endpoints_are_encrypted_and_those_of_the_store() {
    let endpoints = Endpoints::default();
    assert!(endpoints.is_encrypted);
    for url in [
        &endpoints.china_lookup,
        &endpoints.china_download,
        &endpoints.global_lookup,
        &endpoints.global_download,
    ] {
        let url: url::Url = url.parse().unwrap();
        assert_eq!(url.scheme(), "https");
        let host = url.host_str().unwrap();
        assert!(host.ends_with(".market.xiaomi.com") || host == "global.app.mi.com");
    }
    // The public constructor uses them.
    let config = Config::default();
    let adapter = XiaomiGetApps::new(&config, client(&config));
    let text = format!("{adapter:?}");
    assert!(text.contains(&endpoints.china_download), "{text}");
}
