use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::{
    APK, BUNDLE, BUNDLE_PAGE, Game, PACKAGE, PAGE, SECRET, apk, md5, message, package, parse,
    paths, start,
};
use crate::config::TapTapRegion;
use crate::download::{DownloadRequest, download};
use crate::http::{HttpClient, RetryPolicy};
use crate::model::{
    Abi, ArtifactKind, ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionQuery,
};
use crate::store::{Store, StoreCapabilities};
use crate::stores::taptap::TapTap;
use crate::tests::log::Log;
use crate::tests::server::{Reply, Server, config};
use crate::{Error, Result};

const BOTH_ARM: &[Abi] = &[Abi::Arm64V8a, Abi::ArmeabiV7a];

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

fn all_variants(query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        all_variants: true,
        ..query
    }
}

fn region(region: &str) -> ResolveQuery {
    ResolveQuery {
        region: Some(region.into()),
        ..ResolveQuery::default()
    }
}

/// Queries a store that has this game. Returns the paths of the requests too.
async fn resolve(game: Game, query: &ResolveQuery) -> (Result<ResolvedRelease>, Vec<String>) {
    resolve_changed(game, query, |_, _, _| {}).await
}

async fn resolve_changed(
    game: Game,
    query: &ResolveQuery,
    change: impl Fn(usize, &str, &mut Value) + Send + Sync + 'static,
) -> (Result<ResolvedRelease>, Vec<String>) {
    let (server, store) = start(game, change).await;
    let result = store.resolve(&package(), query).await;
    (result, paths(&server))
}

/// Kinds and names of the files of a variant.
fn files(variant: &ReleaseVariant) -> Vec<(ArtifactKind, Option<&str>)> {
    let files = variant.artifacts.iter();
    files
        .map(|file| (file.kind, file.name.as_deref()))
        .collect()
}

fn assert_no_build(result: Result<ResolvedRelease>, expected: &[Abi]) {
    match result {
        Err(Error::ArchNotAvailable {
            package: about,
            requested,
        }) => {
            assert_eq!(about, package());
            assert_eq!(requested, expected);
        }
        other => panic!("{other:?}"),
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
async fn apk_needs_two_requests() {
    let obb = "main.87.org.example.game.obb";
    let game = Game {
        obbs: vec![(obb.into(), b"expansion".into())],
        ..Game::of_apk(BOTH_ARM)
    };
    let content = game.apk.clone();

    let (result, paths) = resolve(game, &ResolveQuery::default()).await;

    let release = result.unwrap();
    assert_eq!(paths, [PAGE, APK]);
    assert_eq!(release.source, "taptap");
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("3.65"));
    assert_eq!(release.trust_level, TrustLevel::ThirdPartyUntrusted);
    let [variant] = &release.variants[..] else {
        panic!("{release:?}");
    };
    assert_eq!(variant.version_code, Some(87));
    assert_eq!(variant.abis, []);
    assert_eq!(
        files(variant),
        [(ArtifactKind::Apk, None), (ArtifactKind::Obb, Some(obb))]
    );
    for (file, content) in variant.artifacts.iter().zip([&content[..], b"expansion"]) {
        assert_eq!(file.size, Some(content.len() as u64));
        assert_eq!(
            file.checksums,
            [format!("md5:{}", md5(content)).parse().unwrap()]
        );
        assert!(file.url.expose().as_str().ends_with("?sign=hunter2"));
    }
}

#[tokio::test]
async fn empty_version_name_is_unknown() {
    let query = ResolveQuery::default();
    let (result, _) = resolve_changed(Game::of_apk(BOTH_ARM), &query, |_, path, data| {
        let build = match path {
            PAGE => &mut data["list"][0]["download"],
            _ => data,
        };
        build["apk"]["version_name"] = "".into();
    })
    .await;

    assert_eq!(result.unwrap().version_name, None);
}

#[tokio::test]
async fn pinned_version_must_be_the_current_one() {
    for (game, requests) in [
        (Game::of_apk(BOTH_ARM), &[PAGE][..]),
        (Game::of_bundle(BOTH_ARM), &[PAGE, BUNDLE_PAGE]),
    ] {
        for wanted in [
            VersionQuery::VersionName("3.65".into()),
            VersionQuery::VersionCode(87),
        ] {
            let (result, _) = resolve(game.clone(), &version(wanted)).await;
            assert_eq!(result.unwrap().variants[0].version_code, Some(87));
        }
        for wanted in [
            VersionQuery::VersionName("3.6".into()),
            VersionQuery::VersionName("87".into()),
            VersionQuery::VersionCode(86),
        ] {
            let (result, paths) = resolve(game.clone(), &version(wanted.clone())).await;
            assert_version_not_found(result, &wanted);
            // Files are never requested.
            assert_eq!(paths, requests);
        }
    }
}

#[tokio::test]
async fn version_must_run_on_the_api_level() {
    for game in [Game::of_apk(BOTH_ARM), Game::of_bundle(BOTH_ARM)] {
        let with_sdk = |sdk| ResolveQuery {
            target_sdk: Some(sdk),
            ..ResolveQuery::default()
        };
        for sdk in [21, 36] {
            let (result, _) = resolve(game.clone(), &with_sdk(sdk)).await;
            assert!(result.is_ok(), "{result:?}");
        }
        let (result, _) = resolve(game.clone(), &with_sdk(20)).await;
        assert_version_not_found(result, &VersionQuery::Latest);

        for level in [Value::Null, 0.into()] {
            let change = move |_: usize, path: &str, data: &mut Value| {
                let build = match path {
                    PAGE => &mut data["list"][0]["download"],
                    BUNDLE_PAGE => &mut data["app"]["download"],
                    _ => return,
                };
                if build.is_object() {
                    build["api_level"] = level.clone();
                }
            };
            let (result, _) = resolve_changed(game.clone(), &with_sdk(36), change.clone()).await;
            assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
            let query = ResolveQuery::default();
            let (result, _) = resolve_changed(game.clone(), &query, change).await;
            assert!(result.is_ok(), "{result:?}");
        }
    }
}

#[tokio::test]
async fn abis_of_an_apk_come_from_the_file() {
    let game = Game::of_apk(&[Abi::Arm64V8a, Abi::X86]);

    let (result, paths) = resolve(game.clone(), &abis(&[Abi::ArmeabiV7a, Abi::X86])).await;
    assert_eq!(result.unwrap().variants[0].abis, [Abi::Arm64V8a, Abi::X86]);
    assert_eq!(paths, [PAGE, APK, "/files/org.example.game-87.apk"]);

    // The store claims to have this one.
    let (result, _) = resolve(game.clone(), &abis(&[Abi::ArmeabiV7a])).await;
    assert_no_build(result, &[Abi::ArmeabiV7a]);

    let query = all_variants(ResolveQuery::default());
    let (result, _) = resolve(game, &query).await;
    assert_eq!(result.unwrap().variants.len(), 1);
}

#[tokio::test]
async fn abis_that_can_not_be_found_out_are_not_guessed() {
    let game = Game::of_apk(BOTH_ARM);
    let server = Server::start(move |_, request| {
        let (path, parameters) = parse(request);
        if path.starts_with("/files/") {
            return Reply::new(200, "the whole file");
        }
        let host = request.header("host").unwrap();
        let answer = super::success(&game.answer(&path, &parameters));
        Reply::new(200, answer.to_string().replace("HOST", host))
    })
    .await;

    let result = super::store(&server)
        .resolve(&package(), &abis(&[Abi::ArmeabiV7a]))
        .await;

    let (error, _) = message(result);
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
}

#[tokio::test]
async fn bundle_has_the_splits_of_the_first_available_abi() {
    let game = Game::of_bundle(BOTH_ARM);
    for (requested, expected, requests) in [
        (&[][..], Abi::Arm64V8a, 1),
        (&[Abi::ArmeabiV7a, Abi::Arm64V8a], Abi::ArmeabiV7a, 1),
        (&[Abi::X86_64, Abi::X86, Abi::Arm64V8a], Abi::Arm64V8a, 3),
    ] {
        let (result, paths) = resolve(game.clone(), &abis(requested)).await;

        let release = result.unwrap();
        assert_eq!(release.version_name.as_deref(), Some("3.65"));
        let [variant] = &release.variants[..] else {
            panic!("{release:?}");
        };
        assert_eq!(variant.version_code, Some(87));
        assert_eq!(variant.abis, [expected]);
        let native = format!("config.{}", expected.as_str().replace('-', "_"));
        assert_eq!(
            files(variant),
            [
                (ArtifactKind::Apk, None),
                (ArtifactKind::SplitApk, Some("config.en")),
                (ArtifactKind::SplitApk, Some(native.as_str())),
            ]
        );
        // The names of the splits are enough, so none of the files is looked into.
        let mut wanted = vec![PAGE, BUNDLE_PAGE];
        wanted.resize(2 + requests, BUNDLE);
        assert_eq!(paths, wanted);
    }
}

#[tokio::test]
async fn bundle_without_a_build_for_the_abi_is_an_error() {
    let game = Game::of_bundle(BOTH_ARM);
    let (result, paths) = resolve(game, &abis(&[Abi::X86, Abi::Riscv64])).await;
    assert_no_build(result, &[Abi::X86, Abi::Riscv64]);
    assert_eq!(paths, [PAGE, BUNDLE_PAGE, BUNDLE, BUNDLE]);

    // The ABIs that are tried without a choice
    let game = Game::of_bundle(&[Abi::X86]);
    let (result, _) = resolve(game, &ResolveQuery::default()).await;
    assert_no_build(result, &[Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86_64]);
}

#[tokio::test]
async fn build_for_another_abi_than_the_requested_one_is_not_taken() {
    let mut game = Game::of_bundle(BOTH_ARM);
    let arm = game.bundles["arm64-v8a"].clone();
    game.bundles.insert("x86", arm.clone());

    let (result, _) = resolve(game.clone(), &abis(&[Abi::X86])).await;
    assert_no_build(result, &[Abi::X86]);

    let (result, _) = resolve(game, &abis(&[Abi::X86, Abi::ArmeabiV7a])).await;
    assert_eq!(result.unwrap().variants[0].abis, [Abi::ArmeabiV7a]);
}

#[tokio::test]
async fn bundle_without_splits_for_abis_is_looked_into() {
    let splits = ["config.en", "config.de"].map(|name| (name.to_owned(), b"text".to_vec()));
    let mut every_abi = ["arm64-v8a", "armeabi-v7a", "x86_64"].map(|abi| (abi, splits.to_vec()));
    // The order of the files means nothing.
    every_abi[1].1.reverse();
    for (native, found) in [(BOTH_ARM, BOTH_ARM), (&[], &[Abi::Universal])] {
        let game = Game {
            apk: apk(native),
            bundles: every_abi.clone().into(),
            ..Game::default()
        };

        let (result, _) = resolve(game.clone(), &abis(&[Abi::ArmeabiV7a])).await;
        assert_eq!(result.unwrap().variants[0].abis, found);

        // It is the same build for each of them.
        let query = all_variants(ResolveQuery::default());
        let (result, paths) = resolve(game.clone(), &query).await;
        let release = result.unwrap();
        assert_eq!(release.variants.len(), 1);
        assert_eq!(release.variants[0].abis, found);
        let base = "/files/org.example.game-87.apk";
        assert_eq!(paths, [PAGE, BUNDLE_PAGE, BUNDLE, base, BUNDLE, BUNDLE]);

        let (result, _) = resolve(game, &abis(&[Abi::Universal])).await;
        if native.is_empty() {
            assert_eq!(result.unwrap().variants[0].abis, [Abi::Universal]);
        } else {
            assert_no_build(result, &[Abi::Universal]);
        }
    }
}

#[tokio::test]
async fn bundle_with_unknown_abis_is_taken_only_if_any_is_accepted() {
    // More modules than are looked into
    let modules = (0..20).map(|number| (format!("module{number}"), b"module".to_vec()));
    let game = Game {
        bundles: [("arm64-v8a", modules.collect())].into(),
        ..Game::of_apk(&[])
    };

    let (result, _) = resolve(game.clone(), &ResolveQuery::default()).await;
    assert_eq!(result.unwrap().variants[0].abis, []);

    let (result, _) = resolve(game, &abis(&[Abi::Arm64V8a])).await;
    let (error, _) = message(result);
    assert!(matches!(error, Error::Unsupported(_)), "{error:?}");
}

#[tokio::test]
async fn all_variants_are_one_for_each_abi() {
    let game = Game::of_bundle(&[Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86, Abi::X86_64]);
    for (requested, expected) in [
        (&[][..], &[Abi::Arm64V8a, Abi::ArmeabiV7a, Abi::X86_64][..]),
        (
            &[Abi::X86, Abi::Mips, Abi::Arm64V8a, Abi::X86],
            &[Abi::X86, Abi::Arm64V8a],
        ),
    ] {
        let (result, _) = resolve(game.clone(), &all_variants(abis(requested))).await;

        let variants = result.unwrap().variants;
        let found: Vec<_> = variants.iter().flat_map(|it| it.abis.clone()).collect();
        assert_eq!(found, expected);
        assert_eq!(variants.len(), expected.len());
    }
}

#[tokio::test]
async fn country_of_the_query_chooses_the_store() {
    let game = Game::of_apk(BOTH_ARM);
    for (configured, query, expected) in [
        (TapTapRegion::Global, ResolveQuery::default(), "/global/"),
        (TapTapRegion::Cn, ResolveQuery::default(), "/cn/"),
        (TapTapRegion::Global, region("CN"), "/cn/"),
        (TapTapRegion::Global, region("cn"), "/cn/"),
        (TapTapRegion::Cn, region("DE"), "/global/"),
        (TapTapRegion::Cn, region("us"), "/global/"),
    ] {
        let (server, mut store) = start(game.clone(), |_, _, _| {}).await;
        store.region = configured;

        store.resolve(&package(), &query).await.unwrap();

        for request in server.requests() {
            let (_, target) = request.line.split_once(' ').unwrap();
            assert!(target.starts_with(expected), "{target}");
            let client = &parse(&request).1["X-UA"];
            let known = match expected {
                "/cn/" => "V=1&PN=TapTap&VN_CODE=296121001&LOC=CN&LANG=zh_CN",
                _ => "V=1&PN=TapTap&VN_CODE=356091000&LOC=US&LANG=en_US",
            };
            assert_eq!(client, known);
        }
    }
}

#[tokio::test]
async fn configuration_chooses_the_store() {
    for (toml, expected) in [
        ("", TapTapRegion::Global),
        ("stores.taptap.region = 'cn'", TapTapRegion::Cn),
    ] {
        let config = config(toml);
        let client = HttpClient::for_store(&config, TapTap::ID, RetryPolicy::default());
        assert_eq!(TapTap::new(&config, client.unwrap()).region, expected);
    }
}

#[tokio::test]
async fn other_store_is_not_asked_instead() {
    let empty = |_: usize, _: &str, data: &mut Value| *data = json!({ "list": [] });
    for country in ["CN", "US"] {
        let (result, paths) =
            resolve_changed(Game::of_apk(BOTH_ARM), &region(country), empty).await;
        assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
        assert_eq!(paths, [PAGE]);
    }
}

#[tokio::test]
async fn locale_of_the_query_goes_to_the_store() {
    for (country, locale, expected) in [
        ("US", "de", "LANG=de"),
        ("US", "pt-BR", "LANG=pt_BR"),
        ("CN", "en_US", "LANG=en_US"),
    ] {
        let (server, store) = start(Game::of_apk(BOTH_ARM), |_, _, _| {}).await;
        let query = ResolveQuery {
            locale: Some(locale.into()),
            ..region(country)
        };

        store.resolve(&package(), &query).await.unwrap();

        for request in server.requests() {
            let client = &parse(&request).1["X-UA"];
            assert!(client.ends_with(expected), "{client}");
        }
    }
}

#[tokio::test]
async fn what_the_store_can_not_do_needs_no_request() {
    let (server, store) = start(Game::of_apk(BOTH_ARM), |_, _, _| {}).await;
    for query in [
        region(""),
        region("USA"),
        region("C1"),
        ResolveQuery {
            locale: Some("en&VN_CODE=1".into()),
            ..ResolveQuery::default()
        },
    ] {
        let result = store.resolve(&package(), &query).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }

    let result = store
        .list_versions(&package(), &ResolveQuery::default())
        .await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert_eq!(server.requests().len(), 0);
    assert_eq!(store.id(), "taptap");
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

/// Ways in which the answer with the files can be about another build than the page.
fn contradictions() -> Vec<(&'static str, Value)> {
    vec![
        ("/apk/version_code", 88.into()),
        ("/apk/version_name", "3.66".into()),
        ("/apk/size", 1.into()),
        ("/apk/md5", md5(b"another").into()),
    ]
}

#[tokio::test]
async fn files_must_be_those_of_the_described_build() {
    let obbs = vec![("main.87.org.example.game.obb".to_owned(), b"data".to_vec())];
    let with_obb = Game {
        obbs,
        ..Game::of_apk(BOTH_ARM)
    };
    let mut of_apk = contradictions();
    of_apk.extend([
        ("/apk_id", 1.into()),
        ("/obbs", json!([])),
        ("/obbs/0/name", "main.88.org.example.game.obb".into()),
        ("/obbs/0/size", 1.into()),
        ("/obbs/0/md5", md5(b"another").into()),
    ]);
    let mut of_bundle = contradictions();
    of_bundle.extend([
        ("/aab_id", 1.into()),
        ("/splits/0/size", 1.into()),
        ("/splits/1/md5", md5(b"another").into()),
    ]);
    for (game, at, contradictions) in [
        (with_obb, APK, of_apk),
        (Game::of_bundle(BOTH_ARM), BUNDLE, of_bundle),
    ] {
        for (pointer, value) in contradictions {
            let name = format!("{at} {pointer} {value}");
            let change = move |until: usize| {
                let value = value.clone();
                move |number: usize, path: &str, data: &mut Value| {
                    if path == at && number < until {
                        *data.pointer_mut(pointer).unwrap() = value.clone();
                    }
                }
            };
            let query = ResolveQuery::default();

            // Always
            let (result, paths) = resolve_changed(game.clone(), &query, change(usize::MAX)).await;
            let (error, message) = message(result);
            assert!(matches!(error, Error::Parse(_)), "{name}: {error:?}");
            assert!(message.contains("contradict"), "{name}: {message}");
            let once = if at == APK { 2 } else { 3 };
            assert_eq!(paths.len(), 2 * once, "{name}");

            // Only the first time
            let (result, paths) = resolve_changed(game.clone(), &query, change(once)).await;
            assert!(result.is_ok(), "{name}: {result:?}");
            assert_eq!(paths.len(), 2 * once, "{name}");
        }
    }
}

/// A file as the store describes it.
fn file(name: &str) -> Value {
    json!({
        "name": name,
        "size": 4,
        "md5": md5(b"file"),
        "download": "http://HOST/files/file",
    })
}

/// Queries a store whose page names these files, but which delivers those. `list` is what they are.
async fn delivered(
    game: Game,
    list: &'static str,
    page: &[&str],
    delivery: &[&str],
) -> Result<ResolvedRelease> {
    let files = |names: &[&str]| -> Value { names.iter().map(|name| file(name)).collect() };
    let (page, delivery) = (files(page), files(delivery));
    let query = ResolveQuery::default();
    let (result, _) = resolve_changed(game, &query, move |_, path, data| match path {
        PAGE if data["list"][0]["download"].is_object() => {
            data["list"][0]["download"][list] = page.clone();
        }
        BUNDLE_PAGE => data["app"]["download"][list] = page.clone(),
        APK | BUNDLE => data[list] = delivery.clone(),
        _ => {}
    })
    .await;
    result
}

#[tokio::test]
async fn no_file_may_be_missing_or_added() {
    let (apk, bundle) = (Game::of_apk(BOTH_ARM), Game::of_bundle(BOTH_ARM));
    let (arm, en) = ("config.arm64_v8a", "config.en");
    for (game, list, page, delivery) in [
        (&apk, "obbs", &["main", "patch"][..], &["main"][..]),
        (&apk, "obbs", &["main", "patch"], &["main", "other"]),
        (&apk, "obbs", &["main"], &["main", "patch"]),
        (&apk, "splits", &[], &["module"]),
        // An APK is the same for every device.
        (&apk, "splits", &[], &[arm]),
        (&apk, "splits", &[arm], &[]),
        (&bundle, "obbs", &["main", "patch"], &[]),
        (&bundle, "obbs", &["main", "patch"], &["main"]),
        (&bundle, "obbs", &["main"], &["main", "patch"]),
        (&bundle, "splits", &[arm, "module"], &[arm]),
        (&bundle, "splits", &[arm], &[arm, "module"]),
        // Some games have most of their data in a split for a texture format.
        (
            &bundle,
            "splits",
            &[arm, "pack", "pack.config.astc"],
            &[arm, "pack"],
        ),
        (
            &bundle,
            "splits",
            &[arm, "pack.config.astc"],
            &[arm, "pack.config.etc2"],
        ),
        (&bundle, "splits", &[arm, "config.xxhdpi"], &[arm]),
        (&bundle, "splits", &[arm], &[arm, en]),
        // Each module needs its native code.
        (&bundle, "splits", &[arm, "module.config.arm64_v8a"], &[arm]),
        (
            &bundle,
            "splits",
            &[arm, "module.config.arm64_v8a"],
            &["module.config.arm64_v8a"],
        ),
        (
            &bundle,
            "splits",
            &["config.x86", "module.config.x86"],
            &[arm],
        ),
        (&bundle, "splits", &[arm], &[]),
        // An expansion file isn't a split, whatever its name is.
        (&bundle, "obbs", &[], &["main.config.x86"]),
    ] {
        let name = format!("{list} {page:?} {delivery:?}");
        let (error, message) = message(delivered(game.clone(), list, page, delivery).await);
        assert!(matches!(error, Error::Parse(_)), "{name}: {error:?}");
        assert!(message.contains("contradict"), "{name}: {message}");
    }
    for (game, list, page, delivery) in [
        (&apk, "obbs", &["main", "patch"][..], &["patch", "main"][..]),
        (&bundle, "obbs", &["main", "patch"], &["main", "patch"]),
        (&bundle, "splits", &[arm, "module"], &["module", arm]),
        // The base APK can be all there is.
        (&bundle, "splits", &[], &[]),
        // The page isn't for a certain ABI.
        (&bundle, "splits", &["config.x86", en], &[arm, en]),
        (
            &bundle,
            "splits",
            &["config.x86", "module.config.x86"],
            &[arm, "module.config.arm64_v8a"],
        ),
        (
            &bundle,
            "splits",
            &["split_config.x86"],
            &["split_config.arm64_v8a"],
        ),
    ] {
        let name = format!("{list} {page:?} {delivery:?}");
        let result = delivered(game.clone(), list, page, delivery).await;
        assert!(result.is_ok(), "{name}: {result:?}");
        let artifacts = &result.unwrap().variants[0].artifacts;
        let kind = match list {
            "obbs" => ArtifactKind::Obb,
            _ => ArtifactKind::SplitApk,
        };
        let files = artifacts.iter().filter(|file| file.kind == kind);
        let names: Vec<_> = files.filter_map(|file| file.name.as_deref()).collect();
        assert_eq!(names, delivery, "{name}");
    }
}

#[tokio::test]
async fn no_file_may_come_twice() {
    let (apk, bundle) = (Game::of_apk(BOTH_ARM), Game::of_bundle(BOTH_ARM));
    let arm = "config.arm64_v8a";
    for (game, list, page, delivery) in [
        (
            &apk,
            "obbs",
            &["main", "patch"][..],
            &["main", "patch", "patch"][..],
        ),
        (&apk, "obbs", &["main", "main"], &["main"]),
        (&bundle, "obbs", &["main"], &["main", "main"]),
        (&bundle, "splits", &[arm], &[arm, arm]),
        (&bundle, "splits", &[arm], &[arm, "module", "module"]),
        // They have the same name once it is shortened.
        (
            &bundle,
            "splits",
            &[arm],
            &[arm, "org.example.game-87.config.arm64_v8a.apk"],
        ),
    ] {
        let name = format!("{list} {page:?} {delivery:?}");
        let (error, message) = message(delivered(game.clone(), list, page, delivery).await);
        assert!(matches!(error, Error::Parse(_)), "{name}: {error:?}");
        assert!(message.contains("the same name"), "{name}: {message}");
    }
}

#[tokio::test]
async fn apk_and_bundle_with_the_same_number_are_different_builds() {
    let query = ResolveQuery::default();
    let (result, _) = resolve_changed(Game::of_apk(BOTH_ARM), &query, |_, path, data| {
        if path == APK {
            data["aab_id"] = data["apk_id"].take();
        }
    })
    .await;

    let (error, message) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(message.contains("contradict"), "{message}");
}

#[tokio::test]
async fn bundle_without_a_split_for_the_abi_is_no_build() {
    // Neither the page nor the delivery names one for arm64-v8a.
    let without_arm64 = |_: usize, path: &str, data: &mut Value| {
        let splits = match path {
            BUNDLE_PAGE => data["app"]["download"]["splits"].as_array_mut(),
            _ => data["splits"].as_array_mut(),
        };
        for split in splits.into_iter().flatten() {
            if path == BUNDLE_PAGE && split["name"].as_str().unwrap().contains("arm64") {
                *split = json!({
                    "name": "config.armeabi_v7a",
                    "size": "code for armeabi-v7a".len(),
                    "md5": md5(b"code for armeabi-v7a"),
                });
            }
        }
        if let (BUNDLE, Some(splits)) = (path, data["splits"].as_array_mut()) {
            splits.retain(|split| !split["name"].as_str().unwrap().contains("arm64"));
        }
    };
    let game = Game::of_bundle(BOTH_ARM);

    for wanted in [Abi::Arm64V8a, Abi::Universal] {
        let (result, paths) = resolve_changed(game.clone(), &abis(&[wanted]), without_arm64).await;
        assert_no_build(result, &[wanted]);
        // Nothing else could tell more.
        assert_eq!(paths, [PAGE, BUNDLE_PAGE, BUNDLE]);
    }
    for query in [
        ResolveQuery::default(),
        abis(BOTH_ARM),
        all_variants(ResolveQuery::default()),
    ] {
        let (result, _) = resolve_changed(game.clone(), &query, without_arm64).await;
        let variants = result.unwrap().variants;
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].abis, [Abi::ArmeabiV7a]);
    }
}

#[tokio::test]
async fn another_build_without_a_split_for_the_abi_is_a_change() {
    let game = Game::of_bundle(&[Abi::X86]);
    let query = abis(&[Abi::Arm64V8a]);
    let (result, paths) = resolve_changed(game, &query, |_, path, data| {
        if path == BUNDLE {
            *data = Game::of_bundle(&[]).describe(Some(&[]), true);
            data["aab_id"] = 868_606.into();
        }
    })
    .await;

    let (error, message) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(message.contains("contradict"), "{message}");
    assert_eq!(paths.len(), 6);
}

#[tokio::test]
async fn answer_with_only_the_id_of_another_build_is_a_change() {
    let only_id = |from: usize| {
        move |number: usize, path: &str, data: &mut Value| {
            if path == BUNDLE && number < from {
                *data = json!({ "aab_id": 868_606 });
            }
        }
    };
    let (game, query) = (Game::of_bundle(BOTH_ARM), ResolveQuery::default());

    let (result, paths) = resolve_changed(game.clone(), &query, only_id(usize::MAX)).await;
    let (error, message) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(message.contains("contradict"), "{message}");
    assert_eq!(
        paths,
        [PAGE, BUNDLE_PAGE, BUNDLE, PAGE, BUNDLE_PAGE, BUNDLE]
    );

    let (result, _) = resolve_changed(game, &query, only_id(3)).await;
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn build_that_is_gone_is_looked_up_again() {
    for (game, gone) in [
        (Game::of_apk(BOTH_ARM), 1),
        (Game::of_bundle(BOTH_ARM), 1),
        (Game::of_bundle(BOTH_ARM), 2),
    ] {
        let server = Server::start(move |number, request| {
            let (path, parameters) = parse(request);
            if number == gone {
                return Reply::new(404, super::refusal("not_found").to_string());
            }
            let answer = super::success(&game.answer(&path, &parameters));
            Reply::new(200, answer.to_string().replace("HOST", "d.example"))
        })
        .await;

        let result = super::store(&server)
            .resolve(&package(), &ResolveQuery::default())
            .await;

        assert!(result.is_ok(), "{result:?}");
        let requests = paths(&server);
        assert_eq!(requests.iter().filter(|path| *path == PAGE).count(), 2);
    }
}

#[tokio::test]
async fn game_that_becomes_an_apk_is_looked_up_again() {
    let query = ResolveQuery::default();
    let (result, paths) = resolve_changed(Game::of_bundle(BOTH_ARM), &query, |_, path, data| {
        if path == BUNDLE_PAGE {
            data["app"]["download"] = Game::of_apk(BOTH_ARM).describe(None, false);
        }
    })
    .await;

    let (error, _) = message(result);
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert_eq!(paths, [PAGE, BUNDLE_PAGE, PAGE, BUNDLE_PAGE]);
}

/// Resolves a game and downloads its APK from a server that sends `content`.
async fn fetch(content: Vec<u8>, dir: &Path) -> Result<()> {
    let game = Game::of_apk(BOTH_ARM);
    let (server, store) = start(game.clone(), |_, _, _| {}).await;
    let release = store.resolve(&package(), &ResolveQuery::default()).await?;
    let mut artifact = release.variants[0].artifacts[0].clone();
    let files = Server::start(move |_, _| Reply::new(200, content.clone())).await;
    let path = artifact.url.expose().path().to_owned();
    artifact.url = crate::model::DownloadUrl::parse(files.url(&path).as_str()).unwrap();
    let request = DownloadRequest::for_artifact(&artifact, dir.join("game.apk"));
    let file = download(store.api.client(), &request, None).await?;
    assert_eq!(fs::read(&file.path).unwrap(), game.apk);
    assert_eq!(server.requests().len(), 2);
    Ok(())
}

#[tokio::test]
async fn only_the_file_that_the_store_describes_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut content = apk(BOTH_ARM);
    fetch(content.clone(), dir.path()).await.unwrap();
    fs::remove_file(dir.path().join("game.apk")).unwrap();

    content[0] ^= 1;
    let result = fetch(content.clone(), dir.path()).await;
    assert!(
        matches!(result, Err(Error::ChecksumMismatch { .. })),
        "{result:?}"
    );
    content.push(0);
    let result = fetch(content, dir.path()).await;
    assert!(
        matches!(result, Err(Error::SizeMismatch { .. })),
        "{result:?}"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn signatures_and_urls_are_neither_logged_nor_shown() {
    let (log, _guards) = Log::start();
    let (server, store) = start(Game::of_bundle(BOTH_ARM), |number, _, data| {
        // The first answer with files
        if number == 3 {
            data["apk"]["size"] = 1.into();
        }
    })
    .await;
    let query = ResolveQuery {
        target_sdk: Some(36),
        ..abis(&[Abi::X86, Abi::Arm64V8a])
    };

    let result = store.resolve(&package(), &query).await;

    let shown = format!("{store:?} {result:?} {}", log.text());
    assert!(result.is_ok(), "{result:?}");
    assert!(log.text().contains(PACKAGE), "{}", log.text());
    for request in server.requests() {
        let (_, parameters) = parse(&request);
        for secret in ["X-UA", "sign"] {
            if let Some(value) = parameters.get(secret) {
                assert!(!shown.contains(value), "{shown}");
            }
        }
    }
    // Encoded in a URL, the values look different.
    for secret in [SECRET, "VN_CODE", "sign="] {
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
}
