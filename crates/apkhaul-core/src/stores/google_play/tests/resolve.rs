use super::super::proto::{AppFileMetadata, DexMetadata, SplitDeliveryData};
use super::*;
use crate::Error;
use crate::model::{
    Abi, ArtifactKind, Checksum, DownloadArtifact, ReleaseVariant, TrustLevel, VersionQuery,
};
use crate::tests::log::Log;

const SHA1: [u8; 20] = [0xfb; 20];
const SHA256: [u8; 32] = [0xef; 32];

fn sha256() -> Option<String> {
    Some("7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-8=".into())
}

fn split(request: &Request, name: &str) -> SplitDeliveryData {
    SplitDeliveryData {
        name: Some(name.into()),
        download_size: Some(5),
        sha1: sha1(),
        download_url: file(request, name),
        sha256: sha256(),
    }
}

fn expansion(request: &Request, file_type: i32) -> AppFileMetadata {
    AppFileMetadata {
        file_type: Some(file_type),
        version_code: Some(40),
        size: Some(7),
        download_url: file(request, "obb"),
        sha1: sha1(),
    }
}

/// Everything that a package can consist of.
fn everything(request: &Request) -> AndroidAppDeliveryData {
    AndroidAppDeliveryData {
        download_size: Some(6_000_000_000),
        sha256: sha256(),
        additional_file: vec![expansion(request, 0), expansion(request, 1)],
        split_delivery_data: vec![
            split(request, "config.arm64_v8a"),
            split(request, "config.en"),
        ],
        dex_metadata: Some(DexMetadata {
            download_size: Some(9),
            sha256: sha256(),
            download_url: file(request, "dm"),
        }),
        served_version_code: Some(42),
        ..base(request)
    }
}

/// Starts a server that delivers this.
async fn delivers(
    data: impl Fn(&Request) -> AndroidAppDeliveryData + Send + Sync + 'static,
) -> Server {
    google(move |_, request| {
        (path(request) == "/fdfe/delivery").then(|| delivery(Some(1), Some(data(request))))
    })
    .await
}

fn only_variant(release: ResolvedRelease) -> ReleaseVariant {
    let [variant] = <[_; 1]>::try_from(release.variants).unwrap();
    variant
}

fn version_code(code: i64) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionCode(code),
        ..ResolveQuery::default()
    }
}

fn abis(abis: &[Abi]) -> ResolveQuery {
    ResolveQuery {
        abis: abis.to_vec(),
        ..ResolveQuery::default()
    }
}

#[tokio::test]
async fn release_has_all_files_with_size_and_checksums() {
    let server = delivers(everything).await;
    let lines = format!("{AAS}\ninclude_dex_metadata = true");

    let release = resolve(&store(&server, &lines)).await.unwrap();

    assert_eq!(release.source, "google-play");
    assert_eq!(release.package_id.as_str(), APP);
    assert_eq!(release.version_name.as_deref(), Some("4.2"));
    assert_eq!(release.trust_level, TrustLevel::OfficialStore);
    let variant = only_variant(release);
    assert_eq!(variant.version_code, Some(42));
    assert_eq!(variant.abis, [Abi::Arm64V8a]);
    let both = vec![Checksum::Sha256(SHA256), Checksum::Sha1(SHA1)];
    let expected = [
        (ArtifactKind::Apk, None, "base.apk", 6_000_000_000, &both),
        (
            ArtifactKind::SplitApk,
            Some("config.arm64_v8a"),
            "config.arm64_v8a",
            5,
            &both,
        ),
        (
            ArtifactKind::SplitApk,
            Some("config.en"),
            "config.en",
            5,
            &both,
        ),
        (
            ArtifactKind::DexMetadata,
            None,
            "dm",
            9,
            &both[..1].to_vec(),
        ),
        (
            ArtifactKind::Obb,
            Some("main.40.org.example.app.obb"),
            "obb",
            7,
            &both[1..].to_vec(),
        ),
        (
            ArtifactKind::Obb,
            Some("patch.40.org.example.app.obb"),
            "obb",
            7,
            &both[1..].to_vec(),
        ),
    ];
    let expected = expected.map(|(kind, name, path, size, checksums)| DownloadArtifact {
        kind,
        name: name.map(str::to_owned),
        url: crate::model::DownloadUrl::parse(
            server.url(&format!("/files/{path}?token=hunter2")).as_str(),
        )
        .unwrap(),
        size: Some(size),
        checksums: checksums.clone(),
    });
    assert_eq!(variant.artifacts, expected);
}

#[tokio::test]
async fn requests_name_the_package_and_the_version() {
    let server = google(|_, _| None).await;

    resolve(&store(&server, AAS)).await.unwrap();

    for (call, method, expected) in [
        ("/fdfe/details", "GET", vec![("doc", APP)]),
        (
            "/fdfe/purchase",
            "POST",
            vec![("ot", "1"), ("doc", APP), ("vc", "42")],
        ),
        (
            "/fdfe/delivery",
            "GET",
            vec![
                ("ot", "1"),
                ("doc", APP),
                ("vc", "42"),
                ("dtok", "delivery-hunter2"),
            ],
        ),
    ] {
        let request = request_to(&server, call, 0);
        assert!(request.line.starts_with(method), "{}", request.line);
        let query = request.line.split_once('?').unwrap().1;
        let expected = expected
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()));
        assert_eq!(fields(query.as_bytes()), expected.collect::<Vec<_>>());
        assert_eq!(request.header("authorization"), Some("Bearer ya29.hunter2"));
        assert!(request.body.is_empty());
    }
    // The host of the files must not see the credentials.
    let download = request_to(&server, "/files/base.apk", 0);
    assert_eq!(download.header("authorization"), None);
    assert_eq!(download.header("x-dfe-cookie"), None);
}

#[tokio::test]
async fn files_that_are_switched_off_are_left_out() {
    let server = delivers(|request| AndroidAppDeliveryData {
        split_delivery_data: vec![],
        ..everything(request)
    })
    .await;
    let kinds = async |lines: &str| {
        let store = store(&server, &format!("{AAS}\n{lines}"));
        let variant = only_variant(resolve(&store).await.unwrap());
        let kinds = variant.artifacts.iter().map(|file| file.kind);
        kinds.collect::<Vec<_>>()
    };
    let (apk, obb) = (ArtifactKind::Apk, ArtifactKind::Obb);

    assert_eq!(kinds("").await, [apk, obb, obb]);
    assert_eq!(kinds("split_apk = false").await, [apk, obb, obb]);
    assert_eq!(kinds("include_additional_files = false").await, [apk]);
    assert_eq!(
        kinds("include_additional_files = false\ninclude_dex_metadata = true").await,
        [apk, ArtifactKind::DexMetadata]
    );
}

#[tokio::test]
async fn left_out_expansion_files_are_logged() {
    let (log, _guards) = Log::start();
    let query = ResolveQuery::default();
    let lines = format!("{AAS}\ninclude_additional_files = false");
    let server = delivers(everything).await;

    resolve_with(&store(&server, &lines), &query).await.unwrap();
    assert!(log.text().contains("left out the expansion files"));
    assert!(log.text().contains(APP));

    let (log, _guards) = Log::start();
    let server = google(|_, _| None).await;
    resolve_with(&store(&server, &lines), &query).await.unwrap();
    assert!(!log.text().contains("left out"));
}

#[tokio::test]
async fn split_package_is_unsupported_without_splits() {
    let server = delivers(everything).await;

    let result = resolve(&store(&server, &format!("{AAS}\nsplit_apk = false"))).await;

    let Err(Error::Unsupported(message)) = result else {
        panic!("{result:?}");
    };
    assert!(message.contains("2 split APKs"), "{message}");
    assert!(message.contains("`split_apk`"), "{message}");
}

#[tokio::test]
async fn version_can_be_pinned_by_its_code() {
    let server = google(|_, _| None).await;
    let store = store(&server, AAS);

    // The store describes only the version that it offers now.
    for (code, name) in [(42, Some("4.2")), (41, None), (i64::MAX, None)] {
        let release = resolve_with(&store, &version_code(code)).await.unwrap();
        assert_eq!(release.version_name.as_deref(), name);
        assert_eq!(only_variant(release).version_code, Some(code));
    }

    for (number, code) in ["42", "41", "9223372036854775807"].iter().enumerate() {
        for call in ["/fdfe/purchase", "/fdfe/delivery"] {
            let line = request_to(&server, call, number).line;
            assert!(line.contains(&format!("&vc={code}")), "{line}");
        }
    }
}

#[tokio::test]
async fn another_version_than_the_requested_one_is_not_returned() {
    let server = delivers(everything).await;

    let result = resolve_with(&store(&server, AAS), &version_code(41)).await;

    let Err(Error::VersionNotFound { version, .. }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(version, VersionQuery::VersionCode(41));
}

#[tokio::test]
async fn latest_version_is_the_delivered_one() {
    for (served, code, name) in [
        (None, 42, Some("4.2")),
        (Some(0), 42, Some("4.2")),
        (Some(42), 42, Some("4.2")),
        // The name in the details is that of 42.
        (Some(43), 43, None),
        (Some(41), 41, None),
    ] {
        let server = delivers(move |request| AndroidAppDeliveryData {
            served_version_code: served,
            ..base(request)
        })
        .await;
        let release = resolve(&store(&server, AAS)).await.unwrap();
        assert_eq!(release.version_name.as_deref(), name, "{served:?}");
        assert_eq!(only_variant(release).version_code, Some(code));
    }
    for (served, query) in [
        (-1, ResolveQuery::default()),
        (-1, version_code(42)),
        (43, version_code(42)),
    ] {
        let server = delivers(move |request| AndroidAppDeliveryData {
            served_version_code: Some(served),
            ..base(request)
        })
        .await;
        let result = resolve_with(&store(&server, AAS), &query).await;
        assert!(
            matches!(result, Err(Error::VersionNotFound { .. })),
            "{served}: {result:?}"
        );
    }
}

#[tokio::test]
async fn delivery_works_without_a_token() {
    for token in [None, Some("")] {
        let server =
            google(move |_, request| (path(request) == "/fdfe/purchase").then(|| bought(token)))
                .await;

        resolve(&store(&server, AAS)).await.unwrap();

        let line = request_to(&server, "/fdfe/delivery", 0).line;
        assert!(line.contains("&vc=42"), "{line}");
        assert!(!line.contains("dtok"), "{line}");
    }
}

#[tokio::test]
async fn expansion_file_has_the_defaults_of_the_app() {
    for (file_type, version_code, name) in [
        (None, Some(40), "main.40.org.example.app.obb"),
        (Some(1), None, "patch.42.org.example.app.obb"),
        (Some(1), Some(0), "patch.42.org.example.app.obb"),
        (None, None, "main.42.org.example.app.obb"),
    ] {
        let server = delivers(move |request| AndroidAppDeliveryData {
            additional_file: vec![AppFileMetadata {
                file_type,
                version_code,
                ..expansion(request, 0)
            }],
            ..base(request)
        })
        .await;
        let variant = only_variant(resolve(&store(&server, AAS)).await.unwrap());
        assert_eq!(variant.artifacts[1].name.as_deref(), Some(name));
    }
}

#[tokio::test]
async fn unanswerable_queries_are_refused_before_any_request() {
    let server = google(|_, _| None).await;
    let store = store(&server, AAS);

    for code in [0, -1, i64::MIN] {
        let result = resolve_with(&store, &version_code(code)).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
    for query in [
        ResolveQuery {
            version: VersionQuery::VersionName("4.2".into()),
            ..ResolveQuery::default()
        },
        ResolveQuery {
            region: Some("US".into()),
            ..ResolveQuery::default()
        },
        ResolveQuery {
            all_variants: true,
            ..ResolveQuery::default()
        },
        ResolveQuery {
            target_sdk: Some(20),
            ..ResolveQuery::default()
        },
        ResolveQuery {
            target_sdk: Some(38),
            ..ResolveQuery::default()
        },
    ] {
        let result = resolve_with(&store, &query).await;
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }
    for locale in [
        "",
        "e",
        "en US",
        "en-",
        "en_US\r\nx: y",
        "e1",
        "en-a-b-c-d",
        "en-abcdefghi",
    ] {
        let query = ResolveQuery {
            locale: Some(locale.into()),
            ..ResolveQuery::default()
        };
        let result = resolve_with(&store, &query).await;
        assert!(
            matches!(result, Err(Error::Parse(_))),
            "{locale:?}: {result:?}"
        );
    }
    let id = APP.parse().unwrap();
    let result = store.list_versions(&id, &ResolveQuery::default()).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert!(server.requests().is_empty());
}

#[test]
fn capabilities_match_what_a_query_can_ask_for() {
    let config = options("");
    let client = HttpClient::for_store(&config, GOOGLE_PLAY, RetryPolicy::default());
    let store = GooglePlay::new(&config, client.unwrap()).unwrap();

    assert_eq!(store.id(), "google-play");
    assert_eq!(GooglePlay::ID, store.id());
    let capabilities = store.capabilities();
    assert_eq!(capabilities.max_trust_level, TrustLevel::OfficialStore);
    assert!(capabilities.version_code);
    assert!(!capabilities.version_name);
    assert!(!capabilities.list_versions);
}

#[tokio::test]
async fn locale_of_the_query_replaces_the_configured_one() {
    let server = google(|_, _| None).await;
    let store = store(&server, &format!("{AAS}\nlocale = 'pt-BR'"));

    for (number, (locale, sent)) in [
        (None, ["pt_BR", "pt-BR"]),
        (Some("de"), ["de", "de"]),
        (Some("zh-Hant-TW"), ["zh_Hant_TW", "zh-Hant-TW"]),
    ]
    .into_iter()
    .enumerate()
    {
        let query = ResolveQuery {
            locale: locale.map(str::to_owned),
            ..ResolveQuery::default()
        };
        resolve_with(&store, &query).await.unwrap();

        let details = request_to(&server, "/fdfe/details", number);
        assert_eq!(details.header("x-dfe-userlanguages"), Some(sent[0]));
        assert_eq!(details.header("accept-language"), Some(sent[1]));
    }
}

#[test]
fn malformed_locale_in_the_configuration_is_an_error() {
    let url = "https://example.com".parse().unwrap();

    let result = build(&url, &options("locale = 'english!'")).map(|_| ());

    assert!(matches!(result, Err(Error::InvalidConfig(_))), "{result:?}");
}

/// Resolves a query while the store delivers a base APK with libraries for these ABIs.
async fn resolve_apk(libraries: &'static [&str], query: &ResolveQuery) -> Result<Vec<Abi>> {
    let reply = end_of(&apk(libraries));
    let release = resolve_if("/files/base.apk", reply, AAS, query).await?;
    Ok(only_variant(release).abis)
}

#[tokio::test]
async fn abis_come_from_the_delivered_files() {
    let any = ResolveQuery::default();
    let arm = abis(&[Abi::X86_64, Abi::Arm64V8a]);

    assert_eq!(resolve_apk(&[], &any).await.unwrap(), [Abi::Universal]);
    assert_eq!(resolve_apk(&[], &arm).await.unwrap(), [Abi::Universal]);
    let both = &["armeabi-v7a", "arm64-v8a"];
    let expected = [Abi::Arm64V8a, Abi::ArmeabiV7a];
    assert_eq!(resolve_apk(both, &any).await.unwrap(), expected);
    assert_eq!(resolve_apk(both, &arm).await.unwrap(), expected);
}

#[tokio::test]
async fn abis_are_found_behind_a_redirect() {
    let server = google(|_, request| match path(request) {
        "/files/base.apk" => {
            let target = file(request, "moved.apk").unwrap();
            Some(Reply::new(302, "").with("location", target))
        }
        "/files/moved.apk" => Some(end_of(&apk(&["x86"]))),
        _ => None,
    })
    .await;

    let release = resolve(&store(&server, AAS)).await.unwrap();

    assert_eq!(only_variant(release).abis, [Abi::X86]);
}

#[tokio::test]
async fn build_for_another_abi_is_not_returned() {
    for requested in [vec![Abi::Arm64V8a], vec![Abi::Arm64V8a, Abi::X86]] {
        let result = resolve_apk(&["x86_64"], &abis(&requested)).await;
        let Err(Error::ArchNotAvailable {
            requested: actual, ..
        }) = result
        else {
            panic!("{result:?}");
        };
        assert_eq!(actual, requested);
    }
    let result = resolve_apk(&["arm64-v8a"], &abis(&[Abi::Universal])).await;
    assert!(
        matches!(result, Err(Error::ArchNotAvailable { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn unknown_abis_are_not_guessed() {
    let whole_file = Reply::new(200, "whole file");

    let result = resolve_if("/files/base.apk", whole_file, AAS, &abis(&[Abi::X86])).await;

    assert_eq!(only_variant(result.unwrap()).abis, []);
}

#[tokio::test]
async fn device_claims_only_the_requested_abis_and_sdk() {
    let server = google(|_, _| None).await;
    let query = ResolveQuery {
        target_sdk: Some(30),
        ..abis(&[Abi::ArmeabiV7a, Abi::Universal, Abi::X86])
    };

    resolve_with(&store(&server, AAS), &query).await.unwrap();

    let upload = request_to(&server, "/fdfe/uploadDeviceConfig", 0);
    let message = super::super::proto::UploadDeviceConfigRequest::decode(&upload.body).unwrap();
    let platforms = message.device_configuration.unwrap().native_platform;
    assert_eq!(platforms, ["armeabi-v7a", "x86"]);
    let details = request_to(&server, "/fdfe/details", 0);
    let agent = details.header("user-agent").unwrap();
    for part in [
        "sdk=30,",
        "platformVersionRelease=11,",
        "supportedAbis=armeabi-v7a;x86)",
    ] {
        assert!(agent.contains(part), "{agent}");
    }
}
