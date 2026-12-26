use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{offer, package, sha256, store, store_with};
use crate::download::{DownloadRequest, DownloadedFile, download};
use crate::model::{Abi, ResolveQuery, ResolvedRelease, TrustLevel, VersionQuery};
use crate::store::{Store, StoreCapabilities};
use crate::tests::server::{Reply, Server};
use crate::tests::zip::Zip;
use crate::{Error, Result};

/// An APK with code for these ABIs.
fn apk(abis: &[Abi]) -> Vec<u8> {
    let manifest = Zip::new().stored("AndroidManifest.xml", "");
    let zip = abis.iter().fold(manifest, |zip, abi| {
        zip.stored(format!("lib/{abi}/libapp.so"), "")
    });
    zip.build()
}

fn version(version: VersionQuery) -> ResolveQuery {
    ResolveQuery {
        version,
        ..ResolveQuery::default()
    }
}

fn abis(abis: &[Abi]) -> ResolveQuery {
    ResolveQuery {
        abis: abis.to_vec(),
        ..ResolveQuery::default()
    }
}

fn target_sdk(sdk: u32) -> ResolveQuery {
    ResolveQuery {
        target_sdk: Some(sdk),
        ..ResolveQuery::default()
    }
}

/// Queries a store that has an app with code for `arm64-v8a` and `x86`. Returns the number of
/// requests too.
async fn resolve(query: &ResolveQuery) -> (Result<ResolvedRelease>, usize) {
    let (server, store) = store(apk(&[Abi::Arm64V8a, Abi::X86]), None).await;
    let result = store.resolve(&package(), query).await;
    (result, server.requests().len())
}

#[tokio::test]
async fn latest_version_needs_two_requests() {
    let (result, requests) = resolve(&ResolveQuery::default()).await;

    let release = result.unwrap();
    assert_eq!(release.source, "tencent-myapp");
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("2.11.1"));
    assert_eq!(release.trust_level, TrustLevel::ThirdPartyUntrusted);
    let [variant] = &release.variants[..] else {
        panic!("{release:?}");
    };
    assert_eq!(variant.version_code, Some(313));
    assert_eq!(variant.abis, []);
    let [artifact] = &variant.artifacts[..] else {
        panic!("{variant:?}");
    };
    // The website describes another file.
    assert_eq!(artifact.url.expose().path(), "/app.apk");
    assert_ne!(artifact.size, Some(1));
    assert_eq!(artifact.checksums.len(), 1);
    assert_eq!(requests, 2);
}

#[tokio::test]
async fn options_that_do_not_matter_are_accepted() {
    let query = ResolveQuery {
        all_variants: true,
        locale: Some("pt-BR".into()),
        ..ResolveQuery::default()
    };

    let release = resolve(&query).await.0.unwrap();

    assert_eq!(release.variants.len(), 1);
}

#[tokio::test]
async fn pinned_version_must_be_the_latest() {
    for query in [
        VersionQuery::VersionName("2.11.1".into()),
        VersionQuery::VersionCode(313),
    ] {
        let release = resolve(&version(query)).await.0.unwrap();
        assert_eq!(release.variants[0].version_code, Some(313));
    }
    for wanted in [
        VersionQuery::VersionName("2.11".into()),
        VersionQuery::VersionName("313".into()),
        VersionQuery::VersionCode(312),
    ] {
        let query = ResolveQuery {
            abis: vec![Abi::X86],
            ..version(wanted.clone())
        };
        let (result, requests) = resolve(&query).await;
        assert_version_not_found(result, &wanted);
        // Its ABIs don't matter anymore.
        assert_eq!(requests, 2);
    }
}

fn assert_version_not_found(result: Result<ResolvedRelease>, wanted: &VersionQuery) {
    match result {
        Err(Error::VersionNotFound {
            package: about,
            version,
        }) => {
            assert_eq!(about, package());
            assert_eq!(version, *wanted);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn version_must_run_on_the_api_level() {
    for sdk in [24, 36] {
        assert!(resolve(&target_sdk(sdk)).await.0.is_ok(), "{sdk}");
    }
    let (result, _) = resolve(&target_sdk(23)).await;
    assert_version_not_found(result, &VersionQuery::Latest);
}

#[tokio::test]
async fn unknown_api_level_is_not_guessed() {
    let unknown = |record: &mut Value| record["apk_all_data"]["min_sdk_version"] = 0.into();
    let (_server, store) = store_with(apk(&[]), None, unknown, offer()).await;

    let result = store.resolve(&package(), &target_sdk(36)).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    let result = store.resolve(&package(), &ResolveQuery::default()).await;
    assert!(result.is_ok(), "{result:?}");
}

/// The store can describe a file of an app that isn't released, down to the checksums.
#[tokio::test]
async fn preorder_with_a_complete_record_is_not_offered() {
    let mut preorder = offer();
    preorder["is_booking"] = "1".into();
    preorder["download_url"] = "".into();
    let online = |record: &mut Value| record["app_info"]["online_status"] = 1.into();
    let (server, store) = store_with(apk(&[Abi::X86]), None, online, preorder).await;

    let result = store.resolve(&package(), &abis(&[Abi::X86])).await;

    let Err(Error::Unsupported(what)) = result else {
        panic!("{result:?}");
    };
    assert!(what.contains("can only be preordered"), "{what}");
    // Nothing was asked about the file.
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn website_decides_whether_an_app_is_offered() {
    let changes: [fn(&mut Value); 3] = [
        |record| record["app_info"]["online_status"] = 0.into(),
        |record| record["app_info"]["online_status"] = 3.into(),
        |record| record["app_info"]["online_status"] = Value::Null,
    ];
    for change in changes {
        let (_server, store) = store_with(apk(&[]), None, change, offer()).await;
        let result = store.resolve(&package(), &ResolveQuery::default()).await;
        assert!(result.is_ok(), "{result:?}");
    }
}

/// The version that only the store describes can be an update that isn't released yet.
#[tokio::test]
async fn version_must_be_the_one_of_the_website() {
    for name in ["2.11.0", "2.11.2", "2.11.1.0", "v2.11.1", "2.11.1 "] {
        let mut offer = offer();
        offer["version_name"] = name.into();
        let (server, store) = store_with(apk(&[Abi::X86]), None, |_| {}, offer).await;
        let query = ResolveQuery {
            version: VersionQuery::VersionName("2.11.1".into()),
            ..abis(&[Abi::X86])
        };

        let result = store.resolve(&package(), &query).await;

        let Err(Error::Unsupported(what)) = result else {
            panic!("{name}: {result:?}");
        };
        assert!(what.contains("different versions of org.example.app"));
        assert!(!what.contains("2.11"), "{what}");
        // Nothing was asked about the file.
        assert_eq!(server.requests().len(), 2);
    }
}

/// The placeholder of a preorder has no valid description, but that isn't the reason to refuse it.
#[tokio::test]
async fn placeholder_does_not_hide_that_an_app_is_a_preorder() {
    let mut preorder = offer();
    preorder["is_booking"] = "1".into();
    let placeholder = |record: &mut Value| {
        let file = &mut record["apk_all_data"];
        file["version_code"] = 0.into();
        file["version_name"] = Value::Null;
        file["size_byte"] = "".into();
        file["sha256"] = "".into();
        file["url"] = Value::Null;
    };
    let (_server, store) = store_with(apk(&[]), None, placeholder, preorder).await;

    let result = store.resolve(&package(), &ResolveQuery::default()).await;

    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn abis_come_from_the_file() {
    let (result, requests) = resolve(&abis(&[Abi::ArmeabiV7a, Abi::X86])).await;
    let release = result.unwrap();
    assert_eq!(release.variants[0].abis, [Abi::Arm64V8a, Abi::X86]);
    assert_eq!(requests, 3);

    let (result, _) = resolve(&abis(&[Abi::ArmeabiV7a])).await;
    match result {
        Err(Error::ArchNotAvailable { requested, .. }) => assert_eq!(requested, [Abi::ArmeabiV7a]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn what_the_store_can_not_do_needs_no_request() {
    let (server, store) = store(apk(&[]), None).await;
    let query = ResolveQuery {
        region: Some("CN".into()),
        ..ResolveQuery::default()
    };

    let result = store.resolve(&package(), &query).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    let query = ResolveQuery::default();
    let result = store.list_versions(&package(), &query).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert_eq!(server.requests().len(), 0);
    assert_eq!(store.id(), "tencent-myapp");
    assert_eq!(
        store.capabilities(),
        StoreCapabilities {
            max_trust_level: TrustLevel::ThirdPartyUntrusted,
            list_versions: false,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    );
}

/// Resolves and downloads the latest version from a store.
async fn fetch(content: &[u8], reply: Option<Reply>, dir: &Path) -> Result<DownloadedFile> {
    let (_server, store) = store(content.to_vec(), reply).await;
    let query = ResolveQuery::default();
    let release = store.resolve(&package(), &query).await.unwrap();
    let artifact = &release.variants[0].artifacts[0];
    let request = DownloadRequest::for_artifact(artifact, dir.join("app.apk"));
    download(store.api.client(), &request, None).await
}

#[tokio::test]
async fn file_of_the_store_can_be_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let content = apk(&[Abi::Arm64V8a]);

    let file = fetch(&content, None, dir.path()).await.unwrap();

    assert_eq!(fs::read(&file.path).unwrap(), content);
    assert_eq!(
        file.sha256.to_string(),
        format!("sha256:{}", sha256(&content))
    );
}

/// A server that redirects to a page about the store's own app, because it doesn't have a file.
async fn server_without_the_file(page: &str) -> (Server, Reply) {
    let landing = Reply::new(200, page).with("content-type", "text/html; charset=utf-8");
    let server = Server::start(move |_, request| match request.line.as_str() {
        "GET /cdn/app.apk" => Reply::new(302, "").with("location", "/o/simple.jsp#"),
        "GET /o/simple.jsp" => landing.clone(),
        line => panic!("{line}"),
    })
    .await;
    let redirect = Reply::new(302, "").with("location", server.url("/cdn/app.apk"));
    (server, redirect)
}

#[tokio::test]
async fn page_instead_of_the_file_is_an_error() {
    let content = apk(&[Abi::Arm64V8a]);
    let same_size = "x".repeat(content.len());
    for page in ["<!DOCTYPE html>", &same_size] {
        let dir = tempfile::tempdir().unwrap();
        let (server, redirect) = server_without_the_file(page).await;

        let result = fetch(&content, Some(redirect), dir.path()).await;

        match result {
            Err(Error::SizeMismatch { expected, .. }) if page != same_size => {
                assert_eq!(expected, content.len() as u64);
            }
            Err(Error::ChecksumMismatch { .. }) if page == same_size => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(server.requests().len(), 2);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn abis_of_a_missing_file_can_not_be_found_out() {
    let (server, redirect) = server_without_the_file("<!DOCTYPE html>").await;
    let (_server, store) = store(apk(&[Abi::Arm64V8a]), Some(redirect)).await;

    let result = store.resolve(&package(), &abis(&[Abi::Arm64V8a])).await;

    let Err(Error::Unsupported(what)) = result else {
        panic!("{result:?}");
    };
    assert!(what.contains("finding out the ABIs"), "{what}");
    assert_eq!(server.requests().len(), 2);
}
