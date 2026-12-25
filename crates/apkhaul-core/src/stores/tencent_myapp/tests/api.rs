use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};

use super::{MD5, PACKAGE, SHA1, adapter, answer, offer, package, page, record, sha256};
use crate::model::{ArtifactKind, DownloadUrl, ResolveQuery};
use crate::store::Store;
use crate::stores::tencent_myapp::TencentMyApp;
use crate::stores::tencent_myapp::api::{Build, check_subject, read_build};
use crate::tests::server::{Reply, Server, client, config};
use crate::{Error, Result};

const URL: &str = "http://example.org/secret.apk?fsname=secret";

fn sample() -> Value {
    record(b"0123456789", URL)
}

/// The sample with another value in the description of the app or the file, or without it.
fn changed(part: &str, field: &str, value: Option<Value>) -> Value {
    let mut record = sample();
    let fields = record[part].as_object_mut().unwrap();
    match value {
        Some(value) => fields.insert(field.into(), value),
        None => fields.remove(field),
    };
    record
}

fn read_answer(answer: &Value) -> Result<Build> {
    let answer = answer.to_string();
    check_subject(answer.as_bytes(), &package())?;
    read_build(answer.as_bytes(), &package(), DownloadUrl::encrypted)
}

fn read(record: &Value) -> Result<Build> {
    read_answer(&answer(&json!({ PACKAGE: record })))
}

/// Reason why an answer is malformed.
fn reason(result: Result<Build>) -> String {
    let reason = match result {
        Err(Error::Parse(reason)) => reason,
        Err(error) => panic!("{error:?}"),
        Ok(_) => panic!("the answer was read"),
    };
    assert!(!reason.contains("secret"), "{reason}");
    reason
}

/// Requests of the two APIs.
const APIS: [&str; 2] = ["POST /wechat-apkinfo", "POST /website"];

/// Asks a server where one API answers with this and the other one as usual. Returns the number of
/// requests to the first one too.
async fn resolve(api: &'static str, reply: Reply) -> (Error, usize) {
    let server = Server::start(move |_, request| match request.line.as_str() {
        line if line == api => reply.clone(),
        "POST /wechat-apkinfo" => {
            Reply::new(200, answer(&json!({ PACKAGE: sample() })).to_string())
        }
        "POST /website" => Reply::new(200, page(&json!([offer()])).to_string()),
        line => panic!("{line}"),
    })
    .await;
    let query = ResolveQuery::default();
    let error = adapter(&server).resolve(&package(), &query).await;
    let requests = server.requests();
    let requests = requests.iter().filter(|request| request.line == api);
    (error.unwrap_err(), requests.count())
}

#[tokio::test]
async fn unknown_package_needs_one_request() {
    let empty = answer(&json!({})).to_string();
    let server = Server::start(move |_, _| Reply::new(200, empty.clone())).await;
    let query = ResolveQuery::default();
    let result = adapter(&server).resolve(&package(), &query).await;

    assert!(matches!(result, Err(Error::NotFound(id)) if id == package()));
    let [request] = &server.requests()[..] else {
        panic!("not one request");
    };
    assert_eq!(request.line, "POST /wechat-apkinfo");
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(request.body, br#"{"packagename":"org.example.app"}"#);
}

#[test]
fn the_store_is_used_over_https() {
    // The checksums are only as good as the connection they come over.
    let api = TencentMyApp::new(client(&config(""))).api;
    for (url, host) in [
        (&api.url, "upage.html5.qq.com"),
        (&api.website, "yybadaccess.3g.qq.com"),
    ] {
        let url: url::Url = url.parse().unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some(host));
    }

    let file = (api.secure)(DownloadUrl::parse(URL).unwrap()).unwrap();
    assert_eq!(file.expose().scheme(), "https");
}

#[test]
fn build_has_everything_the_store_says() {
    let mut record = sample();
    record["apk_all_data"]["sha1"] = SHA1.into();
    record["apk_all_data"]["apk_md5"] = MD5.into();
    let build = read(&record).unwrap();

    assert_eq!(build.version_name, "2.11.1");
    assert_eq!(build.version_code, 313);
    assert_eq!(build.min_sdk, Some(24));
    let artifact = build.artifact;
    assert_eq!(artifact.kind, ArtifactKind::Apk);
    assert_eq!(
        artifact.url.expose().as_str(),
        "https://example.org/secret.apk?fsname=secret"
    );
    assert_eq!(artifact.size, Some(10));
    let checksums = artifact.checksums.iter().map(ToString::to_string);
    assert_eq!(
        checksums.collect::<Vec<_>>(),
        [
            format!("sha256:{}", sha256(b"0123456789")),
            format!("sha1:{}", SHA1.to_lowercase()),
            format!("md5:{}", MD5.to_lowercase()),
        ]
    );
}

#[test]
fn weaker_checksums_are_optional_but_never_ignored() {
    for field in ["sha1", "apk_md5"] {
        for absent in [None, Some(Value::Null), Some("".into())] {
            let build = read(&changed("apk_all_data", field, absent)).unwrap();
            assert_eq!(build.artifact.checksums.len(), 1, "{field}");
        }
        for malformed in [URL, "0", &SHA1[1..], &MD5[1..]] {
            let record = changed("apk_all_data", field, Some(malformed.into()));
            let reason = reason(read(&record));
            assert!(reason.contains("has no valid"), "{reason}");
        }
    }
}

#[test]
fn unknown_api_level_stays_unknown() {
    let build = read(&changed("apk_all_data", "min_sdk_version", Some(0.into()))).unwrap();
    assert_eq!(build.min_sdk, None);
}

#[test]
fn malformed_descriptions_are_errors() {
    for (field, value, expected) in [
        ("version_code", None, "version_code"),
        ("version_code", Some(json!(0)), "versionCode"),
        ("version_code", Some(json!(-1)), "versionCode"),
        ("version_code", Some(json!("313")), "expected i64"),
        ("version_code", Some(json!(1_u64 << 63)), "expected i64"),
        ("version_name", None, "version_name"),
        ("version_name", Some(json!(2)), "expected a string"),
        ("version_name", Some(json!("")), "names no version"),
        ("min_sdk_version", None, "min_sdk_version"),
        ("min_sdk_version", Some(json!(-1)), "expected u32"),
        ("min_sdk_version", Some(json!(URL)), "expected u32"),
        ("size_byte", None, "size_byte"),
        ("size_byte", Some(json!("")), "size"),
        ("size_byte", Some(json!("0")), "size"),
        ("size_byte", Some(json!("-1")), "size"),
        ("size_byte", Some(json!(URL)), "size"),
        ("size_byte", Some(json!("18446744073709551616")), "size"),
        ("sha256", None, "sha256"),
        ("sha256", Some(Value::Null), "expected a string"),
        ("sha256", Some(json!("")), "valid sha256"),
        ("sha256", Some(json!(SHA1)), "valid sha256"),
        ("sha256", Some(json!(URL)), "valid sha256"),
        ("url", None, "url"),
        ("url", Some(json!("")), "URL"),
        ("url", Some(json!("/secret.apk")), "URL"),
        ("url", Some(json!("ftp://example.org/secret.apk")), "http"),
        (
            "url",
            Some(json!("http://example.org:8080/secret")),
            "unencrypted",
        ),
    ] {
        let reason = reason(read(&changed("apk_all_data", field, value)));
        assert!(reason.contains(expected), "{field}: {reason}");
    }
}

#[test]
fn app_that_is_not_free_is_unsupported() {
    for policy in [-1, 1, 2] {
        let mut record = changed("apk_all_data", "fee_policy", Some(policy.into()));
        // The store describes no file for some of them.
        record["apk_all_data"]["url"] = Value::Null;
        let Err(Error::Unsupported(what)) = read(&record) else {
            panic!("policy {policy}");
        };
        assert!(what.contains("isn't known to be free"), "{what}");
    }
}

#[test]
fn app_without_a_policy_is_an_error() {
    for (value, expected) in [
        (None, "fee_policy"),
        (Some(Value::Null), "expected i64"),
        (Some("0".into()), "expected i64"),
    ] {
        let reason = reason(read(&changed("apk_all_data", "fee_policy", value)));
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn answer_about_another_package_is_an_error() {
    let other = "org.example.App";
    for part in ["app_info", "apk_all_data"] {
        let reason = reason(read(&changed(part, "package_name", Some(other.into()))));
        assert!(reason.contains("another package"), "{reason}");
    }
    for records in [
        json!({ other: sample() }),
        json!({ PACKAGE: sample(), other: sample() }),
        json!({ PACKAGE: sample(), "org.example.other": sample() }),
    ] {
        let reason = reason(read_answer(&answer(&records)));
        assert!(reason.contains("another package"), "{reason}");
    }
}

#[test]
fn only_an_empty_list_means_that_the_package_is_unknown() {
    let result = read_answer(&answer(&json!({})));
    assert!(matches!(result, Err(Error::NotFound(id)) if id == package()));

    for (answer, expected) in [
        (json!({}), "ret"),
        (json!({ "ret": 0 }), "no records"),
        (answer(&Value::Null), "no records"),
        (answer(&json!([])), "expected a map"),
        (answer(&json!({ PACKAGE: null })), "expected struct"),
        (answer(&json!({ PACKAGE: {} })), "app_info"),
        (json!({ "ret": -5 }), "error code -5"),
        (
            json!({ "ret": 1, "app_detail_records": {} }),
            "error code 1",
        ),
        (json!(URL), "expected struct"),
    ] {
        let reason = reason(read_answer(&answer));
        assert!(reason.contains(expected), "{reason}");
    }
    let Err(Error::Parse(what)) = check_subject(b"secret", &package()) else {
        panic!("not an error");
    };
    assert!(what.contains("answer from Tencent MyApp"), "{what}");
    assert!(!what.contains("secret"), "{what}");
}

#[tokio::test]
async fn block_is_reported_at_once() {
    let page = Reply::new(200, "<html>").with(CONTENT_TYPE.as_str(), "Text/HTML; charset=utf-8");
    for reply in [
        Reply::new(403, ""),
        Reply::new(566, ""),
        Reply::new(567, "{}"),
        page,
    ] {
        for api in APIS {
            let (error, requests) = resolve(api, reply.clone()).await;
            assert!(
                matches!(error, Error::BlockedByAntiBot),
                "{api}: {reply:?}: {error:?}"
            );
            assert_eq!(requests, 1, "{api}: {reply:?}");
        }
    }
}

#[tokio::test]
async fn failure_is_neither_a_block_nor_a_missing_package() {
    for api in APIS {
        let (error, _) = resolve(api, Reply::new(429, "")).await;
        assert!(matches!(error, Error::RateLimited { .. }), "{error:?}");

        for (status, attempts) in [(400, 1), (404, 1), (500, 4)] {
            let (error, requests) = resolve(api, Reply::new(status, "")).await;
            assert!(matches!(error, Error::Http { status: Some(it), .. } if it == status));
            assert_eq!(requests, attempts);
        }
        let json = Reply::new(200, "not JSON").with(CONTENT_TYPE.as_str(), "application/json");
        assert!(matches!(resolve(api, json).await.0, Error::Parse(_)));
        let long = Reply::new(200, vec![b' '; (1 << 20) + 1]);
        assert!(matches!(resolve(api, long).await.0, Error::Http { .. }));
    }
}
