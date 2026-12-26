use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::super::auth::{
    auth_token_request, exchange_at, exchange_oauth_token, request_auth_token,
};
use super::super::proto::{AndroidCheckinRequest, UploadDeviceConfigRequest};
use super::*;
use crate::Error;
use crate::config::Secret;
use crate::model::Abi;
use crate::tests::log::Log;

const LOGIN: [&str; 4] = ["/checkin", "/fdfe/uploadDeviceConfig", "/auth", "/fdfe/toc"];
const SEARCH: [&str; 4] = [
    "/fdfe/details",
    "/fdfe/purchase",
    "/fdfe/delivery",
    "/files/base.apk",
];

fn auth_required(result: Result<ResolvedRelease>) -> String {
    match result {
        Err(Error::AuthRequired(message)) => message,
        other => panic!("expected AuthRequired, got {other:?}"),
    }
}

async fn login_error(call: &'static str, reply: Reply) -> Error {
    let result = resolve_if(call, reply, AAS, &ResolveQuery::default()).await;
    let error = result.unwrap_err();
    let json = serde_json::to_string(&error).unwrap();
    assert!(!format!("{error:?} {error} {json}").contains(SECRET));
    error
}

#[tokio::test]
async fn aas_token_is_exchanged_during_the_login() {
    let server = google(|_, _| None).await;
    let store = store(&server, &format!("{AAS}\ntimezone = 'Europe/Berlin'"));

    resolve(&store).await.unwrap();

    assert_eq!(paths(&server), [LOGIN, SEARCH].concat());
    let requests = server.requests();
    let [checkin, upload, auth, toc, details, ..] = &requests[..] else {
        panic!("{requests:?}");
    };
    let message = AndroidCheckinRequest::decode(&checkin.body).unwrap();
    let device = store.devices.for_query(&[], None).unwrap();
    assert_eq!(message.locale.as_deref(), Some("en_US"));
    assert_eq!(message.time_zone.as_deref(), Some("Europe/Berlin"));
    assert_eq!(message.version, Some(3));
    assert_eq!(message.device_configuration, Some(device.configuration()));
    let build = message.checkin.unwrap().build.unwrap();
    // Unix time in seconds.
    assert!((1_700_000_000..10_000_000_000).contains(&build.timestamp.unwrap()));
    assert_eq!(build.device.as_deref(), Some("bluejay"));
    let message = UploadDeviceConfigRequest::decode(&upload.body).unwrap();
    assert_eq!(message.device_configuration, Some(device.configuration()));

    // The token must not be in the URL.
    assert_eq!(auth.line, "POST /auth");
    let form = fields(&auth.body);
    for field in [
        ("Email", "me@example.com"),
        ("Token", "aas_et/hunter2"),
        ("androidId", "f123456789abcdef"),
        ("app", "com.android.vending"),
        (
            "service",
            "oauth2:https://www.googleapis.com/auth/googleplay",
        ),
        ("sdk_version", "37"),
        ("google_play_services_version", "251333035"),
    ] {
        assert!(form.contains(&(field.0.into(), field.1.into())), "{form:?}");
    }
    for request in [checkin, auth] {
        let agent = request.header("user-agent");
        assert_eq!(agent, Some("GoogleAuth/1.4 (bluejay CP4A.261205.008.B2)"));
        assert_eq!(request.header("app"), Some("com.google.android.gms"));
    }
    assert_eq!(auth.header("device"), Some("f123456789abcdef"));

    for (request, authorization, config, cookie) in [
        (checkin, None, None, None),
        (upload, None, None, None),
        (
            toc,
            Some("Bearer ya29.hunter2"),
            Some("config-hunter2"),
            None,
        ),
        (
            details,
            Some("Bearer ya29.hunter2"),
            Some("config-hunter2"),
            Some("cookie-hunter2"),
        ),
    ] {
        assert_eq!(request.header("authorization"), authorization);
        assert_eq!(request.header("x-dfe-device-config-token"), config);
        assert_eq!(request.header("x-dfe-cookie"), cookie);
    }
    let agent = details.header("user-agent").unwrap();
    assert!(agent.starts_with("Android-Finsky/45.8.21-31 [0] [PR] 747433787 (api=3,"));
    for (name, value) in [
        ("x-dfe-device-id", "f123456789abcdef"),
        (
            "x-dfe-device-checkin-consistency-token",
            "consistency-hunter2",
        ),
        ("x-dfe-client-id", "am-android-google"),
        ("x-dfe-userlanguages", "en_US"),
        ("accept-language", "en-US"),
    ] {
        assert_eq!(details.header(name), Some(value));
    }
    for name in ["x-dfe-encoded-targets", "x-dfe-phenotype"] {
        assert!(details.header(name).unwrap().len() > 400);
    }
}

#[tokio::test]
async fn auth_token_of_the_user_skips_the_exchange() {
    let server = google(|_, _| None).await;

    resolve(&store(&server, AUTH)).await.unwrap();

    let calls = [LOGIN[0], LOGIN[1], LOGIN[3]];
    assert_eq!(paths(&server)[..3], calls);
    for call in &calls[1..] {
        let request = request_to(&server, call, 0);
        let expected = Some("Bearer ya29.hunter2-own");
        assert_eq!(request.header("authorization"), expected);
    }
}

#[tokio::test]
async fn aas_token_is_preferred_to_an_auth_token() {
    let server = google(|_, _| None).await;

    resolve(&store(&server, &format!("{AAS}\n{AUTH}")))
        .await
        .unwrap();

    let toc = request_to(&server, "/fdfe/toc", 0);
    assert_eq!(toc.header("authorization"), Some("Bearer ya29.hunter2"));
}

#[tokio::test]
async fn missing_credentials_are_reported_before_any_request() {
    for (lines, hint) in [
        ("", "GOOGLE_AAS_TOKEN"),
        ("email = 'me@example.com'", "GOOGLE_AUTH_TOKEN"),
        ("aas_token = 'aas_et/hunter2'", "GOOGLE_EMAIL"),
        ("email = ''\naas_token = 'aas_et/hunter2'", "GOOGLE_EMAIL"),
    ] {
        let server = google(|_, _| None).await;
        let message = auth_required(resolve(&store(&server, lines)).await);
        assert!(message.contains(hint), "{message}");
        assert!(message.contains("[stores.google-play]"), "{message}");
        assert!(!message.contains("example.com"), "{message}");
        assert!(server.requests().is_empty());
    }
}

#[tokio::test]
async fn login_is_reused_for_the_same_device_only() {
    let server = google(|_, _| None).await;
    let store = store(&server, AAS);
    let logins = || paths(&server).iter().filter(|it| *it == "/checkin").count();

    let (first, second) = tokio::join!(resolve(&store), resolve(&store));
    first.unwrap();
    second.unwrap();
    assert_eq!(logins(), 1);

    let queries = [
        ResolveQuery {
            abis: vec![Abi::Arm64V8a],
            ..ResolveQuery::default()
        },
        ResolveQuery {
            target_sdk: Some(30),
            ..ResolveQuery::default()
        },
        ResolveQuery {
            locale: Some("de-DE".into()),
            ..ResolveQuery::default()
        },
    ];
    for (number, query) in (2..).zip(&queries) {
        for _ in 0..2 {
            resolve_with(&store, query).await.unwrap();
        }
        assert_eq!(logins(), number);
    }
}

#[tokio::test]
async fn expired_login_is_renewed_once() {
    let expired = Arc::new(AtomicBool::new(false));
    let server = google({
        let expired = Arc::clone(&expired);
        move |_, request| {
            let refuses = path(request) == "/fdfe/details" && expired.load(Ordering::SeqCst);
            refuses.then(|| refusal(401, "DF-DFERH-01"))
        }
    })
    .await;
    let store = store(&server, AAS);
    let logins = || paths(&server).iter().filter(|it| *it == "/checkin").count();
    resolve(&store).await.unwrap();

    // The new login doesn't help either, so there is no third one.
    expired.store(true, Ordering::SeqCst);
    let message = auth_required(resolve(&store).await);
    assert!(message.contains("expired"), "{message}");
    assert_eq!(logins(), 2);

    let requests = server.requests().len();
    assert_eq!(auth_required(resolve(&store).await), message);
    assert_eq!(server.requests().len(), requests);
}

#[tokio::test]
async fn expired_auth_token_of_the_user_is_not_tried_again() {
    let server = google(|number, request| {
        let is_second_query = path(request) == "/fdfe/details" && number > LOGIN.len();
        is_second_query.then(|| refusal(401, ""))
    })
    .await;
    let store = store(&server, AUTH);
    resolve(&store).await.unwrap();

    for _ in 0..2 {
        auth_required(resolve(&store).await);
    }

    let calls = [&[LOGIN[0], LOGIN[1], LOGIN[3]][..], &SEARCH, &SEARCH[..1]].concat();
    assert_eq!(paths(&server), calls);
}

#[tokio::test]
async fn rejected_login_is_not_repeated() {
    for (call, reply, calls) in [
        ("/auth", Reply::new(403, "Error=BadAuthentication"), 3),
        ("/fdfe/toc", toc(terms()), 4),
    ] {
        let server = google(move |_, request| (path(request) == call).then(|| reply.clone())).await;
        let store = store(&server, AAS);
        let (first, second) = tokio::join!(resolve(&store), resolve(&store));
        let message = auth_required(first);
        assert_eq!(auth_required(second), message);
        assert_eq!(auth_required(resolve(&store).await), message);
        assert_eq!(paths(&server), LOGIN[..calls]);
    }
}

#[tokio::test]
async fn login_that_failed_for_another_reason_is_repeated() {
    for (reply, kind) in [
        (page(403), "blocked_by_anti_bot"),
        (Reply::new(403, "Error=ServiceUnavailable"), "http"),
        (Reply::new(200, "Error=ServiceUnavailable"), "http"),
        (Reply::new(403, "Error=NeedsBrowser"), "auth_required"),
        (Reply::new(403, ""), "auth_required"),
        // From the proxy.
        (Reply::new(407, ""), "auth_required"),
    ] {
        let server = google(move |number, _| (number == 2).then(|| reply.clone())).await;
        let store = store(&server, AAS);

        assert_eq!(resolve(&store).await.unwrap_err().kind(), kind);
        resolve(&store).await.unwrap();
    }
}

#[tokio::test]
async fn session_survives_a_refusal_of_the_proxy() {
    for (lines, login) in [(AAS, 4), (AUTH, 3)] {
        // The second query fails at once.
        let refused = login + SEARCH.len();
        let server =
            google(move |number, _| (number == refused).then(|| Reply::new(407, ""))).await;
        let store = store(&server, lines);
        resolve(&store).await.unwrap();

        let message = auth_required(resolve(&store).await);
        assert!(message.contains("proxy"), "{message}");
        resolve(&store).await.unwrap();

        let calls = [&SEARCH[..], &SEARCH[..1], &SEARCH].concat();
        assert_eq!(paths(&server)[login..], calls);
    }
}

#[tokio::test]
async fn parallel_queries_renew_an_expired_login_once() {
    let expired = Arc::new(AtomicBool::new(false));
    let refusals = AtomicU32::new(0);
    let server = google({
        let expired = Arc::clone(&expired);
        move |_, request| {
            let is_expired = expired.load(Ordering::SeqCst);
            let is_old = request.header("authorization") == Some("Bearer ya29.hunter2");
            match path(request) {
                "/auth" if is_expired => Some(Reply::new(200, "Auth=ya29.hunter2-new")),
                // The later ones arrive when the first query has a new login already.
                "/fdfe/details" if is_expired && is_old => {
                    let number = refusals.fetch_add(1, Ordering::SeqCst);
                    Some(refusal(401, "").after(Duration::from_millis(300) * number))
                }
                _ => None,
            }
        }
    })
    .await;
    let store = store(&server, AAS);
    resolve(&store).await.unwrap();
    expired.store(true, Ordering::SeqCst);

    let results = tokio::join!(resolve(&store), resolve(&store), resolve(&store));

    for result in [results.0, results.1, results.2] {
        result.unwrap();
    }
    let calls = paths(&server);
    let count = |call: &str| calls.iter().filter(|it| *it == call).count();
    assert_eq!(count("/checkin"), 2);
    // One at first, three with the old login, and three with the new one.
    assert_eq!(count("/fdfe/details"), 7);
}

#[tokio::test]
async fn headers_with_credentials_are_marked_as_secret() {
    let server = google(|_, _| None).await;
    let store = store(&server, AAS);
    let device = store.devices.for_query(&[], None).unwrap();

    let (session, _) = store.log_in(&device, "en_US").await.unwrap();

    let request = session.request(reqwest::Method::GET, "toc", &[]).unwrap();
    let headers = request.build().unwrap().headers().clone();
    for name in [
        "authorization",
        "x-dfe-cookie",
        "x-dfe-device-id",
        "x-dfe-device-config-token",
        "x-dfe-device-checkin-consistency-token",
    ] {
        assert!(headers[name].is_sensitive(), "{name}");
    }
    assert!(!format!("{headers:?}").contains(SECRET));

    let token = "aas_et/hunter2".parse().unwrap();
    let request = auth_token_request(&store.api, &device, "abc", "me@example.com", &token);
    let request = request.unwrap().build().unwrap();
    assert!(request.headers()["device"].is_sensitive());
}

#[tokio::test]
async fn expired_login_is_replaced_by_a_working_one() {
    let refused = AtomicBool::new(false);
    let server = google(move |number, request| {
        let is_second_query = path(request) == "/fdfe/details" && number > LOGIN.len();
        (is_second_query && !refused.swap(true, Ordering::SeqCst)).then(|| refusal(401, ""))
    })
    .await;
    let store = store(&server, AAS);

    resolve(&store).await.unwrap();
    resolve(&store).await.unwrap();

    let calls = [&LOGIN[..], &SEARCH, &SEARCH[..1], &LOGIN, &SEARCH].concat();
    assert_eq!(paths(&server), calls);
}

fn terms() -> TocResponse {
    TocResponse {
        tos_content: Some("terms".into()),
        tos_token: Some("tos+hunter2".into()),
        ..accepted()
    }
}

#[tokio::test]
async fn terms_are_not_accepted_unasked() {
    for toc_response in [
        terms(),
        TocResponse {
            tos_token: None,
            ..terms()
        },
        TocResponse {
            tos_content: None,
            ..terms()
        },
    ] {
        let server = google(move |_, request| {
            (path(request) == "/fdfe/toc").then(|| toc(toc_response.clone()))
        })
        .await;

        let message = auth_required(resolve(&store(&server, AAS)).await);

        assert!(message.contains("`accept_tos`"), "{message}");
        assert!(message.contains("https://play.google.com/about/play-terms/"));
        assert_eq!(paths(&server), LOGIN);
    }
}

#[tokio::test]
async fn terms_are_accepted_if_configured() {
    let accepts = Arc::new(AtomicBool::new(false));
    let server = google(move |_, request| match path(request) {
        "/fdfe/acceptTos" => {
            accepts.store(true, Ordering::SeqCst);
            None
        }
        "/fdfe/toc" if !accepts.load(Ordering::SeqCst) => Some(toc(terms())),
        _ => None,
    })
    .await;

    let store = store(&server, &format!("{AAS}\naccept_tos = true"));
    resolve(&store).await.unwrap();

    let calls = [&LOGIN[..], &["/fdfe/acceptTos", "/fdfe/toc"], &SEARCH].concat();
    assert_eq!(paths(&server), calls);
    let request = request_to(&server, "/fdfe/acceptTos", 0);
    assert_eq!(request.line, "POST /fdfe/acceptTos");
    assert_eq!(request.body, b"tost=tos%2Bhunter2&toscme=false");
    let kind = request.header("content-type");
    assert_eq!(kind, Some("application/x-www-form-urlencoded"));
}

#[tokio::test]
async fn terms_that_stay_unaccepted_end_the_login() {
    let lines = format!("{AAS}\naccept_tos = true");
    let query = ResolveQuery::default();

    let result = resolve_if("/fdfe/toc", toc(terms()), &lines, &query).await;
    let message = auth_required(result);
    assert!(message.contains("again"), "{message}");

    let without_token = TocResponse {
        tos_token: None,
        ..terms()
    };
    let result = resolve_if("/fdfe/toc", toc(without_token), &lines, &query).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
}

#[tokio::test]
async fn incomplete_answers_end_the_login() {
    for (call, reply) in [
        ("/checkin", protobuf(&AndroidCheckinResponse::default())),
        (
            "/checkin",
            protobuf(&AndroidCheckinResponse {
                android_id: Some(0),
                ..checkin()
            }),
        ),
        (
            "/checkin",
            protobuf(&AndroidCheckinResponse {
                device_checkin_consistency_token: Some("hunter2\n".into()),
                ..checkin()
            }),
        ),
        ("/checkin", Reply::new(200, "hunter2")),
        ("/fdfe/uploadDeviceConfig", configured(None)),
        ("/fdfe/uploadDeviceConfig", configured(Some("hunter2\n"))),
        ("/fdfe/uploadDeviceConfig", payload(Payload::default())),
        ("/fdfe/toc", payload(Payload::default())),
        ("/fdfe/toc", toc(TocResponse::default())),
        ("/fdfe/toc", Reply::new(200, "hunter2")),
        ("/auth", Reply::new(200, "")),
        ("/auth", Reply::new(200, "Token=hunter2\nhunter2")),
        ("/auth", Reply::new(200, "Auth=")),
        ("/auth", Reply::new(200, "Auth=hunter2 hunter2")),
        ("/auth", Reply::new(200, b"Auth=hunter2\xff".as_slice())),
    ] {
        let error = login_error(call, reply).await;
        assert!(matches!(error, Error::Parse(_)), "{call}: {error:?}");
    }
}

#[tokio::test]
async fn consistency_token_is_optional() {
    let checkin = protobuf(&AndroidCheckinResponse {
        device_checkin_consistency_token: None,
        ..checkin()
    });

    let result = resolve_if("/checkin", checkin, AAS, &ResolveQuery::default()).await;

    result.unwrap();
}

#[tokio::test]
async fn rejected_credentials_are_an_auth_failure() {
    for (call, reply, reason) in [
        (
            "/auth",
            Reply::new(403, "Error=BadAuthentication"),
            "wrong, expired",
        ),
        (
            "/auth",
            Reply::new(403, "Error=hunter2\nUrl=https://example.com/hunter2"),
            "in a browser",
        ),
        (
            "/auth",
            Reply::new(403, "Error=NeedsBrowser\nUrl=https://example.com/hunter2"),
            "in a browser (NeedsBrowser)",
        ),
        ("/auth", Reply::new(403, "hunter2"), "in a browser"),
        ("/auth", Reply::new(401, "hunter2"), "in a browser"),
        (
            "/auth",
            Reply::new(200, "Error=BadAuthentication\nAuth=hunter2"),
            "wrong, expired",
        ),
        ("/fdfe/toc", refusal(401, "hunter2"), "expired"),
        ("/fdfe/toc", refusal(403, "hunter2"), "log in"),
        ("/fdfe/uploadDeviceConfig", refusal(403, ""), "log in"),
    ] {
        let error = login_error(call, reply).await;
        assert!(matches!(error, Error::AuthRequired(_)), "{call}: {error:?}");
        assert!(error.to_string().contains(reason), "{call}: {error}");
    }
}

#[tokio::test]
async fn check_in_has_no_credentials_that_could_be_rejected() {
    let error = login_error("/checkin", Reply::new(401, "hunter2")).await;

    let is_failure = matches!(
        error,
        Error::Http {
            status: Some(401),
            ..
        }
    );
    assert!(is_failure, "{error:?}");
}

#[tokio::test]
async fn blocks_and_limits_during_the_login_are_reported_as_such() {
    for call in LOGIN {
        for status in [200, 403] {
            let error = login_error(call, page(status)).await;
            assert!(
                matches!(error, Error::BlockedByAntiBot),
                "{call}: {error:?}"
            );
        }
        let error = login_error(call, Reply::new(429, "hunter2")).await;
        assert!(matches!(error, Error::RateLimited { .. }), "{error:?}");
        for reply in [page(404), Reply::new(400, "hunter2"), Reply::new(500, "")] {
            let error = login_error(call, reply).await;
            assert!(
                matches!(
                    error,
                    Error::Http {
                        status: Some(_),
                        ..
                    }
                ),
                "{error:?}"
            );
        }
    }
    for (call, status) in [
        ("/checkin", 403),
        ("/fdfe/toc", 404),
        ("/fdfe/uploadDeviceConfig", 404),
    ] {
        let error = login_error(call, refusal(status, "hunter2")).await;
        assert!(
            matches!(error, Error::Http { status: Some(actual), .. } if actual == status),
            "{call}: {error:?}"
        );
    }
}

#[tokio::test]
async fn login_is_never_redirected() {
    let other = Server::start(|_, _| Reply::new(200, "")).await;
    let target = other.url("/");
    for call in [&LOGIN[..], &SEARCH[..3]].concat() {
        for status in [302, 307, 308] {
            let reply = Reply::new(status, "").with("location", &target);
            let error = login_error(call, reply).await;
            assert!(
                matches!(error, Error::Http { status: Some(actual), .. } if actual == status),
                "{call}: {error:?}"
            );
        }
    }
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn login_survives_a_passing_failure() {
    let server = google(|number, _| match number {
        0 | 2 => Some(Reply::new(503, "")),
        4 | 6 => Some(Reply::hang_up()),
        _ => None,
    })
    .await;

    resolve(&store(&server, AAS)).await.unwrap();

    let twice = LOGIN.map(|call| [call; 2]).concat();
    assert_eq!(paths(&server), [twice, SEARCH.to_vec()].concat());
}

async fn exchange(server: &Server) -> Result<Secret> {
    let token = "oauth2_4/hunter2".parse().unwrap();
    let config = options("max_concurrent_requests = 1");
    let endpoint = server.url("/");
    exchange_at(endpoint, builder, &config, "a+b@example.com", &token).await
}

#[tokio::test]
async fn oauth_token_is_exchanged_for_an_aas_token() {
    let server = Server::start(|_, _| Reply::new(200, "Token=aas_et/hunter2=\nAuth=x")).await;

    assert_eq!(exchange(&server).await.unwrap().expose(), "aas_et/hunter2=");

    let request = &server.requests()[0];
    assert_eq!(request.line, "POST /auth");
    assert_eq!(request.header("user-agent"), Some(""));
    assert_eq!(request.header("app"), Some("com.google.android.gms"));
    let form = fields(&request.body);
    for field in [
        ("Email", "a+b@example.com"),
        ("Token", "oauth2_4/hunter2"),
        ("service", "ac2dm"),
        ("add_account", "1"),
        ("ACCESS_TOKEN", "1"),
    ] {
        assert!(form.contains(&(field.0.into(), field.1.into())), "{form:?}");
    }
}

#[tokio::test]
async fn oauth_token_is_sent_only_once() {
    let other = Server::start(|_, _| Reply::new(200, "Token=x")).await;
    let redirect = Reply::new(307, "").with("location", other.url("/"));
    for (reply, kind) in [
        (Reply::hang_up(), "http"),
        (Reply::new(503, "hunter2"), "http"),
        (Reply::new(429, "hunter2"), "rate_limited"),
        (Reply::new(403, "Error=BadAuthentication"), "auth_required"),
        (Reply::new(401, "hunter2"), "auth_required"),
        (Reply::new(200, "Auth=hunter2"), "parse"),
        (page(200), "blocked_by_anti_bot"),
        (page(403), "blocked_by_anti_bot"),
        (redirect, "http"),
    ] {
        let server = Server::start(move |_, _| reply.clone()).await;
        let error = exchange(&server).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{error:?}");
        assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
        assert!(!format!("{error:?}").contains("example.com"), "{error:?}");
        assert_eq!(server.requests().len(), 1);
    }
    assert!(other.requests().is_empty());
}

/// Protocols that a client offers with ALPN when it connects for a request to this URL.
async fn offered_protocols(request: impl AsyncFnOnce(Url)) -> Option<Vec<String>> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut acceptor = rustls::server::Acceptor::default();
        let mut buffer = [0; 1024];
        loop {
            let length = stream.read(&mut buffer).await.unwrap();
            assert_ne!(length, 0);
            assert_eq!(acceptor.read_tls(&mut &buffer[..length]).unwrap(), length);
            if let Some(accepted) = acceptor.accept().ok().unwrap() {
                let protocols = accepted.client_hello().alpn()?;
                let name = |it: &[u8]| String::from_utf8(it.to_vec()).unwrap();
                return Some(protocols.map(name).collect());
            }
        }
    });
    request(url.parse().unwrap()).await;
    let server = timeout(Duration::from_secs(10), server).await;
    server.expect("the client didn't connect").unwrap()
}

#[tokio::test]
async fn only_the_sign_in_goes_without_alpn() {
    let config = options(AAS);
    let token = "hunter2".parse().unwrap();

    let offered = offered_protocols(async |url| {
        let store = build(&url, &config).unwrap();
        let device = store.devices.for_query(&[], None).unwrap();
        let result = request_auth_token(&store.api, &device, "abc", "me@example.com", &token);
        result.await.unwrap_err();
    });
    assert_eq!(offered.await, None);

    let offered = offered_protocols(async |url| {
        let result = exchange_at(url, builder, &config, "me@example.com", &token);
        result.await.unwrap_err();
    });
    assert_eq!(offered.await, None);

    let offered = offered_protocols(async |url| {
        resolve(&build(&url, &config).unwrap()).await.unwrap_err();
    });
    assert_eq!(offered.await.unwrap(), ["h2", "http/1.1"]);
}

#[tokio::test]
async fn nothing_secret_is_logged() {
    let (log, _guards) = Log::start();
    let server = google(|number, _| (number == 5).then(|| Reply::new(503, ""))).await;

    let release = resolve(&store(&server, AAS)).await.unwrap();

    let log = log.text();
    assert!(log.contains("logged in to Google Play"), "{log}");
    assert!(log.contains("retrying"), "{log}");
    assert!(!log.contains(SECRET), "{log}");
    let json = serde_json::to_string(&release).unwrap();
    assert!(!format!("{release:?} {json}").contains(SECRET), "{json}");
}

#[tokio::test]
async fn requests_go_to_google_through_the_configured_proxy() {
    let proxy = Server::start(|_, _| Reply::new(502, "")).await;
    let config = config(&format!(
        "network.proxy = '{}'\n[stores.google-play]\n{AAS}",
        proxy.url("/")
    ));
    let once = RetryPolicy {
        max_retries: 0,
        ..RetryPolicy::default()
    };
    let client = HttpClient::for_store(&config, GOOGLE_PLAY, once).unwrap();

    let result = resolve(&GooglePlay::new(&config, client).unwrap()).await;
    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    let token = "oauth2_4/hunter2".parse().unwrap();
    let result = exchange_oauth_token(&config, "me@example.com", &token).await;
    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");

    let requests = proxy.requests();
    let lines: Vec<_> = requests.iter().map(|it| it.line.as_str()).collect();
    assert_eq!(lines, ["CONNECT android.clients.google.com:443"; 2]);
}
