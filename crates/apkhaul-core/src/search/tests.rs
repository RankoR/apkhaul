use std::num::NonZeroU8;
use std::sync::Mutex;
use std::time::Duration;

use playhound::AppOverview;
use serde_json::{Value, json};

use super::{AppQuery, FoundApp, GooglePlaySearch, RETRY, count};
use crate::error::describe;
use crate::http::RetryPolicy;
use crate::tests::server::{Reply, Server, config};
use crate::{Error, Result};

fn query() -> AppQuery {
    AppQuery {
        name: "example".into(),
        limit: NonZeroU8::new(20).unwrap(),
        locale: "en".into(),
        region: "US".into(),
    }
}

/// Repeats a request twice, but almost without a pause.
const FAST: RetryPolicy = RetryPolicy {
    base_delay: Duration::from_millis(1),
    ..RETRY
};

fn google_play(toml: &str) -> GooglePlaySearch {
    GooglePlaySearch::build(&config(toml), FAST).unwrap()
}

/// A result of Google Play that has these fields instead of the usual ones.
fn app(fields: Value) -> AppOverview {
    let mut app = json!({
        "app_id": "org.example.app",
        "title": "App",
        "store_url": "https://play.google.com/store/apps/details?id=org.example.app",
        "developer": "Example",
        "installs_text": "1,000+",
        "is_free": true,
    });
    for (name, value) in fields.as_object().unwrap() {
        app[name] = value.clone();
    }
    serde_json::from_value(app).unwrap()
}

/// Searches with these answers, one for each request. Returns the requests too.
async fn search(answers: Vec<playhound::Result<Vec<AppOverview>>>) -> (Result<Vec<FoundApp>>, u32) {
    let answers = Mutex::new(answers.into_iter());
    let asked = Mutex::new(0);
    let ask = |_| {
        *asked.lock().unwrap() += 1;
        let answer = answers.lock().unwrap().next().unwrap();
        async { answer }
    };
    let result = google_play("").search_with(&query(), ask).await;
    (result, asked.into_inner().unwrap())
}

async fn found(fields: Value) -> FoundApp {
    let (found, _) = search(vec![Ok(vec![app(fields)])]).await;
    found.unwrap().remove(0)
}

#[tokio::test]
async fn results_have_the_order_of_google_play() {
    let other = json!({
        "app_id": "com.example.other",
        "title": "Other",
        "developer": null,
        "installs_text": null,
    });

    let (found, _) = search(vec![Ok(vec![app(other), app(json!({}))])]).await;

    assert_eq!(
        serde_json::to_value(found.unwrap()).unwrap(),
        json!([
            {"package_id": "com.example.other", "title": "Other", "developer": null, "installs": null},
            {"package_id": "org.example.app", "title": "App", "developer": "Example", "installs": 1000},
        ])
    );
}

#[tokio::test]
async fn paid_apps_are_left_out() {
    let answer = ["free", "paid", "unknown"].map(|name| {
        let is_free = match name {
            "free" => json!(true),
            "paid" => json!(false),
            _ => json!(null),
        };
        app(json!({"title": name, "is_free": is_free}))
    });

    let (found, _) = search(vec![Ok(answer.into())]).await;

    let titles: Vec<_> = found.unwrap().into_iter().map(|app| app.title).collect();
    assert_eq!(titles, ["free", "unknown"]);
}

#[tokio::test]
async fn texts_of_the_developer_are_cleaned() {
    let app =
        found(json!({"title": "A\u{1b}[2J\n  B\u{202e}", "developer": "C\u{e0041}\tD"})).await;

    assert_eq!(app.title, "A[2J B");
    assert_eq!(app.developer.as_deref(), Some("C D"));
    assert_eq!(
        found(json!({"developer": "\u{200b}"})).await.developer,
        None
    );
}

#[tokio::test]
async fn malformed_package_id_is_an_error() {
    for id in ["--output-dir", "example", "org.example.app/../x"] {
        let (found, _) = search(vec![Ok(vec![app(json!({})), app(json!({"app_id": id}))])]).await;

        assert!(matches!(found, Err(Error::Parse(_))), "{id}: {found:?}");
    }
}

#[test]
fn installs_are_read_in_every_language() {
    for (text, expected) in [
        ("0+", Some(0)),
        ("10,000,000,000+", Some(10_000_000_000)),
        ("1.000+", Some(1000)),
        ("1\u{a0}000\u{202f}000+", Some(1_000_000)),
        ("+10,000", Some(10_000)),
        ("\u{661}\u{66c}\u{660}\u{660}\u{665}+", Some(1005)),
        ("+\u{6f1}\u{6f0}\u{66c}\u{6f0}\u{6f9}\u{6f0}", Some(10_090)),
        ("\u{9e7}\u{9e6},\u{9e6}\u{9e6}\u{9e6}+", Some(10_000)),
        ("\u{96b}\u{966}\u{966}+", Some(500)),
        ("\u{1041},\u{1040}\u{1040}\u{1040}+", Some(1000)),
        // The digits alone would say something else.
        ("10M+", None),
        ("5 тыс.+", None),
        ("1½", None),
        ("+", None),
        ("", None),
        ("18446744073709551615", Some(u64::MAX)),
        ("18446744073709551616", None),
        ("99999999999999999999", None),
    ] {
        assert_eq!(count(text), expected, "{text}");
    }
}

#[tokio::test]
async fn no_result_is_not_an_error() {
    let (found, asked) = search(vec![Ok(Vec::new())]).await;

    assert_eq!(found.unwrap(), []);
    assert_eq!(asked, 1);
}

#[tokio::test]
async fn refusal_is_not_an_empty_result() {
    let long = Some(Duration::from_secs(600));
    let unexpected = playhound::Error::UnexpectedResponse {
        operation: "search",
        message: "no sections".into(),
    };
    for (error, kind, message) in [
        (
            playhound::Error::RateLimited { retry_after: long },
            "rate_limited",
            "retry after 600 s",
        ),
        (
            playhound::Error::Blocked,
            "blocked_by_anti_bot",
            "blocked by the anti-bot protection",
        ),
        (
            playhound::Error::HttpStatus { status: 403 },
            "http",
            "Google Play answered 403",
        ),
        (
            playhound::Error::RpcStatus {
                operation: "search",
                code: 7,
            },
            "parse",
            "permission denied",
        ),
        (unexpected, "parse", "no sections"),
    ] {
        let (found, asked) = search(vec![Err(error)]).await;

        let error = found.unwrap_err();
        assert_eq!(error.kind(), kind);
        assert!(describe(&error).contains(message), "{error:?}");
        assert_eq!(asked, 1);
    }
}

#[tokio::test]
async fn request_is_repeated_if_the_reason_can_pass() {
    let limited = || playhound::Error::RateLimited { retry_after: None };

    let (found, asked) = search(vec![Err(limited()), Err(limited()), Ok(Vec::new())]).await;
    found.unwrap();
    assert_eq!(asked, 3);

    let (found, asked) = search((0..3).map(|_| Err(limited())).collect()).await;
    assert!(matches!(found, Err(Error::RateLimited { .. })), "{found:?}");
    assert_eq!(asked, 3);
}

#[test]
fn request_is_for_free_apps_in_this_place() {
    let query = AppQuery {
        name: "two words".into(),
        limit: NonZeroU8::new(7).unwrap(),
        locale: "pt_BR".into(),
        region: "br".into(),
    };

    let request = format!("{:?}", query.request().unwrap());

    for part in ["\"two words\"", "limit: 7", "Free", "\"pt-br\"", "\"br\""] {
        assert!(request.contains(part), "{part}: {request}");
    }
}

#[tokio::test]
async fn malformed_query_is_an_error_without_a_request() {
    let blank = AppQuery {
        name: " \t".into(),
        ..query()
    };
    let locale = AppQuery {
        locale: "english".into(),
        ..query()
    };
    let region = AppQuery {
        region: "USA".into(),
        ..query()
    };
    query().validate().unwrap();
    for (query, message) in [
        (blank, "the name of the app is empty"),
        (locale, "invalid locale \"english\""),
        (region, "invalid country \"USA\""),
    ] {
        assert_eq!(query.validate().unwrap_err().to_string(), message);

        let ask = |_| async { panic!("it was asked") };
        let found = google_play("").search_with(&query, ask).await;

        assert_eq!(found.unwrap_err().to_string(), message);
    }
}

#[tokio::test]
async fn requests_go_through_the_proxy_or_fail() {
    for table in ["network", "stores.google-play"] {
        let proxy = Server::start(|_, _| Reply::new(502, "")).await;
        let port = proxy.url("").port().unwrap();
        let toml = format!("[{table}]\nproxy = 'http://me:hunter2@127.0.0.1:{port}'");
        let google_play = google_play(&toml);

        let error = google_play.search(&query()).await.unwrap_err();

        assert!(
            matches!(error, Error::Http { status: None, .. }),
            "{error:?}"
        );
        let requests = proxy.requests();
        assert_eq!(requests.len(), 3, "{requests:?}");
        for request in requests {
            assert_eq!(request.line, "CONNECT play.google.com:443");
            assert!(request.header("proxy-authorization").is_some());
        }
        for text in [
            format!("{error:?}"),
            describe(&error),
            format!("{google_play:?}"),
        ] {
            assert!(!text.contains("hunter2"), "{text}");
        }
    }
}

#[test]
fn options_for_the_network_apply() {
    let google_play = google_play(
        "[network]\nconnect_timeout_secs = 3\nread_timeout_secs = 4\n\
         [stores.google-play]\nmin_request_interval_ms = 1234",
    );

    let client = format!("{:?}", google_play.client);

    for part in [
        "connect_timeout: 3s",
        "request_timeout: 7s",
        "request_interval: Some(1.234s)",
    ] {
        assert!(client.contains(part), "{part}: {client}");
    }
}
