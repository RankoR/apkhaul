use super::{NO_MATCH, PACKAGE, adapter, answer, apk, offer, package, refusal, server};
use crate::model::{Abi, ArtifactKind, ResolveQuery};
use crate::store::Store;
use crate::stores::galaxy_store::api::{Api, Build, Width};
use crate::stores::galaxy_store::phone::Phone;
use crate::tests::server::{Reply, Server, client, config};
use crate::{Error, Result};

const URL: &str = "https://example.org/secret";

fn sample() -> Vec<(&'static str, String)> {
    offer("1.0", "42", "1000", URL)
}

/// Reads an answer to a query for this API level.
fn read_for(sdk: Option<u32>, answer: &str) -> Result<Option<Build>> {
    let config = config("");
    let api = Api::new(client(&config));
    let phone = Phone::new(&config.galaxy_store, sdk);
    api.parse(answer.as_bytes(), &package(), phone)
}

fn read(elements: &[(&'static str, String)]) -> Result<Option<Build>> {
    read_for(None, &answer(elements))
}

/// An answer with only a code and a message, as for malformed requests.
fn short(code: &str, message: &str) -> String {
    format!(
        "<?xml version='1.0' encoding='UTF-8'?><result><resultCode>{code}</resultCode>\
         {message}</result>"
    )
}

/// The reason why an answer can't be read, which must not have anything secret.
#[track_caller]
fn parse_error(result: Result<Option<Build>>) -> String {
    match result {
        Err(Error::Parse(reason)) => {
            assert!(!reason.contains("secret"), "{reason}");
            reason
        }
        result => panic!("{result:?}"),
    }
}

/// Asks a server that always answers with this.
async fn resolve(reply: Reply) -> (Error, usize) {
    let server = Server::start(move |_, _| reply.clone()).await;
    let query = ResolveQuery::default();
    let error = adapter(&server, "").resolve(&package(), &query).await;
    (error.unwrap_err(), server.requests().len())
}

#[tokio::test]
async fn request_describes_the_phone() {
    let server = server(&[apk("1.0", 1, &["32", "64"], &[])]).await;
    let resolve = async |options: &str, query: &ResolveQuery| {
        let store = adapter(&server, options);
        store.resolve(&package(), query).await.unwrap();
    };

    resolve("", &ResolveQuery::default()).await;
    let options = "device = 'SM-S928N'\nsdk = 34\nmcc = '450'\nmnc = '05'\ncsc = 'SKC'\n\
                   arch = 'armeabi-v7a'";
    resolve(options, &ResolveQuery::default()).await;
    let old = ResolveQuery {
        target_sdk: Some(29),
        locale: Some("de-DE".into()),
        ..ResolveQuery::default()
    };
    resolve("sdk = 34", &old).await;

    let requests = server.requests();
    let lines: Vec<_> = requests.iter().map(|it| it.line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /stub?appId=org.example.app&deviceId=SM-S948B&sdkVer=37&mcc=262&mnc=01&csc=DBT\
             &abiType=64&extuk=0",
            "GET /stub?appId=org.example.app&deviceId=SM-S928N&sdkVer=34&mcc=450&mnc=05&csc=SKC\
             &abiType=32&extuk=0",
            "GET /stub?appId=org.example.app&deviceId=SM-G975F&sdkVer=29&mcc=262&mnc=01&csc=DBT\
             &abiType=64&extuk=0",
        ]
    );
}

#[test]
fn everything_comes_over_https() {
    // There is no checksum, so nothing else shows that a file is the one of the store.
    let api = Api::new(client(&config("")));
    let url: url::Url = api.url.parse().unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("vas.samsungapps.com"));

    let build = read(&offer("1.0", "42", "1000", "http://example.org/a?b=c"));
    let url = build.unwrap().unwrap().artifact.url;
    assert_eq!(url.expose().as_str(), "https://example.org/a?b=c");
    let other_port = offer("1.0", "42", "1000", "http://example.org:8080/secret");
    assert!(parse_error(read(&other_port)).contains("https"));
}

#[test]
fn build_has_everything_the_store_says() {
    let build = read(&sample()).unwrap().unwrap();

    assert_eq!(build.version_name.as_deref(), Some("1.0"));
    assert_eq!(build.version_code, 42);
    assert_eq!(build.artifact.kind, ArtifactKind::Apk);
    assert_eq!(build.artifact.url.expose().as_str(), URL);
    assert_eq!(build.artifact.size, Some(1000));
    assert_eq!(build.artifact.checksums, []);

    let build = read(&offer("", "42", "1000", URL)).unwrap().unwrap();
    assert_eq!(build.version_name, None);
}

#[test]
fn every_cut_off_answer_is_an_error() {
    let answer = answer(&sample());
    let answer = answer.trim_end();
    read_for(None, answer).unwrap();

    for len in 0..answer.len() {
        parse_error(read_for(None, &answer[..len]));
    }
}

#[test]
fn incomplete_or_malformed_offers_are_errors() {
    let read_with = |name: &str, text: &str| {
        let mut elements = sample();
        let element = elements.iter_mut().find(|(it, _)| *it == name);
        element.unwrap().1 = text.into();
        read(&elements)
    };
    for name in [
        "appId",
        "resultCode",
        "downloadURI",
        "contentSize",
        "versionCode",
        "versionName",
    ] {
        let mut elements = sample();
        elements.retain(|(it, _)| *it != name);
        let reason = parse_error(read(&elements));
        assert_eq!(reason, format!("it has no {name}"));
    }
    for (name, texts, expected) in [
        (
            "appId",
            &["", "org.example.secret", "org.example.App"][..],
            "another package",
        ),
        (
            "contentSize",
            &[
                "",
                "0",
                "-1",
                "+1",
                "1.5",
                "0x10",
                " 1",
                "18446744073709551616",
                "secret",
            ],
            "how large",
        ),
        (
            "versionCode",
            &["", "-1", "+1", "9223372036854775808", "secret"],
            "versionCode",
        ),
        (
            "downloadURI",
            &["", "secret", "ftp://example.org/secret", "https://:secret"],
            "download URL",
        ),
    ] {
        for text in texts {
            let reason = parse_error(read_with(name, text));
            assert!(reason.contains(expected), "{name} {text:?}: {reason}");
        }
    }
    let largest = read_with("versionCode", "9223372036854775807");
    assert_eq!(largest.unwrap().unwrap().version_code, i64::MAX);
}

#[test]
fn reasons_of_refusals_are_told_apart() {
    let refuse = |message: &str| read(&refusal("0", message));

    assert!(refuse(NO_MATCH).unwrap().is_none());
    let unknown = refuse("Application is not approved as stub");
    assert!(matches!(unknown, Err(Error::NotFound(id)) if id == package()));
    let not_allowed = refuse("Application is not allowed to use stubDownload");
    assert!(matches!(not_allowed, Err(Error::Unsupported(why)) if why.contains(PACKAGE)));
    let blocked = "This request is blocked. Please contact administrator of Galaxy Store server.";
    assert!(matches!(refuse(blocked), Err(Error::BlockedByAntiBot)));

    // Only the case and blanks around it may change.
    let shouted = refuse(" APPLICATION IS NOT APPROVED AS STUB\n");
    assert!(matches!(shouted, Err(Error::NotFound(_))));
    for message in [
        "",
        "Application is not approved",
        "Application is not approved as stub: secret",
        "Application is not  approved as stub",
        "secret",
    ] {
        let reason = parse_error(refuse(message));
        assert!(reason.contains("unknown reason"), "{reason}");
    }
}

#[test]
fn refusal_must_be_about_the_package() {
    let mut elements = refusal("0", "Application is not approved as stub");
    elements[0].1 = "org.example.other".into();
    assert!(parse_error(read(&elements)).contains("another package"));
    elements.remove(0);
    assert_eq!(parse_error(read(&elements)), "it has no appId");
    elements.retain(|(name, _)| *name != "resultMsg");
    elements.insert(0, ("appId", PACKAGE.into()));
    assert_eq!(parse_error(read(&elements)), "it has no resultMsg");
}

#[test]
fn refused_parameters_are_named() {
    let china = "<resultMsg>Account required to access China server</resultMsg>";
    let error = read_for(None, &short("2005", china)).unwrap_err();
    assert!(matches!(&error, Error::AuthRequired(why) if why.contains("mcc")));

    for (code, expected) in [
        ("5000", "result code 5000"),
        ("2", "result code 2"),
        ("parsing osVer failed !! secret", "isn't a number"),
        ("", "isn't a number"),
        (" 1", "isn't a number"),
    ] {
        let reason = parse_error(read_for(None, &short(code, "<resultMsg/>")));
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn unknown_device_is_only_blamed_on_the_configuration_if_it_is_from_there() {
    let message = "<resultMsg>deviceId is invalid ! you'd better check it</resultMsg>";
    let answer = short("1004", message);

    let reason = parse_error(read_for(Some(29), &answer));
    assert!(reason.contains("apkhaul's own model SM-G975F"), "{reason}");

    let config = config("[stores.galaxy-store]\ndevice = 'SM-G975F'");
    let api = Api::new(client(&config));
    let phone = Phone::new(&config.galaxy_store, None);
    let error = api.parse(answer.as_bytes(), &package(), phone);
    assert!(matches!(&error, Err(Error::InvalidConfig(why)) if why.contains("\"SM-G975F\"")));
}

#[test]
fn api_level_that_the_store_does_not_know_is_not_a_missing_parameter() {
    let answer = short(
        "1000",
        "<resultMsg>Mandatory parameter is missing</resultMsg>",
    );

    let error = read_for(Some(38), &answer).unwrap_err();
    assert!(matches!(&error, Error::Unsupported(why) if why.contains("38")));
    // The store knows this one, so something else is missing.
    for sdk in [None, Some(37), Some(1)] {
        assert!(parse_error(read_for(sdk, &answer)).contains("parameter is missing"));
    }

    let config = config("[stores.galaxy-store]\nsdk = 38");
    let api = Api::new(client(&config));
    let phone = Phone::new(&config.galaxy_store, None);
    let error = api.parse(answer.as_bytes(), &package(), phone);
    assert!(matches!(&error, Err(Error::InvalidConfig(why)) if why.contains("38")));
}

#[tokio::test]
async fn failed_requests_are_not_missing_packages() {
    let (error, requests) = resolve(Reply::new(403, "Forbidden")).await;
    assert!(matches!(
        error,
        Error::Http {
            status: Some(403),
            ..
        }
    ));
    assert_eq!(requests, 1);
    let (error, _) = resolve(Reply::new(404, "")).await;
    assert!(matches!(
        error,
        Error::Http {
            status: Some(404),
            ..
        }
    ));
    let (error, requests) = resolve(Reply::new(429, "")).await;
    assert!(matches!(error, Error::RateLimited { .. }));
    assert_eq!(requests, 4);

    for body in ["", "<!DOCTYPE html><html>secret</html>"] {
        let (error, _) = resolve(Reply::new(200, body)).await;
        let Error::Parse(reason) = error else {
            panic!("{error:?}");
        };
        let start = "unexpected answer from the Galaxy Store: malformed XML";
        assert!(reason.starts_with(start), "{reason}");
    }
    let long = answer(&sample()) + &" ".repeat(64 << 10);
    let (error, _) = resolve(Reply::new(200, long)).await;
    assert!(error.to_string().contains("longer than 65536 bytes"));
}

#[tokio::test]
async fn refusal_ends_the_search() {
    for message in [
        "Application is not approved as stub",
        "Application is not allowed to use stubDownload",
        "something new",
    ] {
        let (error, requests) = resolve(Reply::new(200, answer(&refusal("0", message)))).await;
        assert!(!matches!(error, Error::ArchNotAvailable { .. }));
        assert_eq!(requests, 1, "{message}");
    }
}

#[test]
fn both_widths_are_asked_for() {
    for abi in [Abi::Arm64V8a, Abi::X86_64, Abi::Mips64, Abi::Riscv64] {
        let expected = [Width::Bits64, Width::Bits32];
        assert_eq!(Width::starting_with(abi), expected, "{abi}");
    }
    for abi in [Abi::ArmeabiV7a, Abi::Armeabi, Abi::X86, Abi::Mips] {
        let expected = [Width::Bits32, Width::Bits64];
        assert_eq!(Width::starting_with(abi), expected, "{abi}");
    }
}
