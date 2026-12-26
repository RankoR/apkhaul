use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use flate2::Compression;
use flate2::write::GzEncoder;
use reqwest::header::HeaderValue;
use reqwest::{Method, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use super::retry::parse_retry_after;
use super::{HttpClient, MAX_REDIRECTS, Response, RetryPolicy, check_redirect, is_from_proxy};
use crate::tests::server::{Reply, Server, client, client_with, config, unused_port};
use crate::{Error, Result};

async fn get(client: &HttpClient, url: Url) -> Result<Response> {
    client.fetch(client.request(Method::GET, url), 1024).await
}

/// Fetches from a server that answers the requests with these replies, the last one repeatedly.
async fn fetch_from(replies: Vec<Reply>) -> (Result<Response>, usize) {
    let server = Server::start(move |number, _| {
        let last = replies.len() - 1;
        replies[number.min(last)].clone()
    })
    .await;
    let result = get(&client(&config("")), server.url("/")).await;
    (result, server.requests().len())
}

#[tokio::test]
async fn response_is_returned_with_status_and_headers() {
    let (result, requests) = fetch_from(vec![Reply::new(200, "body").with("x-test", "1")]).await;

    let response = result.unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["x-test"], "1");
    assert_eq!(response.body, b"body");
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn not_modified_is_an_answer() {
    let (result, _) = fetch_from(vec![Reply::new(304, "")]).await;

    assert_eq!(result.unwrap().status, 304);
}

#[tokio::test]
async fn transient_failures_are_retried() {
    for status in [408, 429, 500, 502, 503, 504] {
        let (result, requests) =
            fetch_from(vec![Reply::new(status, ""), Reply::new(200, "ok")]).await;
        assert_eq!(result.unwrap().body, b"ok", "{status}");
        assert_eq!(requests, 2, "{status}");
    }

    for broken in [Reply::new(200, "complete").cut_to(3), Reply::hang_up()] {
        let (result, requests) = fetch_from(vec![broken, Reply::new(200, "ok")]).await;
        assert_eq!(result.unwrap().body, b"ok");
        assert_eq!(requests, 2);
    }
}

#[tokio::test]
async fn permanent_failures_are_not_retried() {
    for status in [300, 400, 401, 403, 404, 410, 416] {
        let (result, requests) = fetch_from(vec![Reply::new(status, "")]).await;
        assert!(
            matches!(&result, Err(Error::Http { status: Some(actual), .. }) if *actual == status),
            "{result:?}"
        );
        assert_eq!(requests, 1, "{status}");
    }

    let (result, requests) = fetch_from(vec![Reply::new(407, "")]).await;
    assert!(matches!(result, Err(Error::AuthRequired(_))), "{result:?}");
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn retries_are_limited() {
    let (result, requests) = fetch_from(vec![Reply::new(503, "")]).await;
    assert!(
        matches!(
            result,
            Err(Error::Http {
                status: Some(503),
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(requests, 4);

    let (result, requests) = fetch_from(vec![Reply::new(200, "complete").cut_to(3)]).await;
    let error = result.unwrap_err();
    assert_eq!(error.to_string(), "the response broke off");
    assert_eq!(requests, 4);
}

#[tokio::test]
async fn retry_after_is_respected() {
    for status in [429, 503] {
        let start = Instant::now();
        let busy = Reply::new(status, "").with("retry-after", 1);
        let (result, requests) = fetch_from(vec![busy, Reply::new(200, "ok")]).await;
        result.unwrap();
        assert_eq!(requests, 2);
        assert!(start.elapsed() >= Duration::from_secs(1));
    }
}

#[tokio::test]
async fn too_long_retry_after_fails_at_once() {
    let busy = Reply::new(429, "").with("retry-after", 3600);

    let (result, requests) = fetch_from(vec![busy]).await;

    let Err(Error::RateLimited { retry_after }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(retry_after, Some(Duration::from_secs(3600)));
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn cloudflare_challenge_is_a_block() {
    for status in [403, 503] {
        let page = Reply::new(status, "<html>").with("cf-mitigated", "challenge");
        let (result, requests) = fetch_from(vec![page]).await;
        assert!(matches!(result, Err(Error::BlockedByAntiBot)), "{result:?}");
        assert_eq!(requests, 1);
    }
}

#[tokio::test]
async fn long_responses_are_rejected() {
    for reply in [
        Reply::new(200, vec![0; 1025]),
        Reply::without_length(200, vec![0; 1025]),
        Reply::without_length(200, "").with("content-length", 1025),
    ] {
        let (result, requests) = fetch_from(vec![reply]).await;
        assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
        assert_eq!(requests, 1);
    }
    let (result, _) = fetch_from(vec![Reply::new(200, vec![0; 1024])]).await;
    assert_eq!(result.unwrap().body.len(), 1024);
}

fn gzip(content: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(content).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn compressed_response_is_unpacked() {
    let several = [gzip(b"first "), gzip(b"second")].concat();
    for (body, expected) in [
        (gzip(b"body"), &b"body"[..]),
        (gzip(b""), b""),
        (several, b"first second"),
        (gzip(&[7; 1024]), &[7; 1024]),
    ] {
        let reply = Reply::new(200, body).with("content-encoding", "gzip");
        let (result, _) = fetch_from(vec![reply]).await;
        assert_eq!(result.unwrap().body, expected);
    }

    let reply = Reply::new(200, gzip(b"body")).with("content-encoding", "GZip");
    let (result, _) = fetch_from(vec![reply]).await;
    assert_eq!(result.unwrap().body, b"body");

    // It describes the body that a complete response would have.
    for (reply, encoding) in [
        (Reply::without_length(304, ""), "gzip"),
        (Reply::without_length(304, ""), "br"),
        (Reply::new(200, ""), "gzip"),
    ] {
        let (result, _) = fetch_from(vec![reply.with("content-encoding", encoding)]).await;
        assert_eq!(result.unwrap().body, b"");
    }
}

#[tokio::test]
async fn limit_counts_unpacked_data() {
    for len in [1025, 100 << 20] {
        let body = gzip(&vec![0; len]);
        let reply = Reply::new(200, &body[..body.len().min(1024)]).with("content-encoding", "gzip");
        let (result, requests) = fetch_from(vec![reply]).await;
        assert!(
            matches!(&result, Err(Error::Http { message, .. }) if message.contains("longer than")),
            "{result:?}"
        );
        assert_eq!(requests, 1);
    }
}

#[tokio::test]
async fn compressed_response_has_a_limit_too() {
    // They unpack to nothing.
    let empty = gzip(b"").repeat(100);
    let known = Reply::new(200, empty.clone());
    let unknown = Reply::without_length(200, empty);
    for reply in [known, unknown] {
        let (result, requests) = fetch_from(vec![reply.with("content-encoding", "gzip")]).await;
        assert!(
            matches!(&result, Err(Error::Http { message, .. }) if message.contains("longer than")),
            "{result:?}"
        );
        assert_eq!(requests, 1);
    }

    // Data that can't be compressed may be as long as without compression.
    let mut random = vec![0; 1024];
    aws_lc_rs::rand::fill(&mut random).unwrap();
    let packed = gzip(&random);
    assert!(packed.len() > 1024);
    let reply = Reply::new(200, packed).with("content-encoding", "gzip");
    let (result, _) = fetch_from(vec![reply]).await;
    assert_eq!(result.unwrap().body, random);
}

#[tokio::test]
async fn damaged_or_unknown_compression_is_an_error() {
    let body = gzip(b"body");
    let mut changed = body.clone();
    changed[12] ^= 0x10;
    for (body, encoding) in [
        (body[..body.len() - 1].to_vec(), "gzip"),
        (body[..5].to_vec(), "gzip"),
        (changed, "gzip"),
        (b"body".to_vec(), "gzip"),
        (body, "br"),
    ] {
        let reply = Reply::new(200, body).with("content-encoding", encoding);
        let (result, requests) = fetch_from(vec![reply]).await;
        assert!(
            matches!(&result, Err(Error::Http { status: Some(200), message, .. }) if message.contains("compressed")),
            "{result:?}"
        );
        assert_eq!(requests, 1);
    }
}

#[tokio::test]
async fn caller_can_refuse_compression() {
    let server = Server::start(|_, _| Reply::new(200, "body")).await;
    let client = client(&config(""));
    get(&client, server.url("/")).await.unwrap();
    let request = client.request(Method::GET, server.url("/"));
    let request = request.header("accept-encoding", "identity");
    client.fetch(request, 1024).await.unwrap();

    let requests = server.requests();
    let sent = requests
        .iter()
        .map(|request| request.header("accept-encoding"));
    assert_eq!(sent.collect::<Vec<_>>(), [Some("gzip"), Some("identity")]);
}

#[tokio::test]
async fn failed_connection_is_reported_without_the_url() {
    let (_reserved, port) = unused_port();
    let url = format!("http://user:secret@127.0.0.1:{port}/secret?token=secret");

    let error = get(&client(&config("")), url.parse().unwrap())
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::Http { status: None, .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains(&format!("127.0.0.1:{port}")));
    assert!(!format!("{error:?}").contains("secret"), "{error:?}");
    let json = serde_json::to_string(&error).unwrap();
    assert!(!json.contains("secret"), "{json}");
}

#[tokio::test]
async fn silent_server_is_given_up() {
    let server = Server::start(|_, _| Reply::new(200, "late").after(Duration::from_secs(60))).await;
    let config = config("network.read_timeout_secs = 1");
    let once = RetryPolicy {
        max_retries: 0,
        ..RetryPolicy::default()
    };
    let client = client_with(&config, once);

    let result = get(&client, server.url("/")).await;

    assert!(
        matches!(result, Err(Error::Http { status: None, .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn configured_user_agent_is_sent() {
    let server = Server::start(|_, _| Reply::new(200, "")).await;

    get(
        &client(&config("network.user_agent = 'agent/1'")),
        server.url("/"),
    )
    .await
    .unwrap();

    assert_eq!(server.requests()[0].header("user-agent"), Some("agent/1"));
}

#[test]
fn malformed_user_agent_is_rejected() {
    let config = config("network.user_agent = \"a\\nb\"");

    let result = HttpClient::for_store(&config, "test", RetryPolicy::default());

    assert!(matches!(result, Err(Error::InvalidConfig(_))));
}

#[tokio::test]
async fn requests_go_through_the_configured_proxy() {
    let shared = Server::start(|_, _| Reply::new(200, "shared")).await;
    let own = Server::start(|_, _| Reply::new(200, "own")).await;
    let target: Url = "http://store.invalid/file".parse().unwrap();
    let address = |server: &Server, scheme: &str| {
        let url = server.url("");
        format!("{scheme}://127.0.0.1:{}", url.port().unwrap())
    };

    let network = format!("network.proxy = '{}'", address(&shared, "http"));
    let response = get(&client(&config(&network)), target.clone())
        .await
        .unwrap();
    assert_eq!(response.body, b"shared");
    let line = &shared.requests()[0].line;
    assert_eq!(line, "GET http://store.invalid/file");

    for scheme in ["http", "socks5h"] {
        let store = format!("stores.test.proxy = '{}'", address(&own, scheme));
        let config = config(&format!("{network}\n{store}"));
        let response = get(&client(&config), target.clone()).await.unwrap();
        assert_eq!(response.body, b"own", "{scheme}");
    }
    assert_eq!(shared.requests().len(), 1);
}

#[tokio::test]
async fn broken_proxy_is_not_bypassed() {
    let server = Server::start(|_, _| Reply::new(200, "direct")).await;
    let (_reserved, port) = unused_port();
    let config = config(&format!("network.proxy = 'http://127.0.0.1:{port}'"));

    let result = get(&client(&config), server.url("/")).await;

    assert!(matches!(result, Err(Error::Http { .. })), "{result:?}");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn proxy_that_rejects_the_credentials_is_not_asked_again() {
    for target in ["http://store.invalid/", "https://store.invalid/"] {
        let proxy = Server::start(|_, _| Reply::new(407, "")).await;
        let port = proxy.url("").port().unwrap();
        let config = config(&format!(
            "network.proxy = 'http://user:secret@127.0.0.1:{port}'"
        ));

        let result = get(&client(&config), target.parse().unwrap()).await;

        assert!(matches!(result, Err(Error::AuthRequired(_))), "{result:?}");
        assert!(!format!("{result:?}").contains("secret"));
        assert_eq!(proxy.requests().len(), 1, "{target}");
    }
}

#[test]
fn server_can_not_pretend_to_be_the_proxy() {
    let is_from_proxy =
        |status: u16, url: &str| is_from_proxy(status.try_into().unwrap(), &url.parse().unwrap());

    assert!(is_from_proxy(407, "http://store.invalid/"));
    assert!(!is_from_proxy(407, "https://store.invalid/"));
    assert!(!is_from_proxy(401, "http://store.invalid/"));
}

#[tokio::test]
async fn socks5_proxy_that_rejects_the_credentials_is_not_asked_again() {
    const NO_OFFERED_METHOD: &[&[u8]] = &[&[5, 0xff]];
    const WRONG_PASSWORD: &[&[u8]] = &[&[5, 2], &[1, 1]];
    for answers in [NO_OFFERED_METHOD, WRONG_PASSWORD] {
        for target in ["http://127.0.0.1/", "https://127.0.0.1/"] {
            let (port, connections) = scripted_proxy(answers).await;
            let config = config(&format!(
                "network.proxy = 'socks5://user:secret@127.0.0.1:{port}'"
            ));

            let result = get(&client(&config), target.parse().unwrap()).await;

            assert!(matches!(result, Err(Error::AuthRequired(_))), "{result:?}");
            assert!(!format!("{result:?}").contains("secret"));
            assert_eq!(connections.load(Ordering::SeqCst), 1, "{target}");
        }
    }
}

/// Proxy that gives these answers in every connection, one after each message.
async fn scripted_proxy(answers: &'static [&'static [u8]]) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            for answer in answers {
                let received = stream.read(&mut [0; 512]).await.unwrap();
                assert_ne!(received, 0);
                stream.write_all(answer).await.unwrap();
            }
        }
    });
    (port, connections)
}

#[test]
fn unusable_client_says_why() {
    let builder = reqwest::Client::builder().user_agent("a\nb");

    let result = HttpClient::build(builder, &config(""), "test", RetryPolicy::default());

    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("builder error: failed to parse header value"),
        "{message}"
    );
}

#[tokio::test]
async fn requests_run_in_parallel_up_to_the_limit() {
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let server = Server::start(|_, _| Reply::new(200, "").after(Duration::from_millis(50))).await;
    let client = client(&config("stores.test.max_concurrent_requests = 2"));

    let tasks: Vec<_> = (0..6)
        .map(|_| {
            let (client, url) = (client.clone(), server.url("/"));
            let (running, most) = (Arc::clone(&running), Arc::clone(&most));
            tokio::spawn(async move {
                let request = client.request(Method::GET, url).build().unwrap();
                let response = client.send(request).await.unwrap();
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                drop(response);
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }

    assert_eq!(most.load(Ordering::SeqCst), 2);
    assert_eq!(server.requests().len(), 6);
}

#[tokio::test]
async fn requests_keep_the_configured_interval() {
    let times = Arc::new(Mutex::new(Vec::new()));
    let server = Server::start({
        let times = Arc::clone(&times);
        move |_, _| {
            times.lock().unwrap().push(Instant::now());
            Reply::new(200, "")
        }
    })
    .await;
    let client = client(&config("stores.test.min_request_interval_ms = 100"));
    let start = Instant::now();

    let (url, clone) = (server.url("/"), client.clone());
    let (first, second, third) = tokio::join!(
        get(&client, url.clone()),
        get(&client, url.clone()),
        get(&clone, url)
    );

    for result in [first, second, third] {
        result.unwrap();
    }
    let last = *times.lock().unwrap().iter().max().unwrap();
    assert!(last - start >= Duration::from_millis(200));
}

#[tokio::test]
async fn redirect_is_followed_without_a_referer() {
    let server = Server::start(|number, _| match number {
        0 => Reply::new(302, "").with("location", "/next"),
        _ => Reply::new(200, "there"),
    })
    .await;

    let response = get(&client(&config("")), server.url("/signed?token=secret"))
        .await
        .unwrap();

    assert_eq!(response.body, b"there");
    assert_eq!(server.requests()[1].line, "GET /next");
    assert_eq!(server.requests()[1].header("referer"), None);
}

#[tokio::test]
async fn endless_redirect_is_not_retried() {
    let server = Server::start(|_, _| Reply::new(302, "").with("location", "/")).await;

    let result = get(&client(&config("")), server.url("/")).await;

    assert!(
        matches!(result, Err(Error::Http { status: None, .. })),
        "{result:?}"
    );
    assert_eq!(server.requests().len(), MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn client_for_credentials_follows_no_redirect() {
    let other = Server::start(|_, _| Reply::new(200, "")).await;
    for status in [301, 302, 303, 307, 308] {
        let target = other.url("/");
        let server =
            Server::start(move |_, _| Reply::new(status, "").with("location", &target)).await;
        let config = config("");
        let builder = reqwest::Client::builder().no_proxy();
        let client = client(&config);
        let client = client.without_redirects(builder, &config, "test").unwrap();

        let request = client.request(Method::POST, server.url("/")).body("secret");
        let result = client.fetch(request, 1024).await;

        assert!(
            matches!(&result, Err(Error::Http { status: Some(actual), .. }) if *actual == status),
            "{result:?}"
        );
        assert_eq!(server.requests().len(), 1);
    }
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn client_for_credentials_has_the_same_options_and_shares_the_limits() {
    let proxy = Server::start(|_, _| Reply::new(200, "")).await;
    let port = proxy.url("").port().unwrap();
    let config = config(&format!(
        "network.user_agent = 'agent/1'
        [stores.test]
        proxy = 'http://127.0.0.1:{port}'
        max_concurrent_requests = 1
        min_request_interval_ms = 100"
    ));
    let client = client(&config);
    let builder = reqwest::Client::builder().no_proxy();
    let second = client.without_redirects(builder, &config, "test").unwrap();
    let url: Url = "http://store.invalid/".parse().unwrap();
    let start = Instant::now();

    for client in [&client, &second, &client] {
        get(client, url.clone()).await.unwrap();
    }

    assert!(start.elapsed() >= Duration::from_millis(200));
    assert_eq!(proxy.requests().len(), 3);
    assert_eq!(proxy.requests()[1].header("user-agent"), Some("agent/1"));

    // A response that is still open counts for both.
    let request = client.request(Method::GET, url.clone()).build().unwrap();
    let Ok(open) = client.send(request).await else {
        panic!("the request failed");
    };
    let waiting = tokio::time::timeout(Duration::from_millis(300), get(&second, url.clone()));
    assert!(waiting.await.is_err());
    drop(open);
    get(&second, url).await.unwrap();
}

#[tokio::test]
async fn refusal_is_readable_if_the_caller_asks_for_it() {
    let server = Server::start(|number, _| match number {
        0 => Reply::new(503, ""),
        _ => Reply::new(403, "because"),
    })
    .await;
    let client = client(&config(""));
    let ask = |refusals: &'static [StatusCode]| {
        let request = client.request(Method::GET, server.url("/"));
        client.fetch_with_refusals(request, 1024, refusals)
    };

    let response = ask(&[StatusCode::NOT_FOUND, StatusCode::FORBIDDEN])
        .await
        .unwrap();
    assert_eq!(response.status, 403);
    assert_eq!(response.body, b"because");
    let result = ask(&[StatusCode::NOT_FOUND]).await;
    assert!(
        matches!(
            result,
            Err(Error::Http {
                status: Some(403),
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn each_attempt_can_have_another_request() {
    let server = Server::start(|number, _| match number {
        0 => Reply::new(503, ""),
        1 => Reply::hang_up(),
        _ => Reply::new(200, "done"),
    })
    .await;
    let client = client(&config(""));
    let made = AtomicUsize::new(0);
    let request = || {
        let number = made.fetch_add(1, Ordering::Relaxed);
        let url = server.url(&format!("/{number}"));
        Ok(client.request(Method::GET, url).build().unwrap())
    };

    let response = client.fetch_each(request, 1024, &[]).await.unwrap();

    assert_eq!(response.body, b"done");
    let requests = server.requests();
    let lines: Vec<_> = requests.iter().map(|it| it.line.as_str()).collect();
    assert_eq!(lines, ["GET /0", "GET /1", "GET /2"]);
    for request in &requests {
        assert_eq!(request.header("accept-encoding"), Some("gzip"));
    }
}

#[tokio::test]
async fn request_that_can_not_be_made_is_not_sent() {
    let server = Server::start(|_, _| Reply::new(200, "")).await;
    let client = client(&config("stores.test.max_concurrent_requests = 1"));
    let made = AtomicUsize::new(0);
    let request = || {
        made.fetch_add(1, Ordering::Relaxed);
        Err(Error::Parse("no request".into()))
    };

    let result = client.fetch_each(request, 1024, &[]).await;

    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    assert_eq!(made.load(Ordering::Relaxed), 1);
    assert!(server.requests().is_empty());
    // Its slot is free again.
    let next = tokio::time::timeout(Duration::from_secs(30), get(&client, server.url("/"))).await;
    next.unwrap().unwrap();
}

/// Starts a request that has to wait, and makes sure that it isn't even made.
async fn assert_not_made_yet(client: &HttpClient, server: &Server) {
    let made = AtomicUsize::new(0);
    let request = || {
        made.fetch_add(1, Ordering::Relaxed);
        let request = client.request(Method::GET, server.url("/"));
        Ok(request.build().unwrap())
    };

    let request = client.fetch_each(request, 1024, &[]);
    let result = tokio::time::timeout(Duration::from_millis(50), request).await;

    assert!(result.is_err());
    assert_eq!(made.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn request_is_made_only_when_it_may_be_sent() {
    let server = Server::start(|_, _| Reply::new(200, "")).await;

    let one_at_a_time = client(&config("stores.test.max_concurrent_requests = 1"));
    let request = one_at_a_time.request(Method::GET, server.url("/"));
    let other = one_at_a_time.send(request.build().unwrap()).await.unwrap();
    assert_not_made_yet(&one_at_a_time, &server).await;
    drop(other);

    let slow = client(&config("stores.test.min_request_interval_ms = 60000"));
    get(&slow, server.url("/")).await.unwrap();
    assert_not_made_yet(&slow, &server).await;
}

#[test]
fn redirect_must_not_drop_encryption() {
    let https: Url = "https://store.example/".parse().unwrap();
    let http: Url = "http://store.example/".parse().unwrap();

    check_redirect(std::slice::from_ref(&https), &https).unwrap();
    check_redirect(std::slice::from_ref(&http), &https).unwrap();
    check_redirect(std::slice::from_ref(&http), &http).unwrap();
    check_redirect(std::slice::from_ref(&https), &http).unwrap_err();
    check_redirect(&[http.clone(), https], &http).unwrap_err();
}

#[test]
fn retry_after_is_a_number_or_a_date() {
    let parse = |value: &str| parse_retry_after(&HeaderValue::from_str(value).unwrap());

    assert_eq!(parse("120"), Some(Duration::from_secs(120)));
    assert_eq!(parse("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
    let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(100));
    let delay = parse(&future).unwrap();
    assert!(delay > Duration::from_secs(90) && delay <= Duration::from_secs(100));
    for malformed in ["", "-1", "1.5", "soon", "99999999999999999999"] {
        assert_eq!(parse(malformed), None, "{malformed}");
    }
}

#[test]
fn backoff_grows_up_to_the_limit() {
    let policy = RetryPolicy {
        max_retries: 100,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_secs(1),
    };

    for (retry, longest) in [(0, 100), (1, 200), (2, 400), (4, 1000), (99, 1000)] {
        let longest = Duration::from_millis(longest);
        for _ in 0..100 {
            let delay = policy.backoff(retry);
            assert!(
                delay >= longest / 2 && delay <= longest,
                "{retry}: {delay:?}"
            );
        }
    }
}
