use serde_json::json;

use super::{
    ARM32, ARM64, X64, abis, adapter, apk, bundle, count, name, package, pinned, store, success,
};
use crate::Error;
use crate::model::{Abi, ResolveQuery, TrustLevel, VersionInfo, VersionQuery};
use crate::store::Store;
use crate::tests::server::Server;

const TRUSTED: TrustLevel = TrustLevel::ThirdPartyTrusted;
const UNTRUSTED: TrustLevel = TrustLevel::ThirdPartyUntrusted;

fn info(name: &str, code: i64, abis: &[Abi], trust_level: TrustLevel) -> VersionInfo {
    VersionInfo {
        version_name: (!name.is_empty()).then(|| name.into()),
        version_code: Some(code),
        abis: abis.to_vec(),
        trust_level,
    }
}

/// Codes of the listed versions.
fn codes(versions: &[VersionInfo]) -> Vec<i64> {
    let codes = versions.iter().map(|version| version.version_code.unwrap());
    codes.collect()
}

#[tokio::test]
async fn highest_version_code_comes_first_whatever_the_store_prefers() {
    let samples = [
        apk("1.0", 10, &[ARM64, X64]),
        bundle("2.0", 20, &[ARM64]),
        apk("3.0", 30, &[]).rank("UNKNOWN"),
        apk("4.0", 40, &[ARM32]).rank("WARNING"),
        // Neither is the name of an ABI.
        apk("5.0", 50, &[])
            .rank("UNKNOWN")
            .cpus(&["universal", "future"]),
    ];
    let (_server, adapter) = store(&samples).await;

    let versions = adapter
        .list_versions(&package(), &ResolveQuery::default())
        .await
        .unwrap();

    assert_eq!(
        versions,
        [
            info("5.0", 50, &[], UNTRUSTED),
            info("4.0", 40, &[ARM32], UNTRUSTED),
            // Nothing tells whether it has native code.
            info("3.0", 30, &[], UNTRUSTED),
            info("2.0", 20, &[], TRUSTED),
            info("1.0", 10, &[ARM64, X64], TRUSTED),
        ]
    );
    let latest = adapter.resolve(&package(), &ResolveQuery::default()).await;
    assert_eq!(latest.unwrap().version_name.as_deref(), Some("2.0"));
}

#[tokio::test]
async fn long_list_with_duplicates_is_complete() {
    let mut samples = Vec::new();
    for number in 0..120 {
        let name: &str = Box::leak(format!("1.{number}").into_boxed_str());
        samples.push(apk(name, 1000 + number, &[]));
        if number % 4 == 0 {
            // Somebody else uploaded it too.
            samples.push(apk(name, 1000 + number, &[]).id(5000 + number.unsigned_abs()));
        }
    }
    let (server, adapter) = store(&samples).await;

    let versions = adapter
        .list_versions(&package(), &ResolveQuery::default())
        .await
        .unwrap();

    assert_eq!(codes(&versions), (1000..1120).rev().collect::<Vec<_>>());
    let requests = server.requests();
    let offsets = requests
        .iter()
        .map(|it| super::parameters(it)["offset"].clone());
    assert_eq!(offsets.collect::<Vec<_>>()[..3], ["0", "40", "72"]);
}

/// A server whose list never ends. Each answer has one version, given by the offset.
async fn endless(id: fn(usize) -> usize) -> (Server, super::Aptoide) {
    let server = Server::start(move |_, request| {
        let parameters = super::parameters(request);
        let host = request.header("host").unwrap();
        let device = super::Device::default();
        match parameters.get("offset") {
            Some(offset) => {
                let id = id(offset.parse().unwrap());
                let mut app = apk("", id as i64 + 1, &[]).describe(host, &device);
                app["file"]["vername"] = json!(format!("1.{id}"));
                success("list", json!([app]))
            }
            None => {
                let id: i64 = parameters["app_id"].parse().unwrap();
                let mut app = apk("", id, &[]).describe(host, &device);
                app["file"]["vername"] = json!(format!("1.{}", id - 1));
                success("data", app)
            }
        }
    })
    .await;
    let adapter = adapter(&server);
    (server, adapter)
}

#[tokio::test]
async fn endless_list_is_an_error_unless_the_version_was_found() {
    let (server, adapter) = endless(|offset| offset).await;
    let query = ResolveQuery::default();
    let error = adapter.list_versions(&package(), &query).await.unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
    assert!(error.to_string().contains("50 requests"), "{error}");
    assert_eq!(server.requests().len(), 50);

    let last = pinned(name("1.49"), query.clone());
    let versions = adapter.list_versions(&package(), &last).await.unwrap();
    assert_eq!(codes(&versions), [50]);

    let beyond = pinned(name("1.50"), query);
    let error = adapter.list_versions(&package(), &beyond).await;
    assert!(matches!(error, Err(Error::Unsupported(_))), "{error:?}");
}

#[tokio::test]
async fn list_that_repeats_itself_is_an_error() {
    let (server, adapter) = endless(|_| 0).await;
    let query = ResolveQuery::default();
    let error = adapter.list_versions(&package(), &query).await.unwrap_err();
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(error.to_string().contains("repeats itself"), "{error}");
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn versions_for_several_abis_are_put_together() {
    let samples = [
        apk("0.9", 9, &[ARM64, ARM32]),
        apk("1.0", 10, &[ARM64]),
        apk("1.0", 10, &[ARM32]).id(11),
        // Only the build for one ABI is trusted.
        apk("2.0", 20, &[ARM64]).rank("UNKNOWN"),
        apk("2.0", 20, &[ARM32]).id(21),
        apk("3.0", 30, &[ARM64]),
        apk("3.0", 30, &[ARM32]).id(31).rank("UNKNOWN"),
        // The ABIs of one upload are unknown, so those of the version are too.
        apk("4.0", 40, &[ARM64]),
        bundle("4.0", 40, &[ARM32]).id(41),
        apk("5.0", 56, &[ARM64]),
        apk("5.0", 55, &[ARM32]),
        apk("6.0", 60, &[X64]),
    ];
    let (server, adapter) = store(&samples).await;

    let query = abis(&[ARM64, ARM32, ARM64]);
    let versions = adapter.list_versions(&package(), &query).await.unwrap();

    assert_eq!(
        versions,
        [
            info("5.0", 56, &[ARM64], TRUSTED),
            info("5.0", 55, &[ARM32], TRUSTED),
            info("4.0", 40, &[], TRUSTED),
            info("3.0", 30, &[ARM64], TRUSTED),
            info("2.0", 20, &[ARM32], TRUSTED),
            info("1.0", 10, &[ARM64, ARM32], TRUSTED),
            info("0.9", 9, &[ARM64, ARM32], TRUSTED),
        ]
    );
    // Two answers for each ABI, the second one empty.
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn listed_trust_is_that_of_the_release() {
    let samples = [
        apk("1.0", 10, &[ARM64]).rank("UNKNOWN"),
        apk("1.0", 10, &[ARM32]).id(11).rank("WARNING"),
        apk("2.0", 20, &[ARM64]).rank("CRITICAL"),
        apk("2.0", 20, &[ARM32]).id(21),
        apk("3.0", 30, &[ARM64]),
        apk("3.0", 30, &[ARM64]).id(31).rank("UNKNOWN"),
    ];
    let (_server, adapter) = store(&samples).await;
    for abis in [&[][..], &[ARM64], &[ARM32], &[ARM64, ARM32]] {
        let query = super::abis(abis);
        let versions = adapter.list_versions(&package(), &query).await.unwrap();
        assert!(!versions.is_empty());
        for listed in versions {
            let code = VersionQuery::VersionCode(listed.version_code.unwrap());
            for version in [name(listed.version_name.as_deref().unwrap()), code] {
                let query = pinned(version, query.clone());
                let release = adapter.resolve(&package(), &query).await.unwrap();
                assert_eq!(release.trust_level, listed.trust_level, "{query:?}");
                let relisted = adapter.list_versions(&package(), &query).await.unwrap();
                assert_eq!(relisted, std::slice::from_ref(&listed), "{query:?}");
            }
        }
    }
}

#[tokio::test]
async fn query_restricts_the_list() {
    let samples = [
        apk("1.0", 10, &[ARM64]).min_sdk(19),
        apk("2.0", 25, &[ARM32]),
        apk("2.0", 26, &[ARM64]),
        apk("3.0", 30, &[ARM64]).min_sdk(33),
    ];
    let (_server, adapter) = store(&samples).await;
    let default = ResolveQuery::default();
    let sdk = |sdk| ResolveQuery {
        target_sdk: Some(sdk),
        ..ResolveQuery::default()
    };
    for (query, expected) in [
        // One for each name
        (default.clone(), &[30, 26, 10][..]),
        (sdk(32), &[26, 10]),
        (sdk(20), &[10]),
        (sdk(18), &[]),
        (abis(&[ARM32]), &[25]),
        (abis(&[X64]), &[]),
        (abis(&[Abi::Universal]), &[]),
        (pinned(name("2.0"), default.clone()), &[26]),
        (pinned(name("2.0"), abis(&[ARM64, ARM32])), &[26, 25]),
        (pinned(name("2"), default.clone()), &[]),
        // The list for any ABI doesn't have it.
        (
            pinned(VersionQuery::VersionCode(25), default.clone()),
            &[25],
        ),
        (pinned(VersionQuery::VersionCode(25), abis(&[ARM64])), &[]),
        (pinned(VersionQuery::VersionCode(3), default), &[]),
    ] {
        let versions = adapter.list_versions(&package(), &query).await.unwrap();
        assert_eq!(codes(&versions), expected, "{query:?}");
    }
}

#[tokio::test]
async fn missing_package_is_not_an_empty_list() {
    let (_server, adapter) = store(&[]).await;
    for query in [ResolveQuery::default(), abis(&[ARM64, ARM32])] {
        let result = adapter.list_versions(&package(), &query).await;
        assert!(
            matches!(&result, Err(Error::NotFound(id)) if *id == package()),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn empty_list_in_an_excluded_country_says_so() {
    let mut sample = apk("1.0", 10, &[]);
    sample.excluded_country = Some("BE");
    let (server, adapter) = store(&[sample]).await;
    let region = |region: &str, version| ResolveQuery {
        version,
        region: Some(region.into()),
        ..ResolveQuery::default()
    };
    for version in [
        VersionQuery::Latest,
        name("1.0"),
        VersionQuery::VersionCode(10),
    ] {
        let query = region("be", version.clone());
        let errors = [
            adapter.list_versions(&package(), &query).await.err(),
            adapter.resolve(&package(), &query).await.err(),
        ];
        for error in errors {
            assert!(
                matches!(&error, Some(Error::RegionNotAvailable { package: id, region: Some(region) })
                    if *id == package() && region == "BE"),
                "{error:?}"
            );
        }
        let query = region("US", version);
        let versions = adapter.list_versions(&package(), &query).await.unwrap();
        assert_eq!(codes(&versions), [10]);
        adapter.resolve(&package(), &query).await.unwrap();
    }
    // Every request says it, also those for the modules.
    let api = count(&server, "GET /api/");
    assert_eq!(count(&server, "country="), api);
    assert_eq!(count(&server, "country=be"), 0);
}

#[tokio::test]
async fn unusable_options_are_errors_without_a_request() {
    let (server, adapter) = store(&[apk("1.0", 10, &[])]).await;
    let locale = ResolveQuery {
        locale: Some("de".into()),
        ..ResolveQuery::default()
    };
    let error = adapter.list_versions(&package(), &locale).await;
    assert!(matches!(error, Err(Error::Unsupported(_))), "{error:?}");
    let error = adapter.resolve(&package(), &locale).await;
    assert!(matches!(error, Err(Error::Unsupported(_))), "{error:?}");

    for region in ["", "U", "USA", "U1", "é", "U&"] {
        let query = ResolveQuery {
            region: Some(region.into()),
            ..ResolveQuery::default()
        };
        let error = adapter.list_versions(&package(), &query).await;
        assert!(matches!(error, Err(Error::Parse(_))), "{region}: {error:?}");
        let error = adapter.resolve(&package(), &query).await;
        assert!(matches!(error, Err(Error::Parse(_))), "{region}: {error:?}");
    }
    assert!(server.requests().is_empty());
}
