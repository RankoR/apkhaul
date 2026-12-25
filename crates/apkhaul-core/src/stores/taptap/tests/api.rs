use serde_json::{Value, json};

use super::{
    APK, BUNDLE, BUNDLE_PAGE, Game, NOW, PACKAGE, PAGE, SECRET, message, package, parse, paths,
    refusal, start, store, success,
};
use crate::config::TapTapRegion;
use crate::http::{HttpClient, RetryPolicy};
use crate::model::{Abi, DownloadUrl, ResolveQuery, ResolvedRelease};
use crate::store::Store;
use crate::stores::taptap::TapTap;
use crate::stores::taptap::api::{Api, sign};
use crate::tests::server::{Reply, Server, config};
use crate::{Error, Result};

const APKS: &[Abi] = &[Abi::Arm64V8a];

async fn latest(store: &TapTap) -> Result<ResolvedRelease> {
    store.resolve(&package(), &ResolveQuery::default()).await
}

/// Queries a store that says something else about the game. Returns the number of requests too.
async fn changed(
    game: Game,
    change: impl Fn(usize, &str, &mut Value) + Send + Sync + 'static,
) -> (Result<ResolvedRelease>, usize) {
    let (server, store) = start(game, change).await;
    let result = latest(&store).await;
    (result, server.requests().len())
}

/// Queries a store that has another page for the game.
async fn with_page(change: impl Fn(&mut Value) + Send + Sync + 'static) -> Result<ResolvedRelease> {
    let (result, requests) = changed(Game::of_apk(APKS), move |_, path, data| {
        if path == PAGE {
            change(&mut data["list"][0]);
        }
    })
    .await;
    if result.is_err() {
        assert_eq!(requests, 1);
    }
    result
}

/// Queries a server that answers every request with this.
async fn answered(reply: Reply) -> Result<ResolvedRelease> {
    let server = Server::start(move |_, _| reply.clone()).await;
    let result = latest(&store(&server)).await;
    assert_eq!(server.requests().len(), 1);
    result
}

#[test]
fn signature_covers_the_client_and_the_sorted_parameters() {
    let client = "V=1&PN=TapTap&VN_CODE=356091000&LOC=US&LANG=en_US";

    let signed = sign(
        client,
        &[("id", "868605"), ("abi", "arm64-v8a")],
        NOW,
        "q7w2e",
    );

    let expected = [
        ("abi", "arm64-v8a"),
        ("id", "868605"),
        ("nonce", "q7w2e"),
        ("time", "1766600000"),
        ("sign", "786c773900882384508605716aa158de"),
    ];
    assert_eq!(
        signed,
        expected.map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
}

#[test]
fn real_stores_are_encrypted_and_get_the_real_time() {
    let client = HttpClient::for_store(&config(""), "taptap", RetryPolicy::default());
    let api = Api::new(client.unwrap());

    assert_eq!(api.global, "https://api.tap.io");
    assert_eq!(api.cn, "https://api.taptapdada.com");
    assert!((api.now)().elapsed().unwrap().as_secs() < 60);
    let url = |url| DownloadUrl::parse(url).unwrap();
    (api.secure)(url("https://d.example/hunter2")).unwrap();
    let (error, _) = message((api.secure)(url("http://d.example/hunter2")));
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
}

#[tokio::test]
async fn unencrypted_file_is_rejected() {
    for (path, game) in [
        (APK, Game::of_apk(APKS)),
        (BUNDLE, Game::of_bundle(APKS)),
        (
            APK,
            Game {
                obbs: vec![("main.87.org.example.game.obb".into(), b"data".into())],
                ..Game::of_apk(APKS)
            },
        ),
    ] {
        let last = if path == BUNDLE { "splits" } else { "obbs" };
        // Only one of the files, so that each one has to be checked.
        let (_server, mut store) = start(game, move |_, _, data| {
            if data["apk"]["download"].is_string() && !data[last].is_null() {
                data["apk"]["download"] = "https://d.example/".into();
            }
        })
        .await;
        store.api.secure = Api::new(store.api.client().clone()).secure;

        let (error, message) = message(latest(&store).await);

        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(message.contains("unencrypted"), "{message}");
    }
}

#[tokio::test]
async fn each_attempt_has_a_new_signature() {
    let game = Game::of_apk(APKS);
    let seen = std::sync::Mutex::new(Vec::new());
    let server = Server::start(move |number, request| {
        let (path, parameters) = parse(request);
        let mut seen = seen.lock().unwrap();
        if seen.contains(&parameters["sign"]) {
            return Reply::new(400, refusal("replay_attacks").to_string());
        }
        seen.push(parameters["sign"].clone());
        if number < 2 {
            return Reply::new(503, "");
        }
        Reply::new(200, success(&game.answer(&path, &parameters)).to_string())
    })
    .await;

    latest(&store(&server)).await.unwrap();

    assert_eq!(paths(&server), [PAGE, PAGE, PAGE, APK]);
    for request in server.requests() {
        let (_, parameters) = parse(&request);
        let nonce = &parameters["nonce"];
        let is_letter = |it: char| it.is_ascii_digit() || it.is_ascii_lowercase();
        assert!(nonce.len() == 5 && nonce.chars().all(is_letter), "{nonce}");
        assert_eq!(
            request.header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        // Neither a user nor a device
        assert_eq!(
            parameters["X-UA"],
            "V=1&PN=TapTap&VN_CODE=356091000&LOC=US&LANG=en_US"
        );
    }
}

#[tokio::test]
async fn refusals_say_what_is_wrong() {
    let mut old = refusal("forbidden");
    old["data"]["alert"] = json!({
        "title": SECRET,
        "ok": { "primary": true, "text": "升级最新版", "uri": "taptap://taptap.com/upgrade" },
    });
    let mut other_alert = refusal("forbidden");
    other_alert["data"]["alert"] = json!({ "ok": { "uri": "taptap://taptap.com/hunter2" } });
    for (status, answer, expected) in [
        (403, old.clone(), "apkhaul needs an update for TapTap"),
        // Whatever the status is
        (200, old, "apkhaul needs an update for TapTap"),
        (403, other_alert, "forbids the request"),
        (403, refusal("forbidden"), "forbids the request"),
        (400, refusal("invalid_request"), "apkhaul needs an update"),
        (400, refusal("invalid_time"), "the clock of this computer"),
        (400, refusal("replay_attacks"), "repeated"),
        (400, refusal("hunter2"), "for an unknown reason"),
        (400, refusal("not_found"), "for an unknown reason"),
        (404, refusal("not_found"), "apkhaul needs an update"),
        (403, json!({ "success": false }), "without a reason"),
        (403, json!(SECRET), "without a reason"),
        (200, json!({ "success": false }), "without a reason"),
    ] {
        let result = answered(Reply::new(status, answer.to_string())).await;
        let (error, message) = message(result);
        assert!(message.contains(expected), "{answer}: {message}");
        match error {
            Error::Http {
                status: Some(actual),
                ..
            } => assert_eq!(actual, status),
            other => panic!("{answer}: {other:?}"),
        }
    }
    for error in ["access_denied", "insufficient_scope"] {
        let (error, _) = message(answered(Reply::new(403, refusal(error).to_string())).await);
        assert!(matches!(error, Error::AuthRequired(_)), "{error:?}");
    }
}

#[tokio::test]
async fn web_page_is_a_block() {
    let page = |status| {
        Reply::new(status, "<html>hunter2").with("content-type", "Text/HTML; charset=utf-8")
    };
    for status in [200, 400, 403] {
        let (error, _) = message(answered(page(status)).await);
        assert!(matches!(error, Error::BlockedByAntiBot), "{error:?}");
    }
    // The answer to a path that doesn't exist
    let text = Reply::new(404, "404 page not found").with("content-type", "text/plain");
    for reply in [page(404), text] {
        let (error, _) = message(answered(reply).await);
        let status = match error {
            Error::Http { status, .. } => status,
            other => panic!("{other:?}"),
        };
        assert_eq!(status, Some(404));
    }
}

#[tokio::test]
async fn answer_must_have_the_known_form_and_length() {
    for answer in [
        String::new(),
        "{".into(),
        json!([]).to_string(),
        json!({ "data": { "list": [] } }).to_string(),
        json!({ "success": true }).to_string(),
        success(&json!({})).to_string(),
        success(&json!({ "list": { "hunter2": "hunter2" } })).to_string(),
        success(&json!({ "list": ["hunter2"] })).to_string(),
        success(&json!({ "list": [{ "identifier": PACKAGE }] })).to_string(),
    ] {
        let (error, _) = message(answered(Reply::new(200, answer.clone())).await);
        assert!(matches!(error, Error::Parse(_)), "{answer}: {error:?}");
    }
    let long = format!("{}{}", success(&json!({ "list": [] })), " ".repeat(1 << 20));
    let (error, _) = message(answered(Reply::new(200, long)).await);
    assert!(matches!(error, Error::Http { .. }), "{error:?}");
}

#[tokio::test]
async fn page_must_be_that_of_the_package() {
    let empty = success(&json!({ "list": [] })).to_string();
    let (error, _) = message(answered(Reply::new(200, empty)).await);
    assert!(
        matches!(&error, Error::NotFound(id) if *id == package()),
        "{error:?}"
    );

    let (error, _) =
        message(with_page(|page| page["identifier"] = "org.example.Game".into()).await);
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");

    let (error, _) =
        message(with_page(|page| page["identifier"] = "org.hunter2.game".into()).await);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
}

#[tokio::test]
async fn other_pages_do_not_hide_the_right_one() {
    let (result, _) = changed(Game::of_apk(APKS), |_, path, data| {
        if path == PAGE {
            let mut other = data["list"][0].clone();
            other["identifier"] = "org.example.other".into();
            other["button_flag"] = 2.into();
            other["download"] = Value::Null;
            data["list"].as_array_mut().unwrap().insert(0, other);
        }
    })
    .await;

    assert_eq!(result.unwrap().variants[0].version_code, Some(87));
}

#[tokio::test]
async fn every_page_of_the_package_must_offer_a_free_file() {
    for at in [0, 1] {
        for (flag, price) in [(2, "¥12"), (1, "¥12"), (3, ""), (0, "")] {
            let (result, requests) = changed(Game::of_apk(APKS), move |_, path, data| {
                if path == PAGE {
                    let mut second = data["list"][0].clone();
                    second["button_flag"] = flag.into();
                    second["price"]["taptap_current"] = price.into();
                    data["list"].as_array_mut().unwrap().insert(at, second);
                }
            })
            .await;
            let (error, _) = message(result);
            assert!(matches!(error, Error::Unsupported(_)), "{flag}: {error:?}");
            assert_eq!(requests, 1);
        }
    }
    let (result, _) = changed(Game::of_apk(APKS), |_, path, data| {
        if path == PAGE {
            let second = data["list"][0].clone();
            data["list"].as_array_mut().unwrap().push(second);
        }
    })
    .await;
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn game_without_a_free_file_is_unsupported() {
    for (flag, expected) in [
        (0, "no file"),
        (2, "isn't free"),
        (3, "pre-registered"),
        (4, "pre-registered"),
        (6, "only for iOS"),
        (7, "only for iOS"),
    ] {
        // The store can describe a file all the same.
        let result = with_page(move |page| page["button_flag"] = flag.into()).await;
        let (error, message) = message(result);
        assert!(matches!(error, Error::Unsupported(_)), "{flag}: {error:?}");
        assert!(message.contains(expected), "{flag}: {message}");
        assert!(message.contains(PACKAGE), "{flag}: {message}");
    }
    let (error, message) = message(
        with_page(|page| {
            page["button_flag"] = 0.into();
            page["uri"] = json!({ "google_play": "https://play.google.com/hunter2" });
        })
        .await,
    );
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    assert!(message.contains("only links to Google Play"), "{message}");
}

#[tokio::test]
async fn unknown_state_of_a_game_is_an_error() {
    for flag in [json!(8), json!(-1), json!("hunter2"), Value::Null] {
        let result = with_page(move |page| page["button_flag"] = flag.clone()).await;
        let (error, _) = message(result);
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
    }
}

#[tokio::test]
async fn game_must_be_known_to_be_free() {
    for price in ["", "0", "¥0", "$0.00"] {
        for flag in [1, 5] {
            let result = with_page(move |page| {
                page["button_flag"] = flag.into();
                page["price"]["taptap_current"] = price.into();
            });
            assert!(result.await.is_ok(), "{price}");
        }
    }
    for price in ["¥12", "¥0.01", "10", "hunter2", "¥", "¥１２", " "] {
        for flag in [1, 5] {
            let result = with_page(move |page| {
                page["button_flag"] = flag.into();
                page["price"]["taptap_current"] = price.into();
            });
            let (error, _) = message(result.await);
            assert!(matches!(error, Error::Unsupported(_)), "{price}: {error:?}");
        }
    }
    for price in [
        Value::Null,
        json!({}),
        json!({ "taptap_current": null }),
        json!(""),
    ] {
        let (error, _) = message(with_page(move |page| page["price"] = price.clone()).await);
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
    }
}

/// Changes to the description of a build that make it useless.
fn damages() -> Vec<(&'static str, Value)> {
    vec![
        ("/apk", Value::Null),
        ("/apk/size", 0.into()),
        ("/apk/size", (-1).into()),
        ("/apk/size", Value::Null),
        ("/apk/md5", "".into()),
        ("/apk/md5", SECRET.into()),
        ("/apk/md5", Value::Null),
        ("/apk/version_code", 0.into()),
        ("/apk/version_code", SECRET.into()),
        ("/apk/version_name", Value::Null),
    ]
}

#[tokio::test]
async fn malformed_description_of_an_apk_is_an_error() {
    let mut both = damages();
    both.push(("/apk_id", 0.into()));
    both.push(("/apk_id", (-1).into()));
    let game = Game {
        obbs: vec![("main.87.org.example.game.obb".into(), b"data".into())],
        ..Game::of_apk(APKS)
    };
    both.extend([
        ("/obbs/0/name", "".into()),
        ("/obbs/0/size", 0.into()),
        ("/obbs/0/md5", Value::Null),
    ]);
    let mut only_files = both.clone();
    only_files.extend([
        ("/apk/download", Value::Null),
        ("/apk/download", SECRET.into()),
        ("/apk/download", "ftp://hunter2/".into()),
        ("/obbs/0/download", Value::Null),
    ]);
    for (at, damages) in [(PAGE, both), (APK, only_files)] {
        for (pointer, value) in damages {
            let name = format!("{at} {pointer} {value}");
            let (result, _) = changed(game.clone(), move |_, path, data| {
                if path == at {
                    let build = match path {
                        PAGE => &mut data["list"][0]["download"],
                        _ => data,
                    };
                    *build.pointer_mut(pointer).unwrap() = value.clone();
                }
            })
            .await;
            let (error, message) = message(result);
            assert!(matches!(error, Error::Parse(_)), "{name}: {error:?}");
            // It is noticed before the answers are compared.
            assert!(!message.contains("contradict"), "{name}: {message}");
        }
    }
}

#[tokio::test]
async fn malformed_description_of_a_bundle_is_an_error() {
    let mut both = damages();
    both.extend([
        ("/aab_id", 0.into()),
        ("/splits/0/name", "".into()),
        ("/splits/0/name", format!("{PACKAGE}-87..apk").into()),
        ("/splits/1/size", 0.into()),
        ("/splits/1/md5", SECRET.into()),
    ]);
    let mut only_files = both.clone();
    only_files.extend([
        ("/aab_id", Value::Null),
        ("/apk/download", Value::Null),
        ("/splits/0/download", Value::Null),
    ]);
    for (at, damages) in [(BUNDLE_PAGE, both), (BUNDLE, only_files)] {
        for (pointer, value) in damages {
            let name = format!("{at} {pointer} {value}");
            let (result, _) = changed(Game::of_bundle(APKS), move |_, path, data| {
                if path == at {
                    let build = match path {
                        BUNDLE_PAGE => &mut data["app"]["download"],
                        _ => data,
                    };
                    *build.pointer_mut(pointer).unwrap() = value.clone();
                }
            })
            .await;
            let (error, message) = message(result);
            assert!(matches!(error, Error::Parse(_)), "{name}: {error:?}");
            // It is noticed before the answers are compared.
            assert!(!message.contains("contradict"), "{name}: {message}");
        }
    }
}

#[tokio::test]
async fn answer_with_files_but_no_apk_is_malformed() {
    let game = Game {
        obbs: vec![("main.87.org.example.game.obb".into(), b"data".into())],
        ..Game::of_bundle(APKS)
    };
    for list in ["splits", "obbs"] {
        let (result, _) = changed(game.clone(), move |_, path, data| {
            if path == BUNDLE {
                *data = json!({ "aab_id": 868_605, list: data[list] });
            }
        })
        .await;
        let (error, message) = message(result);
        // Without any file, there is no build for the ABI.
        assert!(matches!(error, Error::Parse(_)), "{list}: {error:?}");
        assert!(message.contains("APK"), "{list}: {message}");
    }
}

#[tokio::test]
async fn page_of_a_bundle_is_checked_again() {
    let with_app = |pointer: &'static str, value: Value| {
        changed(Game::of_bundle(APKS), move |_, path, data| {
            if path == BUNDLE_PAGE {
                *data["app"].pointer_mut(pointer).unwrap() = value.clone();
            }
        })
    };

    let (result, requests) = with_app("/identifier", "org.hunter2.game".into()).await;
    let (error, _) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert_eq!(requests, 2);

    for (pointer, value) in [
        ("/price/taptap_current", json!("$3")),
        ("/download", json!({})),
        ("/download", Value::Null),
    ] {
        let (result, requests) = with_app(pointer, value).await;
        let (error, _) = message(result);
        assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
        assert_eq!(requests, 2);
    }

    let (result, _) = with_app("/price", json!({})).await;
    let (error, _) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
}

#[tokio::test]
async fn store_for_china_is_not_asked_for_bundles() {
    let (server, mut store) = start(Game::of_bundle(APKS), |_, _, _| {}).await;
    store.region = TapTapRegion::Cn;

    let (error, _) = message(latest(&store).await);

    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    assert_eq!(paths(&server), [PAGE]);
}
