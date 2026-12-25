use serde_json::{Value, json};

use super::{PACKAGE, offer, package, page};
use crate::stores::tencent_myapp::website::{offered_version, question};
use crate::{Error, Result};

const URL: &str = "http://example.org/secret.apk";

fn check(answer: &Value) -> Result<String> {
    offered_version(answer.to_string().as_bytes(), &package())
}

/// The offer with another value, or without it.
fn changed(field: &str, value: Option<Value>) -> Value {
    let mut offer = offer();
    let fields = offer.as_object_mut().unwrap();
    match value {
        Some(value) => fields.insert(field.into(), value),
        None => fields.remove(field),
    };
    page(&json!([offer]))
}

/// A page without the app where one value is another one, or is missing.
fn empty_page(pointer: &str, field: &str, value: Option<Value>) -> Value {
    let mut page = page(&json!([]));
    let parent = page.pointer_mut(pointer).unwrap().as_object_mut().unwrap();
    match value {
        Some(value) => parent.insert(field.into(), value),
        None => parent.remove(field),
    };
    page
}

/// Why an answer is malformed.
fn reason(answer: &Value) -> String {
    match check(answer) {
        Err(Error::Parse(reason)) => {
            assert!(!reason.contains("secret"), "{reason}");
            reason
        }
        other => panic!("{answer}: {other:?}"),
    }
}

/// Why an app isn't offered.
fn refusal(answer: &Value) -> String {
    match check(answer) {
        Err(Error::Unsupported(reason)) => reason,
        other => panic!("{answer}: {other:?}"),
    }
}

#[test]
fn question_names_the_package_and_the_page() {
    // The API refuses a request without any of these, or says that there is nothing to download.
    let expected = json!({
        "head": {
            "cmd": "dc_pcyyb_official",
            "authInfo": {"businessId": "AuthName"},
            "deviceInfo": {"platformType": 2, "platform": 1},
            "hostAppInfo": {"scene": "game_detail"},
        },
        "body": {
            "bid": "yybhome",
            "layout": "yybn_game_basic_info",
            "listS": {"pkgname": {"repStr": [PACKAGE]}},
        },
    });
    assert_eq!(question(&package()), expected);
}

#[test]
fn app_with_a_download_is_offered() {
    assert_eq!(check(&page(&json!([offer()]))).unwrap(), "2.11.1");
}

#[test]
fn app_without_a_download_is_unsupported() {
    let mut preorder = offer();
    preorder["is_booking"] = "1".into();
    let with_url = refusal(&page(&json!([preorder])));
    assert!(with_url.contains("can only be preordered"), "{with_url}");
    preorder["download_url"] = "".into();
    // Some preorders have no version yet.
    preorder["version_name"] = "".into();
    assert_eq!(refusal(&page(&json!([preorder]))), with_url);

    let mut withdrawn = offer();
    withdrawn["download_url"] = "".into();
    for version in ["2.11.1", ""] {
        withdrawn["version_name"] = version.into();
        let withdrawn = refusal(&page(&json!([withdrawn])));
        assert!(withdrawn.contains("doesn't offer"), "{withdrawn}");
    }

    let missing = refusal(&page(&json!([])));
    assert!(missing.contains("doesn't have"), "{missing}");
}

#[test]
fn malformed_offers_are_errors() {
    let unclear = "doesn't say whether";
    for (field, value, expected) in [
        ("pkg_name", None, "pkg_name"),
        ("pkg_name", Some(Value::Null), "expected a string"),
        ("version_name", None, "version_name"),
        ("version_name", Some(Value::Null), "expected a string"),
        ("version_name", Some(json!(2)), "expected a string"),
        ("version_name", Some(json!("")), "names no version"),
        ("is_booking", None, "is_booking"),
        ("is_booking", Some(Value::Null), "expected a string"),
        ("is_booking", Some(json!(0)), "expected a string"),
        ("is_booking", Some(json!(false)), "expected a string"),
        ("is_booking", Some(json!("")), unclear),
        ("is_booking", Some(json!("2")), unclear),
        ("is_booking", Some(json!(URL)), unclear),
        ("download_url", None, "download_url"),
        ("download_url", Some(Value::Null), "expected a string"),
        ("download_url", Some(json!([URL])), "expected a string"),
    ] {
        let reason = reason(&changed(field, value));
        assert!(reason.contains(expected), "{field}: {reason}");
    }
}

#[test]
fn other_apps_do_not_matter() {
    let mut other = offer();
    other["pkg_name"] = "org.example.App".into();
    other["version_name"] = "3".into();
    let mut preorder = offer();
    preorder["is_booking"] = "1".into();
    // The website can list other apps instead of one that it doesn't have.
    for apps in [json!([other]), json!([other, other])] {
        let missing = refusal(&page(&apps));
        assert!(missing.contains("doesn't have"), "{missing}");
    }
    for apps in [json!([offer(), other]), json!([other, offer()])] {
        assert_eq!(check(&page(&apps)).unwrap(), "2.11.1");
    }
    for apps in [json!([preorder, other]), json!([other, preorder])] {
        let refusal = refusal(&page(&apps));
        assert!(refusal.contains("can only be preordered"), "{refusal}");
    }
}

#[test]
fn app_that_is_there_twice_is_an_error() {
    let mut preorder = offer();
    preorder["is_booking"] = "1".into();
    for apps in [json!([offer(), offer()]), json!([offer(), preorder])] {
        let reason = reason(&page(&apps));
        assert!(reason.contains("more than once"), "{reason}");
    }
}

#[test]
fn errors_matter_only_without_the_app() {
    let mut other = offer();
    other["pkg_name"] = "org.example.other".into();
    for part in ["/data", "/data/components/0"] {
        let with_error = |apps: &Value| {
            let mut page = page(apps);
            page.pointer_mut(part).unwrap()["errors"] = json!([{ "code": 2004, "msg": URL }]);
            page
        };
        let reason = reason(&with_error(&json!([other, other])));
        assert!(reason.contains("reports an error"), "{part}: {reason}");
        assert_eq!(check(&with_error(&json!([offer()]))).unwrap(), "2.11.1");
    }
}

/// An app that the website doesn't have must not be confused with a failure of the website.
#[test]
fn malformed_pages_are_errors() {
    let component = page(&json!([]))["data"]["components"][0].clone();
    let one = "/data/components/0";
    let failures = || Some(json!([{ "code": 2004, "msg": URL }]));
    for (parent, field, value, expected) in [
        ("", "ret", None, "ret"),
        ("", "ret", Some(json!("0")), "expected i64"),
        ("", "ret", Some(json!(10000)), "error code 10000"),
        ("", "data", None, "no data"),
        ("", "data", Some(Value::Null), "no data"),
        ("", "data", Some(json!(URL)), "expected struct"),
        ("/data", "components", None, "components"),
        ("/data", "components", Some(Value::Null), "expected a seq"),
        ("/data", "components", Some(json!([])), "exactly one"),
        (
            "/data",
            "components",
            Some(json!([component, component])),
            "exactly one",
        ),
        ("/data", "errors", None, "errors"),
        ("/data", "errors", failures(), "reports an error"),
        (one, "cardId", None, "cardId"),
        (one, "cardId", Some(json!(URL)), "another part"),
        (one, "data", None, "data"),
        (one, "data", Some(Value::Null), "expected struct"),
        (one, "errors", None, "errors"),
        (one, "errors", failures(), "reports an error"),
        (one, "sourceErrors", None, "sourceErrors"),
        (one, "sourceErrors", failures(), "reports an error"),
        ("/data/components/0/data", "itemData", None, "itemData"),
        (
            "/data/components/0/data",
            "itemData",
            Some(Value::Null),
            "expected a seq",
        ),
        (
            "/data/components/0/data",
            "itemData",
            Some(json!([URL])),
            "expected struct",
        ),
    ] {
        let reason = reason(&empty_page(parent, field, value));
        assert!(reason.contains(expected), "{parent}/{field}: {reason}");
    }
    // What the API answers to a request it doesn't understand.
    let refused = json!({ "ret": 10000, "data": null, "msg": URL });
    assert!(reason(&refused).contains("error code 10000"));
    assert!(reason(&json!(URL)).contains("answer from the website"));
}
