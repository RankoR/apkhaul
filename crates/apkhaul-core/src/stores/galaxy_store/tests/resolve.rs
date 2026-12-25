use super::{
    NO_MATCH, Sample, abis, adapter, answer, apk, asked, offer, package, query, refusal, server,
};
use crate::model::{Abi, ArtifactKind, ResolveQuery, ResolvedRelease, TrustLevel, VersionQuery};
use crate::store::Store;
use crate::tests::server::{Reply, Server};
use crate::{Error, Result};

const ARM64: Abi = Abi::Arm64V8a;
const ARM32: Abi = Abi::ArmeabiV7a;

/// Resolves a query. Returns the API levels and `abiType`s that the store was asked for too.
async fn resolve_with(
    samples: &[Sample],
    options: &str,
    query: &ResolveQuery,
) -> (Result<ResolvedRelease>, Vec<(String, String)>) {
    let server = server(samples).await;
    let result = adapter(&server, options).resolve(&package(), query).await;
    (result, asked(&server))
}

async fn resolve(samples: &[Sample], query: &ResolveQuery) -> Result<ResolvedRelease> {
    resolve_with(samples, "", query).await.0
}

/// `versionCode` and ABIs of the only variant.
fn found(result: Result<ResolvedRelease>) -> (i64, Vec<Abi>) {
    let [variant] = &result.unwrap().variants[..] else {
        panic!("more or less than one variant");
    };
    (variant.version_code.unwrap(), variant.abis.clone())
}

fn pinned(version: VersionQuery, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery { version, ..query }
}

fn name(name: &str) -> VersionQuery {
    VersionQuery::VersionName(name.into())
}

fn for_sdk(sdk: u32, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        target_sdk: Some(sdk),
        ..query
    }
}

fn requests(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let expected = expected.iter();
    expected
        .map(|(sdk, width)| ((*sdk).to_owned(), (*width).to_owned()))
        .collect()
}

/// A newer version for 64-bit phones, like Samsung Internet.
fn two_versions() -> [Sample; 2] {
    [
        apk("2.0", 22, &["64"], &[ARM64]),
        apk("1.0", 10, &["32"], &[ARM32]),
    ]
}

#[tokio::test]
async fn release_has_what_the_store_says() {
    let sample = apk("1.0", 10, &["64"], &[ARM64]);
    let server = server(std::slice::from_ref(&sample)).await;
    let store = adapter(&server, "");

    let release = store.resolve(&package(), &ResolveQuery::default()).await;

    let release = release.unwrap();
    assert_eq!(release.source, "galaxy-store");
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("1.0"));
    assert_eq!(release.trust_level, TrustLevel::OfficialStore);
    let [variant] = &release.variants[..] else {
        panic!("{release:?}");
    };
    assert_eq!(variant.version_code, Some(10));
    assert_eq!(variant.abis, []);
    let [artifact] = &variant.artifacts[..] else {
        panic!("{variant:?}");
    };
    assert_eq!(artifact.kind, ArtifactKind::Apk);
    assert_eq!(artifact.size, Some(sample.content.len() as u64));
    assert_eq!(*artifact.url.expose(), server.url("/files/0"));
    // Nobody asked for an ABI, so there was no reason to look into the file.
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn first_abi_decides_which_build_is_asked_for() {
    let samples = two_versions();
    for (requested, expected, asked) in [
        (&[ARM64][..], (22, vec![ARM64]), "64"),
        (&[ARM64, ARM32], (22, vec![ARM64]), "64"),
        (&[ARM32], (10, vec![ARM32]), "32"),
        (&[ARM32, ARM64], (10, vec![ARM32]), "32"),
        (&[Abi::Universal, ARM32], (10, vec![ARM32]), "32"),
    ] {
        let (result, requested) = resolve_with(&samples, "", &abis(requested)).await;
        assert_eq!(found(result), expected);
        assert_eq!(requested, requests(&[("37", asked)]));
    }
    let query = ResolveQuery::default();
    let (result, _) = resolve_with(&samples, "arch = 'armeabi-v7a'", &query).await;
    assert_eq!(found(result).0, 10);
    let (result, _) = resolve_with(&samples, "arch = 'armeabi-v7a'", &abis(&[ARM64])).await;
    assert_eq!(found(result).0, 22);
}

#[tokio::test]
async fn other_width_is_the_second_choice() {
    // Nothing for 64 bits at all
    let only_32 = [apk("1.0", 10, &["32"], &[ARM32])];
    let both = requests(&[("37", "64"), ("37", "32")]);
    for query in [abis(&[]), abis(&[ARM64, ARM32])] {
        let (result, asked) = resolve_with(&only_32, "", &query).await;
        assert_eq!(found(result).0, 10);
        assert_eq!(asked, both);
    }
    // A build for 64 bits that none of the ABIs can run
    let query = abis(&[Abi::X86_64, ARM32]);
    let (result, asked) = resolve_with(&two_versions(), "", &query).await;
    assert_eq!(found(result), (10, vec![ARM32]));
    assert_eq!(asked, both);
    // A build with 32-bit code only, which the store has for both
    let shared = [apk("1.0", 10, &["32", "64"], &[ARM32])];
    let (result, asked) = resolve_with(&shared, "", &abis(&[ARM64, ARM32])).await;
    assert_eq!(found(result), (10, vec![ARM32]));
    assert_eq!(asked, requests(&[("37", "64")]));
}

#[tokio::test]
async fn build_must_run_on_a_requested_abi() {
    for requested in [&[Abi::X86][..], &[Abi::X86_64, Abi::X86], &[Abi::Universal]] {
        let result = resolve(&two_versions(), &abis(requested)).await;
        let Err(Error::ArchNotAvailable {
            package: id,
            requested: it,
        }) = result
        else {
            panic!("{result:?}");
        };
        assert_eq!((id, &*it), (package(), requested));
    }
    let only_32 = [apk("1.0", 10, &["32"], &[ARM32])];
    let result = resolve(&only_32, &abis(&[ARM64])).await;
    assert!(matches!(result, Err(Error::ArchNotAvailable { .. })));

    let without_code = [apk("1.0", 10, &["32", "64"], &[])];
    let result = resolve(&without_code, &abis(&[Abi::Universal])).await;
    assert_eq!(found(result), (10, vec![Abi::Universal]));
}

#[tokio::test]
async fn abis_of_a_file_without_ranges_stay_unknown() {
    let sample = Sample {
        has_ranges: false,
        ..apk("1.0", 10, &["64"], &[ARM64])
    };

    let result = resolve(std::slice::from_ref(&sample), &abis(&[ARM64])).await;
    let Err(Error::Unsupported(reason)) = result else {
        panic!("{result:?}");
    };
    assert!(reason.contains("finding out the ABIs"), "{reason}");
    let result = resolve(&[sample], &abis(&[])).await;
    assert_eq!(found(result), (10, vec![]));
}

#[tokio::test]
async fn only_the_newest_version_can_be_requested() {
    let samples = two_versions();
    for (version, expected) in [
        (name("2.0"), 22),
        (VersionQuery::VersionCode(22), 22),
        // The newest one for 32 bits
        (name("1.0"), 10),
        (VersionQuery::VersionCode(10), 10),
    ] {
        let result = resolve(&samples, &pinned(version, abis(&[]))).await;
        assert_eq!(found(result).0, expected);
    }
    for version in [name("1.5"), name("2.0 "), VersionQuery::VersionCode(21)] {
        let query = pinned(version.clone(), abis(&[]));
        let (result, asked) = resolve_with(&samples, "", &query).await;
        let Err(Error::VersionNotFound {
            package: id,
            version: it,
        }) = result
        else {
            panic!("{result:?}");
        };
        assert_eq!((id, it), (package(), version));
        assert_eq!(asked, requests(&[("37", "64"), ("37", "32")]));
    }
}

#[tokio::test]
async fn requested_version_for_another_abi_is_not_missing() {
    let samples = two_versions();

    // It exists, but only for 32 bits.
    let result = resolve(&samples, &pinned(name("1.0"), abis(&[ARM64]))).await;
    assert!(matches!(result, Err(Error::ArchNotAvailable { .. })));
    // The order in which the store is asked makes no difference.
    let result = resolve(&samples, &pinned(name("2.0"), abis(&[ARM32]))).await;
    assert!(matches!(result, Err(Error::ArchNotAvailable { .. })));
    let query = pinned(name("2.0"), abis(&[Abi::X86_64]));
    let result = resolve(&samples, &query).await;
    assert!(matches!(result, Err(Error::ArchNotAvailable { .. })));
}

#[tokio::test]
async fn api_level_selects_the_version() {
    let samples = [
        apk("2.0", 20, &["64"], &[ARM64]).sdks(33..=37),
        apk("1.0", 10, &["64"], &[ARM64]).sdks(26..=32),
    ];

    assert_eq!(found(resolve(&samples, &abis(&[])).await).0, 20);
    let old = for_sdk(29, abis(&[]));
    assert_eq!(found(resolve(&samples, &old).await).0, 10);
    let (result, _) = resolve_with(&samples, "sdk = 30", &abis(&[])).await;
    assert_eq!(found(result).0, 10);
}

#[tokio::test]
async fn version_that_needs_a_newer_android_is_not_found() {
    let samples = [apk("2.0", 20, &["64"], &[ARM64]).sdks(33..=37)];

    let query = for_sdk(29, abis(&[ARM64]));
    let (result, asked) = resolve_with(&samples, "", &query).await;
    let Err(Error::VersionNotFound { version, .. }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(version, VersionQuery::Latest);
    let expected = [("29", "64"), ("29", "32"), ("37", "64")];
    assert_eq!(asked, requests(&expected));
}

#[tokio::test]
async fn order_of_the_abis_does_not_change_why_a_build_is_missing() {
    for width in [&["64"][..], &["32"]] {
        let samples = [apk("2.0", 20, width, &[ARM64]).sdks(33..=37)];
        for requested in [
            &[][..],
            &[ARM64],
            &[ARM32],
            &[ARM64, ARM32],
            &[ARM32, ARM64],
        ] {
            let result = resolve(&samples, &for_sdk(29, abis(requested))).await;
            assert!(
                matches!(result, Err(Error::VersionNotFound { .. })),
                "{width:?} {requested:?}: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn builds_for_the_configured_api_level_are_looked_for_with_its_model() {
    // A lower level, a higher one, and one that has the same model
    for (configured, requested, usual) in [
        ("sdk = 37", 29, ("37", "SM-S948B")),
        ("sdk = 29", 36, ("29", "SM-G975F")),
        ("sdk = 35", 30, ("35", "SM-G998B")),
    ] {
        let sdk = usual.0.parse().unwrap();
        let server = server(&[apk("2.0", 20, &["32"], &[]).sdks(sdk..=sdk)]).await;
        let store = adapter(&server, configured);

        let result = store
            .resolve(&package(), &for_sdk(requested, abis(&[])))
            .await;

        assert!(
            matches!(result, Err(Error::VersionNotFound { .. })),
            "{configured}: {result:?}"
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 4, "{configured}");
        for request in &requests[2..] {
            let query = query(request);
            assert_eq!((&*query["sdkVer"], &*query["deviceId"]), usual);
        }
    }
}

#[tokio::test]
async fn configured_device_may_be_why_a_build_is_missing() {
    let samples = [apk("2.0", 20, &["64"], &[ARM64]).sdks(36..=37)];

    let query = for_sdk(33, abis(&[]));
    let (result, asked) = resolve_with(&samples, "device = 'SM-S948B'", &query).await;

    let Err(Error::Unsupported(reason)) = result else {
        panic!("{result:?}");
    };
    assert!(reason.contains("SM-S948B with API level 33"), "{reason}");
    assert!(reason.contains("options device, mcc"), "{reason}");
    assert_eq!(asked, requests(&[("33", "64"), ("33", "32")]));

    let options = "device = 'SM-S948B'\nsdk = 33";
    let (result, _) = resolve_with(&samples, options, &abis(&[])).await;
    let Err(Error::Unsupported(reason)) = result else {
        panic!("{result:?}");
    };
    assert!(reason.contains("options device, sdk, mcc"), "{reason}");
}

#[tokio::test]
async fn failed_look_into_the_file_is_reported() {
    let server = Server::start(|_, request| {
        if !request.line.contains('?') {
            return Reply::new(403, "");
        }
        let host = request.header("host").unwrap();
        let url = format!("http://{host}/file");
        Reply::new(200, answer(&offer("1.0", "10", "1000", &url)))
    })
    .await;
    let store = adapter(&server, "");

    let result = store.resolve(&package(), &abis(&[ARM64])).await;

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
    assert_eq!(asked(&server), requests(&[("37", "64")]));
}

#[tokio::test]
async fn package_for_other_phones_is_unsupported() {
    let samples = [apk("1.0", 10, &["64"], &[]).sdks(20..=20)];
    let both = [("37", "64"), ("37", "32")];
    let with_usual_phone = [("29", "64"), ("29", "32"), ("37", "64"), ("37", "32")];
    for (query, expected) in [
        (abis(&[]), &both[..]),
        // There is no reason to ask again for the same phone.
        (for_sdk(37, abis(&[])), &both),
        (for_sdk(29, abis(&[])), &with_usual_phone),
    ] {
        let (result, asked) = resolve_with(&samples, "", &query).await;
        let Err(Error::Unsupported(reason)) = result else {
            panic!("{result:?}");
        };
        assert!(reason.contains("mcc"), "{reason}");
        assert_eq!(asked, requests(expected));
    }
}

#[tokio::test]
async fn failure_of_the_second_question_is_reported() {
    let server = Server::start(|_, request| {
        let elements = if query(request)["sdkVer"] == "29" {
            refusal("0", NO_MATCH)
        } else {
            refusal("2005", "Account required")
        };
        Reply::new(200, answer(&elements))
    })
    .await;
    let store = adapter(&server, "");

    let result = store.resolve(&package(), &for_sdk(29, abis(&[]))).await;

    assert!(matches!(result, Err(Error::AuthRequired(_))), "{result:?}");
    let expected = [("29", "64"), ("29", "32"), ("37", "64")];
    assert_eq!(asked(&server), requests(&expected));
}

#[tokio::test]
async fn unsupported_queries_need_no_request() {
    let server = server(&two_versions()).await;
    let store = adapter(&server, "");
    let all_variants = ResolveQuery {
        all_variants: true,
        ..ResolveQuery::default()
    };
    let region = ResolveQuery {
        region: Some("DE".into()),
        ..ResolveQuery::default()
    };
    for (query, expected) in [(all_variants, "variants"), (region, "mcc, mnc, and csc")] {
        let error = store.resolve(&package(), &query).await.unwrap_err();
        assert!(matches!(&error, Error::Unsupported(why) if why.contains(expected)));
    }
    let query = ResolveQuery::default();
    let list = store.list_versions(&package(), &query).await;
    assert!(matches!(list, Err(Error::Unsupported(_))));
    assert_eq!(server.requests().len(), 0);

    assert_eq!(store.id(), "galaxy-store");
    let capabilities = store.capabilities();
    assert_eq!(capabilities.max_trust_level, TrustLevel::OfficialStore);
    assert!(!capabilities.list_versions);
    assert!(capabilities.version_name && capabilities.version_code);
}
