use super::{adapter, answer, apk, app, card, file, package, sha1, store};
use crate::model::{Abi, ResolveQuery};
use crate::store::Store;
use crate::stores::apkpure::ApkPure;
use crate::stores::apkpure::api::{Build, parse};
use crate::tests::protobuf::{Fields, bytes};
use crate::tests::server::{Reply, Server, client, config};
use crate::{Error, Result};

const URL: &str = "https://example.org/secret";

fn sample_file() -> Fields {
    file("APK", &sha1(0), 1000, URL)
}

fn sample() -> Fields {
    app("1.0", "1", &sample_file())
}

fn read(cards: &[Vec<u8>]) -> Result<Vec<Build>> {
    parse(&answer(cards), &package())
}

/// Error for a list that has something wrong with it.
fn error(cards: &[Vec<u8>]) -> String {
    match read(cards) {
        Err(Error::Parse(reason)) => reason,
        Err(error) => panic!("{error:?}"),
        Ok(_) => panic!("the list was read"),
    }
}

/// Asks a server that always answers with this.
async fn resolve(reply: Reply) -> (Error, usize) {
    let server = Server::start(move |_, _| reply.clone()).await;
    let query = ResolveQuery::default();
    let error = adapter(&server).resolve(&package(), &query).await;
    (error.unwrap_err(), server.requests().len())
}

#[tokio::test]
async fn request_describes_the_device() {
    let (server, adapter) = store(&[apk("1.0", 1, &[Abi::X86])]).await;
    let query = ResolveQuery {
        abis: vec![Abi::X86, Abi::Universal, Abi::X86],
        target_sdk: Some(29),
        locale: Some("pt-BR&x=1".into()),
        ..ResolveQuery::default()
    };
    adapter.list_versions(&package(), &query).await.unwrap();
    adapter
        .list_versions(&package(), &ResolveQuery::default())
        .await
        .unwrap();

    let requests = server.requests();
    let sent = requests.iter().map(|request| {
        let header = |name| request.header(name).unwrap();
        (request.line.as_str(), header("x-abis"), header("x-sv"))
    });
    let default = "GET /app_version?hl=en-US&package_name=org.example.app";
    assert_eq!(
        sent.collect::<Vec<_>>(),
        [
            (
                "GET /app_version?hl=pt-BR%26x%3D1&package_name=org.example.app",
                "x86",
                "29"
            ),
            (default, "arm64-v8a", "1000"),
            (default, "x86_64", "1000"),
        ]
    );
}

#[test]
fn the_store_is_asked_over_https() {
    // The checksums are only as good as the connection they come over.
    let adapter = ApkPure::new(client(&config("")));
    let url: url::Url = adapter.api.url.parse().unwrap();

    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("api.pureapk.com"));
}

#[test]
fn build_has_everything_the_store_says() {
    let builds = read(&[card(&sample())]).unwrap();

    let [build] = &builds[..] else {
        panic!("{} builds", builds.len());
    };
    assert_eq!(build.version_name.as_deref(), Some("1.0"));
    assert_eq!(build.version_code, 1);
    let artifact = build.artifact.as_ref().unwrap();
    assert_eq!(artifact.url.expose().as_str(), URL);
    assert_eq!(artifact.size, Some(1000));
    let expected = format!("sha1:{}", sha1(0)).parse().unwrap();
    assert_eq!(artifact.checksums, [expected]);
}

#[test]
fn every_cut_off_answer_is_an_error() {
    let answer = answer(&[card(&sample()), card(&sample())]);
    assert_eq!(parse(&answer, &package()).unwrap().len(), 2);

    for len in 0..answer.len() {
        let result = parse(&answer[..len], &package());
        assert!(matches!(result, Err(Error::Parse(_))), "{len} bytes");
    }
}

#[test]
fn number_of_builds_is_limited() {
    let build = card(&app("", "1", &Fields::default()));
    assert_eq!(read(&vec![build.clone(); 20_000]).unwrap().len(), 20_000);
    let error = error(&vec![build; 20_001]);
    assert!(error.contains("more than 20000 builds"), "{error}");
}

#[test]
fn only_an_empty_list_means_that_there_is_nothing() {
    assert!(read(&[]).unwrap().is_empty());

    let banner = bytes(2, bytes(1, "banner"));
    let without_data = bytes(2, bytes(1, "version_list"));
    let without_app = bytes(2, [bytes(1, "version_list"), bytes(3, "")].concat());
    for card in [&banner, &without_data, &without_app, &bytes(2, "")] {
        assert!(error(std::slice::from_ref(card)).contains("something else"));
    }
    // What another card holds isn't a version of the package.
    let other_app = sample().bytes(4, "org.example.other");
    let data = bytes(3, bytes(2, other_app.encode()));
    let advert = bytes(2, [bytes(1, "banner"), data].concat());
    assert_eq!(read(&[advert, card(&sample())]).unwrap().len(), 1);

    let status = |text| bytes(2, bytes(3, text));
    let page = bytes(1, bytes(7, ""));
    for (answer, expected) in [
        ([page.clone(), status("FAILURE")].concat(), "success"),
        ([page.clone(), bytes(2, "")].concat(), "success"),
        (page.clone(), "field 2 is missing"),
        (status("SUCCESS"), "field 1 is missing"),
        ([bytes(1, ""), status("SUCCESS")].concat(), "field 7"),
    ] {
        let Err(Error::Parse(reason)) = parse(&answer, &package()) else {
            panic!("no error with {expected:?}");
        };
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn malformed_builds_are_errors() {
    let app = sample();
    for (app, expected) in [
        (app.clone().without(4), "another package"),
        (app.clone().bytes(4, "org.example.other"), "another package"),
        (app.clone().number(4, 1), "field 4 isn't text"),
        (app.clone().without(5), "versionCode"),
        (app.clone().bytes(5, "1.0"), "versionCode"),
        (app.clone().bytes(5, "9223372036854775808"), "versionCode"),
        (app.clone().number(5, 1), "field 5 isn't text"),
        (app.clone().bytes(6, [0xff]), "field 6 isn't valid UTF-8"),
        (app.clone().number(6, 1), "field 6 isn't text"),
    ] {
        let reason = error(&[card(&sample()), card(&app)]);
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn malformed_file_is_an_error_of_its_build() {
    let file = sample_file();
    let too_short = &sha1(0)[1..];
    for (file, expected) in [
        (file.clone().without(3), "SHA-1"),
        (file.clone().bytes(3, too_short), "SHA-1"),
        (file.clone().bytes(3, URL), "SHA-1"),
        (file.clone().number(3, 1), "field 3 isn't text"),
        (file.clone().without(4), "how large"),
        (file.clone().number(4, 0), "how large"),
        (file.clone().bytes(4, "1000"), "field 4 isn't an integer"),
        (file.clone().without(8), "neither an APK nor an XAPK"),
        (file.clone().bytes(8, URL), "neither an APK nor an XAPK"),
        (file.clone().without(9), "URL"),
        (file.clone().bytes(9, "ftp://example.org/secret"), "http"),
        (file.clone().bytes(9, "file:///secret"), "http"),
        (file.clone().number(9, 1), "field 9 isn't text"),
    ] {
        let builds = read(&[card(&app("1.0", "1", &file)), card(&sample())]).unwrap();
        let reason = builds[0].artifact.as_ref().unwrap_err().to_string();
        assert!(reason.contains(expected), "{reason}");
        assert!(!reason.contains("secret"), "{reason}");
        assert!(builds[1].artifact.is_ok());
    }

    let missing = read(&[card(&sample().without(24))]).unwrap();
    let reason = missing[0].artifact.as_ref().unwrap_err().to_string();
    assert!(reason.contains("field 24 is missing"), "{reason}");
}

#[tokio::test]
async fn failed_requests_are_not_a_missing_package() {
    let page = "<!DOCTYPE html><html><title>Just a moment...</title></html>";
    let (error, _) = resolve(Reply::new(200, page)).await;
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(error.to_string().contains("APKPure"), "{error}");

    let blocked = Reply::new(403, page).with("cf-mitigated", "challenge");
    let (error, _) = resolve(blocked).await;
    assert!(matches!(error, Error::BlockedByAntiBot), "{error:?}");

    // The store answers so if the request is malformed.
    for status in [400, 403, 404] {
        let (error, _) = resolve(Reply::new(status, answer(&[]))).await;
        assert!(
            matches!(error, Error::Http { status: Some(found), .. } if found == status),
            "{error:?}"
        );
    }

    let (error, requests) = resolve(Reply::new(429, "").with("retry-after", 0)).await;
    assert!(matches!(error, Error::RateLimited { .. }), "{error:?}");
    assert_eq!(requests, 4);

    let too_long = Reply::without_length(200, "").with("content-length", (16 << 20) + 1);
    let (error, _) = resolve(too_long).await;
    assert!(error.to_string().contains("longer than"), "{error}");
}
