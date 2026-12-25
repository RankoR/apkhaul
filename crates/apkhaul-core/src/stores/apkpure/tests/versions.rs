use super::{abis, apk, inspected, package, store, version_name};
use crate::Error;
use crate::model::{Abi, ResolveQuery, TrustLevel, VersionInfo, VersionQuery};
use crate::store::Store;
use crate::stores::apkpure::ApkPure;

/// Names and codes of the versions that match a query.
async fn versions(adapter: &ApkPure, query: &ResolveQuery) -> Vec<(String, i64)> {
    let versions = adapter.list_versions(&package(), query).await.unwrap();
    let versions = versions.into_iter().map(|version| {
        assert_eq!(version.trust_level, TrustLevel::ThirdPartyUntrusted);
        // Nothing has verified them.
        assert_eq!(version.abis, []);
        (version.version_name.unwrap(), version.version_code.unwrap())
    });
    versions.collect()
}

fn listed(versions: &[(&str, i64)]) -> Vec<(String, i64)> {
    let versions = versions.iter();
    versions
        .map(|(name, code)| ((*name).to_owned(), *code))
        .collect()
}

#[tokio::test]
async fn every_version_is_listed_once_and_the_newest_first() {
    let (server, adapter) = store(&[
        apk("1.0", 10, &[]),
        apk("2.0", 25, &[Abi::ArmeabiV7a]),
        apk("2.0", 28, &[Abi::X86_64]),
        apk("2.0", 25, &[Abi::Arm64V8a, Abi::ArmeabiV7a]),
    ])
    .await;

    let found = versions(&adapter, &ResolveQuery::default()).await;

    assert_eq!(found, listed(&[("2.0", 28), ("2.0", 25), ("1.0", 10)]));
    assert!(inspected(&server).is_empty());
}

#[tokio::test]
async fn version_without_a_name_is_listed() {
    let (_server, adapter) = store(&[apk("", 7, &[])]).await;

    let found = adapter
        .list_versions(&package(), &ResolveQuery::default())
        .await;

    assert_eq!(
        found.unwrap(),
        [VersionInfo {
            version_name: None,
            version_code: Some(7),
            abis: Vec::new(),
            trust_level: TrustLevel::ThirdPartyUntrusted,
        }]
    );
}

#[tokio::test]
async fn query_limits_the_list() {
    let (server, adapter) = store(&[
        apk("1.0", 10, &[]),
        apk("2.0", 20, &[Abi::ArmeabiV7a]),
        apk("3.0", 30, &[Abi::X86]).min_sdk(30),
    ])
    .await;

    // The store selects what a device can run.
    let found = versions(&adapter, &abis(&[Abi::Arm64V8a, Abi::Universal])).await;
    assert_eq!(found, listed(&[("2.0", 20), ("1.0", 10)]));

    let found = versions(&adapter, &abis(&[Abi::X86, Abi::Universal])).await;
    assert_eq!(found, listed(&[("3.0", 30), ("1.0", 10)]));

    let old_device = ResolveQuery {
        target_sdk: Some(29),
        ..abis(&[Abi::X86])
    };
    assert_eq!(
        versions(&adapter, &old_device).await,
        listed(&[("1.0", 10)])
    );

    for version in [version_name("2.0"), VersionQuery::VersionCode(20)] {
        let query = ResolveQuery {
            version,
            ..ResolveQuery::default()
        };
        assert_eq!(versions(&adapter, &query).await, listed(&[("2.0", 20)]));
    }
    assert!(inspected(&server).is_empty());
}

#[tokio::test]
async fn malformed_file_does_not_hide_versions() {
    let broken = apk("2.0", 20, &[]).edited(|file| file.without(9));
    let (_server, adapter) = store(&[broken, apk("1.0", 10, &[])]).await;

    let found = versions(&adapter, &ResolveQuery::default()).await;

    assert_eq!(found, listed(&[("2.0", 20), ("1.0", 10)]));
}

#[tokio::test]
async fn list_that_the_store_can_not_limit_is_unsupported() {
    let (server, adapter) = store(&[apk("1.0", 10, &[Abi::Arm64V8a])]).await;
    let region = ResolveQuery {
        region: Some("US".into()),
        ..ResolveQuery::default()
    };
    for query in [
        abis(&[Abi::Universal]),
        abis(&[Abi::Riscv64, Abi::Universal]),
        // The store would list what arm64-v8a devices can run.
        abis(&[Abi::X86, Abi::Riscv64]),
        region.clone(),
    ] {
        let result = adapter.list_versions(&package(), &query).await;
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }
    let result = adapter.resolve(&package(), &region).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn only_a_missing_package_is_an_error() {
    let (_server, adapter) = store(&[apk("1.0", 10, &[Abi::X86])]).await;
    let missing_version = ResolveQuery {
        version: version_name("2.0"),
        ..ResolveQuery::default()
    };
    for query in [missing_version, abis(&[Abi::ArmeabiV7a])] {
        assert_eq!(versions(&adapter, &query).await, []);
    }

    let (_server, adapter) = store(&[]).await;
    let result = adapter
        .list_versions(&package(), &ResolveQuery::default())
        .await;
    assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
}
