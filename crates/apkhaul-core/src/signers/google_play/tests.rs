use std::sync::Mutex;
use std::time::{Duration, Instant};

use playhound::{AppDetails, Locale};
use serde_json::{Value, json};

use super::{GooglePlaySigners, RETRY};
use crate::error::describe;
use crate::http::RetryPolicy;
use crate::model::{Checksum, PackageId};
use crate::signers::{SignerLookup, open};
use crate::tests::server::{Reply, Server, config};
use crate::{Error, Result};

fn package() -> PackageId {
    "org.example.app".parse().unwrap()
}

/// Repeats a request twice, but almost without a pause.
const FAST: RetryPolicy = RetryPolicy {
    base_delay: Duration::from_millis(1),
    ..RETRY
};

fn lookup(toml: &str) -> GooglePlaySigners {
    GooglePlaySigners::build(&config(toml), FAST).unwrap()
}

/// What Google Play says about an app, with these certificates.
fn app(certificates: Value) -> AppDetails {
    serde_json::from_value(json!({
        "app_id": "org.example.app",
        "title": "App",
        "store_url": "https://play.google.com/store/apps/details?id=org.example.app",
        "comments": [],
        "signing_certificates": certificates,
    }))
    .unwrap()
}

fn certificate(byte: &str) -> Value {
    json!({ "sha1": byte.repeat(20), "sha256": byte.repeat(32) })
}

fn missing() -> playhound::Error {
    playhound::Error::AppNotFound {
        app_id: "org.example.app".into(),
    }
}

fn failed() -> playhound::Error {
    playhound::Error::Transport {
        message: "reset".into(),
    }
}

/// Looks the app up with these answers, one for each request. Returns the countries that were asked too.
async fn look_up(
    lookup: &GooglePlaySigners,
    answers: Vec<playhound::Result<AppDetails>>,
) -> (Result<Vec<Checksum>>, Vec<String>) {
    let asked = Mutex::new(Vec::new());
    let answers = Mutex::new(answers.into_iter());
    let ask = |country: Locale| {
        asked
            .lock()
            .unwrap()
            .push(country.country.as_str().to_owned());
        let answer = answers.lock().unwrap().next().unwrap();
        async { answer }
    };
    let result = lookup.look_up(&package(), ask).await;
    (result, asked.into_inner().unwrap())
}

#[tokio::test]
async fn every_certificate_is_returned() {
    let answer = app(json!([certificate("aa"), certificate("bb")]));

    let (signers, asked) = look_up(&lookup(""), vec![Ok(answer)]).await;

    let expected = [Checksum::Sha256([0xaa; 32]), Checksum::Sha256([0xbb; 32])];
    assert_eq!(signers.unwrap(), expected);
    assert_eq!(asked, ["us"]);
}

#[tokio::test]
async fn unreadable_certificate_is_not_a_missing_app() {
    for certificates in [
        json!(null),
        json!([]),
        json!([{ "sha1": "", "sha256": "aa" }]),
        json!([certificate("aa"), { "sha1": "", "sha256": "" }]),
    ] {
        let (signers, _) = look_up(&lookup(""), vec![Ok(app(certificates.clone()))]).await;

        assert!(
            matches!(signers, Err(Error::Parse(_))),
            "{certificates}: {signers:?}"
        );
    }
}

#[tokio::test]
async fn app_that_one_country_does_not_have_is_looked_up_in_others() {
    let answer = Ok(app(json!([certificate("aa")])));

    let (signers, asked) = look_up(&lookup(""), vec![Err(missing()), answer]).await;

    assert_eq!(signers.unwrap(), [Checksum::Sha256([0xaa; 32])]);
    assert_eq!(asked, ["us", "de"]);
}

#[tokio::test]
async fn app_is_missing_only_if_every_country_says_so() {
    let lookup = lookup("");

    let (signers, asked) = look_up(&lookup, (0..3).map(|_| Err(missing())).collect()).await;
    assert!(matches!(signers, Err(Error::NotFound(_))), "{signers:?}");
    assert_eq!(asked, ["us", "de", "in"]);

    let refused = playhound::Error::HttpStatus { status: 400 };
    let (signers, _) = look_up(&lookup, vec![Err(missing()), Err(refused)]).await;
    assert!(
        matches!(
            signers,
            Err(Error::Http {
                status: Some(400),
                ..
            })
        ),
        "{signers:?}"
    );
}

#[tokio::test]
async fn request_is_repeated_if_the_reason_can_pass() {
    let limited = |retry_after| playhound::Error::RateLimited { retry_after };
    let unavailable = playhound::Error::HttpStatus { status: 502 };
    for error in [failed(), unavailable, limited(None)] {
        let answer = Ok(app(json!([certificate("aa")])));
        let answers = vec![Err(error.clone()), Err(error), answer];

        let (signers, asked) = look_up(&lookup(""), answers).await;

        assert_eq!(signers.unwrap(), [Checksum::Sha256([0xaa; 32])]);
        assert_eq!(asked, ["us", "us", "us"]);
    }
}

#[tokio::test]
async fn website_is_not_an_answer() {
    let page = || {
        let mut page = app(json!(null));
        page.from_web_page = true;
        page
    };

    let (signers, asked) = look_up(&lookup(""), (0..3).map(|_| Ok(page())).collect()).await;
    let error = signers.unwrap_err();
    assert!(
        matches!(error, Error::Http { status: None, .. }),
        "{error:?}"
    );
    assert_eq!(asked, ["us", "us", "us"]);

    let answer = Ok(app(json!([certificate("aa")])));
    let (signers, _) = look_up(&lookup(""), vec![Ok(page()), answer]).await;
    signers.unwrap();
}

#[tokio::test]
async fn request_is_not_repeated_in_vain() {
    let long = Some(Duration::from_secs(600));
    let unexpected = playhound::Error::UnexpectedResponse {
        operation: "app",
        message: "no list".into(),
    };
    for (error, kind, message) in [
        (
            playhound::Error::RateLimited { retry_after: long },
            "rate_limited",
            "retry after 600 s",
        ),
        (
            playhound::Error::HttpStatus { status: 400 },
            "http",
            "Google Play answered 400",
        ),
        (unexpected, "parse", "no list"),
    ] {
        let (signers, asked) = look_up(&lookup(""), vec![Err(error)]).await;

        let error = signers.unwrap_err();
        assert_eq!(error.kind(), kind);
        assert!(describe(&error).contains(message), "{error:?}");
        assert_eq!(asked, ["us"]);
    }
}

/// A proxy that refuses every connection.
async fn proxy() -> Server {
    Server::start(|_, _| Reply::new(502, "")).await
}

fn with_proxy(table: &str, proxy: &Server) -> String {
    let url = proxy.url("");
    let port = url.port().unwrap();
    format!("[{table}]\nproxy = 'http://me:hunter2@127.0.0.1:{port}'")
}

#[tokio::test]
async fn requests_go_through_the_proxy_or_fail() {
    for table in ["network", "stores.google-play"] {
        let proxy = proxy().await;
        let lookup = lookup(&with_proxy(table, &proxy));

        let error = lookup.signers(&package()).await.unwrap_err();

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
            format!("{lookup:?}"),
        ] {
            assert!(!text.contains("hunter2"), "{text}");
        }
    }
}

/// Looks the app up without ever getting an answer.
async fn wait_in_vain(lookup: &GooglePlaySigners) -> String {
    let result = lookup.look_up(&package(), |_| std::future::pending()).await;
    let error = result.unwrap_err();
    assert!(
        matches!(error, Error::Http { status: None, .. }),
        "{error:?}"
    );
    describe(&error)
}

#[tokio::test]
async fn lookup_after_a_slow_failure_has_less_time() {
    let mut lookup = lookup("");
    lookup.limit = Duration::from_millis(30);
    lookup.short_limit = Duration::from_millis(20);
    let answer = || Ok(app(json!([certificate("aa")])));

    // A fast failure changes nothing.
    let (signers, _) = look_up(&lookup, (0..3).map(|_| Err(failed())).collect()).await;
    signers.unwrap_err();
    for limit in ["30ms", "20ms", "20ms", "20ms", "20ms", "30ms", "20ms"] {
        let message = wait_in_vain(&lookup).await;
        assert!(message.contains(&format!("within {limit}")), "{message}");
    }

    // Google is still asked, and an answer brings the whole time back.
    look_up(&lookup, vec![answer()]).await.0.unwrap();
    let message = wait_in_vain(&lookup).await;
    assert!(message.contains("within 30ms"), "{message}");
}

#[tokio::test]
async fn time_limit_is_for_all_countries_together() {
    let mut lookup = lookup("");
    lookup.limit = Duration::from_millis(500);
    let ask = |_| async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Err(missing())
    };

    let result = lookup.look_up(&package(), ask).await;

    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
}

#[tokio::test]
async fn pauses_do_not_count_as_waiting_for_google() {
    const PAUSE: Duration = Duration::from_millis(200);
    let mut lookup = lookup("[stores.google-play]\nmin_request_interval_ms = 200");
    // At least half of it is waited.
    lookup.retry.base_delay = PAUSE * 3;
    let start = Instant::now();
    let answers = [missing(), failed(), missing(), missing()];
    let answers = Mutex::new(answers.into_iter());
    let ask = |_| {
        let answer = answers.lock().unwrap().next().unwrap();
        async { Err(answer) }
    };
    let mut used = Duration::ZERO;

    let app = lookup.ask_countries(ask, PAUSE, &mut used).await.unwrap();

    assert!(app.is_none());
    assert!(answers.lock().unwrap().next().is_none());
    assert!(start.elapsed() >= PAUSE * 3);
    assert!(used < PAUSE, "{used:?}");
}

#[test]
fn interval_also_applies_to_requests_that_the_client_adds() {
    let lookup = lookup("[stores.google-play]\nmin_request_interval_ms = 1234");

    let client = format!("{:?}", lookup.client);
    assert!(client.contains("1.234s"), "{client}");
}

#[test]
fn timeouts_are_those_of_the_configuration() {
    let network = "[network]\nconnect_timeout_secs = 3\nread_timeout_secs = 4";
    assert_eq!(lookup(network).limit, Duration::from_secs(7));

    let longest = i64::MAX;
    let network =
        format!("[network]\nconnect_timeout_secs = {longest}\nread_timeout_secs = {longest}");
    lookup(&network);
}

#[test]
fn configuration_can_turn_it_off() {
    assert!(open(&config("")).unwrap().is_some());
    assert!(
        open(&config("signers.google_play = false"))
            .unwrap()
            .is_none()
    );
}
