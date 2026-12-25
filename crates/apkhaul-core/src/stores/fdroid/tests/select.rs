//! Which of the builds of a package is taken.

use serde_json::{Value, json};

use super::{Files, Repo, app, latest, latest_code, package, version};
use crate::model::Abi::{self, Arm64V8a, ArmeabiV7a, Riscv64, Universal, X86, X86_64};
use crate::model::{ResolveQuery, VersionQuery};
use crate::store::Store;
use crate::{Error, Result};

/// `versionCode` of the variants.
async fn resolve(versions: &[Value], query: &ResolveQuery) -> Result<Vec<i64>> {
    let repo = Repo::start(Files::v2(1, &package(versions))).await;
    let release = repo.store(None).resolve(&app(), query).await?;
    let codes = release.variants.iter().map(|v| v.version_code.unwrap());
    Ok(codes.collect())
}

fn for_abis(abis: &[Abi]) -> ResolveQuery {
    ResolveQuery {
        abis: abis.to_vec(),
        ..ResolveQuery::default()
    }
}

fn all(query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        all_variants: true,
        ..query
    }
}

fn named(name: &str) -> ResolveQuery {
    ResolveQuery {
        version: VersionQuery::VersionName(name.into()),
        ..ResolveQuery::default()
    }
}

/// Version 2 is only for ARM.
fn versions() -> Vec<Value> {
    vec![
        version(11, "1", json!(["armeabi-v7a"])),
        version(12, "1", json!(["arm64-v8a"])),
        version(13, "1", json!(["x86"])),
        version(14, "1", json!(["x86_64", "x86"])),
        version(21, "2", json!(["armeabi-v7a"])),
        version(22, "2", json!(["arm64-v8a"])),
        version(5, "0", json!([])),
    ]
}

#[tokio::test]
async fn highest_matching_version_code_wins() {
    for (query, expected) in [
        (ResolveQuery::default(), 22),
        (for_abis(&[Arm64V8a]), 22),
        (for_abis(&[X86]), 14),
        (for_abis(&[X86_64]), 14),
        (for_abis(&[Riscv64]), 5),
        (for_abis(&[Universal]), 5),
        // The preferred ABI decides only between builds of the newest version.
        (for_abis(&[ArmeabiV7a, Arm64V8a]), 21),
        (for_abis(&[Arm64V8a, ArmeabiV7a]), 22),
        (for_abis(&[X86_64, ArmeabiV7a]), 21),
        (named("1"), 14),
        (named("0"), 5),
    ] {
        let found = resolve(&versions(), &query).await.unwrap();
        assert_eq!(found, [expected], "{query:?}");
    }
}

#[tokio::test]
async fn version_can_be_pinned_by_its_code() {
    let mut query = for_abis(&[ArmeabiV7a]);
    query.version = VersionQuery::VersionCode(11);
    assert_eq!(resolve(&versions(), &query).await.unwrap(), [11]);

    query.version = VersionQuery::VersionCode(12);
    let error = resolve(&versions(), &query).await.unwrap_err();
    assert!(
        matches!(&error, Error::ArchNotAvailable { requested, .. } if *requested == [ArmeabiV7a]),
        "{error:?}"
    );
}

#[tokio::test]
async fn missing_version_is_told_from_a_missing_abi() {
    for query in [
        named("3"),
        ResolveQuery {
            target_sdk: Some(20),
            ..ResolveQuery::default()
        },
        ResolveQuery {
            target_sdk: Some(20),
            ..for_abis(&[Riscv64])
        },
    ] {
        let error = resolve(&versions(), &query).await.unwrap_err();
        assert!(
            matches!(&error, Error::VersionNotFound { version, .. } if *version == query.version),
            "{error:?}"
        );
    }
    let query = ResolveQuery {
        abis: vec![Riscv64],
        ..named("2")
    };
    let error = resolve(&versions(), &query).await.unwrap_err();
    assert!(matches!(error, Error::ArchNotAvailable { .. }), "{error:?}");
}

#[tokio::test]
async fn all_variants_of_one_version_are_returned() {
    for (query, expected) in [
        (ResolveQuery::default(), &[22, 21][..]),
        (for_abis(&[ArmeabiV7a, Arm64V8a]), &[21, 22]),
        (named("1"), &[14, 13, 12, 11]),
        (
            ResolveQuery {
                abis: vec![X86, Arm64V8a],
                ..named("1")
            },
            &[14, 13, 12],
        ),
    ] {
        let found = resolve(&versions(), &all(query)).await.unwrap();
        assert_eq!(found, expected);
    }
}

#[tokio::test]
async fn older_builds_with_the_same_name_are_no_variants() {
    let versions = [
        version(1, "beta", json!(["arm64-v8a", "x86"])),
        version(2, "beta", json!(["x86", "arm64-v8a"])),
        version(3, "beta", json!(["x86"])),
        version(4, "beta", json!([])),
        version(5, "beta", json!(["x86"])),
    ];
    let query = all(ResolveQuery::default());
    assert_eq!(resolve(&versions, &query).await.unwrap(), [5, 4, 2]);
}

#[tokio::test]
async fn builds_without_a_name_belong_together_only_by_the_code() {
    let unnamed = |code| {
        let mut version = version(code, "", json!(["x86"]));
        version["manifest"]
            .as_object_mut()
            .unwrap()
            .remove("versionName");
        version
    };
    let mut old = unnamed(1);
    old["manifest"]["nativecode"] = json!(["arm64-v8a"]);
    let mut other = unnamed(2);
    other["manifest"]["nativecode"] = json!(["x86_64"]);
    other["file"]["name"] = json!("/other.apk");
    let query = all(ResolveQuery::default());
    let found = resolve(&[old, unnamed(2), other], &query).await;
    assert_eq!(found.unwrap(), [2, 2]);
}

#[tokio::test]
async fn suggested_signer_decides_between_equal_builds() {
    let signed_by = |signer: &str| {
        let mut version = version(7, "7", json!([]));
        version["file"]["name"] = json!(format!("/{signer}.apk"));
        version["manifest"]["signer"] = json!({"sha256": [signer]});
        version
    };
    for preferred in ["aa", "bb"] {
        let mut packages = package(&[signed_by("aa"), signed_by("bb")]);
        packages[app().as_str()]["metadata"]["preferredSigner"] = json!(preferred);
        let repo = Repo::start(Files::v2(1, &packages)).await;
        let query = all(named("7"));
        let release = repo.store(None).resolve(&app(), &query).await.unwrap();
        // The other one may be what is installed already.
        assert_eq!(release.variants.len(), 2);
        let versions = repo.store(None).list_versions(&app(), &query).await;
        assert_eq!(versions.unwrap().len(), 1);
        let name = release.variants[0].artifacts[0].name.as_deref();
        assert_eq!(name, Some(&*format!("{preferred}.apk")));

        let query = all(ResolveQuery::default());
        let release = repo.store(None).resolve(&app(), &query).await.unwrap();
        let [variant] = &*release.variants else {
            panic!("expected one variant, got {release:?}");
        };
        assert_eq!(variant.artifacts[0].name.as_deref(), name);
    }
}

#[tokio::test]
async fn beta_is_no_variant_of_the_latest_version() {
    let stable = version(1, "1", json!(["x86"]));
    let mut beta = version(2, "1", json!(["arm64-v8a"]));
    beta["releaseChannels"] = json!(["Beta"]);
    let versions = [stable, beta];
    let found = resolve(&versions, &all(ResolveQuery::default())).await;
    assert_eq!(found.unwrap(), [1]);
    assert_eq!(resolve(&versions, &all(named("1"))).await.unwrap(), [2, 1]);
}

/// Version 2, which has these properties too, and version 1, which is what everyone gets.
fn stable_and(manifest: &Value, channels: &Value) -> Value {
    let signer = json!({"sha256": ["aa"]});
    let mut stable = version(1, "1", json!([]));
    stable["manifest"]["signer"] = signer;
    let mut newer = version(2, "2", json!([]));
    newer["releaseChannels"] = channels.clone();
    let properties = manifest.as_object().unwrap().clone();
    newer["manifest"]
        .as_object_mut()
        .unwrap()
        .extend(properties);
    let mut packages = package(&[newer, stable]);
    packages[app().as_str()]["metadata"]["preferredSigner"] = json!("aa");
    packages
}

#[tokio::test]
async fn latest_version_is_the_one_that_the_official_client_offers() {
    for (manifest, channels, expected) in [
        (json!({"signer": {"sha256": ["aa"]}}), json!([]), 2),
        (json!({"signer": {"sha256": ["bb", "aa"]}}), json!([]), 2),
        (json!({}), json!([]), 2),
        (json!({}), json!(["Beta"]), 1),
        (json!({"signer": {"sha256": ["aa"]}}), json!(["Beta"]), 1),
        (json!({"signer": {"sha256": ["bb"]}}), json!([]), 1),
        (json!({"signer": {"sha256": []}}), json!([]), 1),
        (
            json!({"signer": {"sha256": ["aa"], "hasMultipleSigners": true}}),
            json!([]),
            1,
        ),
    ] {
        let repo = Repo::start(Files::v2(1, &stable_and(&manifest, &channels))).await;
        let store = repo.store(None);
        assert_eq!(latest_code(&store).await, expected, "{manifest} {channels}");

        // It is still there for those who want it.
        let any = ResolveQuery::default();
        let versions = store.list_versions(&app(), &any).await.unwrap();
        assert_eq!(versions.len(), 2);
        let by_code = ResolveQuery {
            version: VersionQuery::VersionCode(2),
            ..ResolveQuery::default()
        };
        for query in [named("2"), by_code] {
            let release = store.resolve(&app(), &query).await.unwrap();
            assert_eq!(release.variants[0].version_code, Some(2));
        }
    }
}

#[tokio::test]
async fn any_signer_will_do_if_none_is_suggested() {
    let mut newer = version(2, "2", json!([]));
    newer["manifest"]["signer"] = json!({"sha256": ["bb"]});
    let mut older = version(1, "1", json!([]));
    older["manifest"]["signer"] = json!({"sha256": ["aa"]});
    let found = resolve(&[older, newer], &ResolveQuery::default()).await;
    assert_eq!(found.unwrap(), [2]);
}

#[tokio::test]
async fn beta_does_not_stand_in_for_a_missing_stable_version() {
    let mut beta = version(2, "2", json!(["x86"]));
    beta["releaseChannels"] = json!(["Beta"]);
    let error = resolve(&[beta.clone()], &ResolveQuery::default()).await;
    assert!(
        matches!(
            error,
            Err(Error::VersionNotFound {
                version: VersionQuery::Latest,
                ..
            })
        ),
        "{error:?}"
    );

    let stable = version(1, "1", json!(["arm64-v8a"]));
    let error = resolve(&[beta, stable], &for_abis(&[X86])).await;
    assert!(
        matches!(error, Err(Error::ArchNotAvailable { .. })),
        "{error:?}"
    );
}

#[tokio::test]
async fn latest_version_of_index_v1_is_the_suggested_one() {
    let package = |code: i64, signer: Option<&str>| {
        let hash = format!("{code:064x}");
        json!({
            "apkName": format!("{code}.apk"), "hash": hash, "hashType": "sha256", "size": code,
            "versionCode": code, "versionName": code.to_string(), "signer": signer,
        })
    };
    let suggest = |code: Value| json!([{"packageName": app(), "suggestedVersionCode": code}]);
    let (aa, bb) = (Some("aa"), Some("bb"));
    for (apps, signers, expected) in [
        (suggest(json!("2")), [aa, aa, aa], Some(2)),
        (suggest(json!("3")), [aa, aa, aa], Some(3)),
        (suggest(json!("3")), [aa, aa, bb], Some(2)),
        (suggest(json!("3")), [aa, bb, None], Some(3)),
        (suggest(json!("3")), [None, aa, bb], Some(3)),
        (suggest(json!("0")), [aa, aa, aa], None),
        // The repository doesn't say it.
        (suggest(json!(null)), [aa, aa, aa], Some(3)),
        (suggest(json!("")), [aa, aa, aa], Some(3)),
        (json!([]), [aa, aa, bb], Some(2)),
        (
            json!([{"packageName": "org.example.other", "suggestedVersionCode": "1"}]),
            [aa, aa, aa],
            Some(3),
        ),
    ] {
        let packages: Vec<_> = (1..)
            .zip(signers)
            .map(|(code, s)| package(code, s))
            .collect();
        let packages = json!({app().as_str(): packages});
        let repo = Repo::start(Files::v1_with_apps(1, &apps, &packages)).await;
        let store = repo.store(None);
        let found = match latest(&store).await {
            Ok(release) => release.variants[0].version_code,
            Err(Error::VersionNotFound { .. }) => None,
            Err(error) => panic!("{error:?}"),
        };
        assert_eq!(found, expected, "{apps} {signers:?}");
        let all = store.list_versions(&app(), &ResolveQuery::default()).await;
        assert_eq!(all.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn order_of_equal_builds_is_always_the_same() {
    let names = ["a.apk", "b.apk", "c.apk", "d.apk", "e.apk", "f.apk"];
    let versions = names.map(|name| {
        let mut version = version(7, "7", json!([]));
        version["file"]["name"] = json!(name);
        version
    });
    let repo = Repo::start(Files::v2(1, &package(&versions))).await;
    let query = all(ResolveQuery::default());
    let release = repo.store(None).resolve(&app(), &query).await.unwrap();
    let found = release.variants.iter();
    let found: Vec<_> = found
        .map(|variant| variant.artifacts[0].name.as_deref().unwrap())
        .collect();
    assert_eq!(found, names);
}

#[tokio::test]
async fn unknown_abi_is_not_universal() {
    let versions = [
        version(1, "1", json!(["universal", "x86_64/darwin"])),
        version(2, "2", json!(["mips-new", "arm64-v8a", "arm64-v8a"])),
    ];
    let repo = Repo::start(Files::v2(1, &package(&versions))).await;
    let store = repo.store(None);
    let found = store.list_versions(&app(), &ResolveQuery::default()).await;
    let abis: Vec<_> = found.unwrap().into_iter().map(|v| v.abis).collect();
    assert_eq!(abis, [vec![Arm64V8a], vec![]]);

    for abi in [X86_64, Universal] {
        let found = store.list_versions(&app(), &for_abis(&[abi])).await;
        assert_eq!(found.unwrap(), []);
    }
}

#[tokio::test]
async fn versions_are_listed_as_the_query_wants() {
    let repo = Repo::start(Files::v2(1, &package(&versions()))).await;
    let store = repo.store(None);
    for (query, expected) in [
        (ResolveQuery::default(), &[22, 21, 14, 13, 12, 11, 5][..]),
        (for_abis(&[X86, Arm64V8a]), &[22, 14, 13, 12, 5]),
        (named("2"), &[22, 21]),
        (named("3"), &[]),
        (
            ResolveQuery {
                target_sdk: Some(20),
                ..ResolveQuery::default()
            },
            &[],
        ),
    ] {
        let found = store.list_versions(&app(), &query).await.unwrap();
        let codes: Vec<_> = found.iter().map(|v| v.version_code.unwrap()).collect();
        assert_eq!(codes, expected, "{query:?}");
    }
}
