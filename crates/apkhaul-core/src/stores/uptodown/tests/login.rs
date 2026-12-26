use std::time::Duration;

use serde_json::json;

use super::{
    ARM64, Shop, Uptodown, abis, adapter, apk, at_first, builder, count, endpoints, failure,
    package, sdk, success, variants,
};
use crate::Error;
use crate::config::Secret;
use crate::model::ResolveQuery;
use crate::store::Store;
use crate::stores::uptodown::installation::Installation;
use crate::stores::uptodown::session::{CLIENT, CLIENT_VERSION, Endpoints, authorized, signature};
use crate::tests::server::{Reply, Request, Server, client, config};

fn shop() -> Shop {
    Shop::new(&[apk("1.0", 10, &[ARM64])])
}

/// A query that needs one device.
fn query() -> ResolveQuery {
    sdk(33, abis(&[ARM64]))
}

#[test]
fn signature_is_that_of_the_app() {
    // Computed with the `hmac` module of Python.
    let expected = "8daeff690bef9a2e04d0d7f438ecbf8aafbe830848b0e8290148f3c73e5151f6";
    assert_eq!(signature("1766620800"), expected);
}

#[test]
fn device_names_the_same_version_as_the_requests() {
    assert!(CLIENT.ends_with(&format!("({CLIENT_VERSION})")), "{CLIENT}");
}

#[test]
fn requests_are_encrypted() {
    let Endpoints { api, tracker } = Endpoints::new().unwrap();
    assert_eq!(api.as_str(), "https://www.uptodown.app/eapi");
    assert_eq!(tracker.as_str(), "https://t.uptodown.app/eapi");
    let config = config("");
    assert!(Uptodown::new(&config, &client(&config), None).is_ok());
}

/// The user has no account here, so this must not look as if they could correct something.
fn is_unauthorized(error: &Error) -> bool {
    matches!(
        error,
        Error::Http {
            status: Some(401),
            ..
        }
    )
}

#[tokio::test]
async fn parallel_queries_share_a_token_and_a_device() {
    // Slow enough that everyone would ask for one
    let slow = |target: &str, _: &Request| {
        let reply = Reply::new(200, json!({"token": "token-1"}).to_string());
        (target.contains("/auth/token")).then(|| reply.after(Duration::from_millis(50)))
    };
    let shop = Shop {
        token: 1.into(),
        ..shop().intercept(slow)
    };
    let (server, adapter) = shop.open().await;
    let (package, query) = (package(), query());
    let results = tokio::join!(
        adapter.resolve(&package, &query),
        adapter.resolve(&package, &query),
        adapter.resolve(&package, &query),
    );
    for result in [results.0, results.1, results.2] {
        assert_eq!(variants(result), [(10, vec![ARM64])]);
    }
    assert_eq!(count(&server, "/auth/token"), 1);
    assert_eq!(count(&server, "/tracker/"), 1);
}

#[tokio::test]
async fn expired_token_is_renewed() {
    for part in ["byPackagename", "/tracker/", "/versions?", "downloadUrl"] {
        let shop = shop().intercept(at_first(part, 1, Reply::new(401, "")));
        let (server, adapter) = shop.open().await;
        let result = adapter.resolve(&package(), &query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])], "{part}");
        assert_eq!(count(&server, "/auth/token"), 2);
        // The list is requested again after the registration of the device.
        let times = if part == "/versions?" { 3 } else { 2 };
        assert_eq!(count(&server, part), times);
        let requests = server.requests();
        let last = requests.last().unwrap();
        assert_eq!(last.header("authorization"), Some("Bearer token-2"));
    }
}

#[tokio::test]
async fn token_is_renewed_once() {
    let (server, adapter) = shop()
        .answering("byPackagename", Reply::new(401, "secret"))
        .open()
        .await;
    let error = adapter.resolve(&package(), &query()).await.unwrap_err();
    assert!(is_unauthorized(&error), "{error:?}");
    assert!(!format!("{error:?}").contains("token-"), "{error:?}");
    assert_eq!(count(&server, "/auth/token"), 2);
    assert_eq!(count(&server, "byPackagename"), 2);
}

#[tokio::test]
async fn each_login_has_an_identifier_of_its_own() {
    let (server, first) = shop().open().await;
    let second = adapter(&server);
    for adapter in [&first, &second] {
        // The mock accepts only the newest token.
        adapter.resolve(&package(), &query()).await.unwrap();
    }
    let requests = server.requests();
    let logins = requests.iter().filter(|it| it.line.contains("/auth/token"));
    let logins: Vec<_> = logins.map(|it| &it.line).collect();
    assert_eq!(logins.len(), 2);
    assert_ne!(logins[0], logins[1]);
}

#[tokio::test]
async fn refused_signature_is_an_error() {
    let (server, adapter) = shop()
        .answering("/auth/token", Reply::new(401, ""))
        .open()
        .await;
    let error = adapter.resolve(&package(), &query()).await.unwrap_err();
    assert!(is_unauthorized(&error), "{error:?}");
    assert!(error.to_string().contains("update"), "{error}");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn unusable_token_is_an_error() {
    let answers = [
        Reply::new(200, "secret"),
        Reply::new(200, "{}"),
        Reply::new(200, r#"{"token": 1234567}"#),
        Reply::new(200, r#"{"token": "secret\n"}"#),
        Reply::new(200, r#"{"token": "secret täuschung"}"#),
    ];
    for answer in answers {
        let shop = shop().answering("/auth/token", answer.clone());
        let error = shop.resolve(&query()).await.unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("1234567"), "{text}");
    }
    let shop = shop().answering("/auth/token", failure(400, -51));
    let result = shop.resolve(&query()).await;
    assert!(
        matches!(
            result,
            Err(Error::Http {
                status: Some(400),
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn outdated_client_is_an_error_without_a_retry() {
    let outdated = json!({"success": 0, "errorCode": 526, "errorMsg": "secret"}).to_string();
    for part in ["/auth/token", "byPackagename", "/tracker/", "/versions?"] {
        let shop = shop().answering(part, Reply::new(526, outdated.clone()));
        let (server, adapter) = shop.open().await;
        let error = adapter.resolve(&package(), &query()).await.unwrap_err();
        assert!(
            matches!(
                &error,
                Error::Http { status: Some(526), message, source: None }
                    if message.contains("apkhaul needs an update")
            ),
            "{error:?}"
        );
        assert_eq!(count(&server, part), 1, "{part}");
    }
}

#[tokio::test]
async fn credentials_dont_follow_a_redirect() {
    let other = Server::start(|_, _| Reply::new(200, r#"{"token":"token-1"}"#)).await;
    for part in ["/auth/token", "byPackagename", "/tracker/", "downloadUrl"] {
        for status in [302, 307, 308] {
            let reply = Reply::new(status, "").with("location", other.url("/secret"));
            let error = shop().answering(part, reply).resolve(&query()).await;
            let error = error.unwrap_err();
            assert!(
                matches!(error, Error::Http { status: Some(found), .. } if found == status),
                "{part}: {error:?}"
            );
            assert!(!format!("{error:?}").contains("secret"), "{error:?}");
        }
    }
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn blocks_are_reported() {
    for part in ["/auth/token", "byPackagename", "/tracker/", "/versions?"] {
        let page = Reply::new(403, "<html>").with("cf-mitigated", "challenge");
        let result = shop().answering(part, page).resolve(&query()).await;
        assert!(matches!(result, Err(Error::BlockedByAntiBot)), "{result:?}");

        let page = Reply::new(429, "").with("retry-after", 100);
        let result = shop().answering(part, page).resolve(&query()).await;
        assert!(
            matches!(result, Err(Error::RateLimited { .. })),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn failure_of_the_server_is_retried() {
    for part in ["/auth/token", "byPackagename", "/tracker/", "/versions?"] {
        let shop = shop().intercept(at_first(part, 2, Reply::new(503, "")));
        let result = shop.resolve(&query()).await;
        assert_eq!(variants(result), [(10, vec![ARM64])], "{part}");
    }
}

#[test]
fn request_is_logged_without_the_token() {
    let request = reqwest::Client::new().get("https://example.org/path");
    let token: Secret = "token-1".parse().unwrap();
    let request = authorized(request, &token).unwrap();
    let text = format!("{request:?}");
    assert!(text.contains("authorization"), "{text}");
    assert!(!text.contains("token-1"), "{text}");
    let request = request.build().unwrap();
    assert_eq!(request.headers()["authorization"], "Bearer token-1");
}

#[tokio::test]
async fn debug_output_has_no_token() {
    let (_server, adapter) = shop().open().await;
    adapter.resolve(&package(), &query()).await.unwrap();
    let text = format!("{adapter:?}");
    assert!(text.contains("Session"), "{text}");
    assert!(!text.contains("token-1"), "{text}");
}

#[tokio::test]
async fn proxy_is_used_for_every_request() {
    let server = Server::start(|_, _| success(&json!({}))).await;
    let proxy = Server::start(|_, _| Reply::new(401, "")).await;
    let address = proxy.url("");
    let config = config(&format!("[network]\nproxy = \"{address}\""));
    let client = client(&config);
    let installation = Installation::new(None);
    let store = Uptodown::build(
        endpoints(&server),
        builder(),
        &config,
        &client,
        installation,
    );
    let result = store.unwrap().resolve(&package(), &query()).await;
    let error = result.unwrap_err();
    assert!(is_unauthorized(&error), "{error:?}");
    assert!(server.requests().is_empty());
    assert_eq!(proxy.requests().len(), 1);
}
