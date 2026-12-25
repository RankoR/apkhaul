use serde_json::{Value, json};

use super::{
    ARM32, ARM64, Device, PACKAGE, Sample, X64, abis, adapter, answer, apk, bundle, count, md5,
    name, package, parameters, pinned, refusal, store, success,
};
use crate::model::{Abi, ArtifactKind, ResolveQuery, ResolvedRelease, TrustLevel, VersionQuery};
use crate::store::Store;
use crate::tests::server::{Reply, Server};
use crate::{Error, Result};

const TRUSTED: TrustLevel = TrustLevel::ThirdPartyTrusted;
const UNTRUSTED: TrustLevel = TrustLevel::ThirdPartyUntrusted;

/// Resolves a query and returns how many files were looked into too.
async fn resolve(samples: &[Sample], query: &ResolveQuery) -> (Result<ResolvedRelease>, usize) {
    let (server, adapter) = store(samples).await;
    let result = adapter.resolve(&package(), query).await;
    (result, count(&server, "GET /files/").min(1))
}

fn all(query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        all_variants: true,
        ..query
    }
}

fn sdk(sdk: u32, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        target_sdk: Some(sdk),
        ..query
    }
}

fn code(code: i64) -> VersionQuery {
    VersionQuery::VersionCode(code)
}

/// Which density each request to the API names.
fn densities(server: &Server) -> Vec<Option<u32>> {
    let requests = server.requests().into_iter();
    let requests = requests.filter(|request| request.line.starts_with("GET /api/"));
    requests
        .map(|request| Device::from_request(&parameters(&request)).density)
        .collect()
}

/// Codes and ABIs of the variants.
fn variants(result: Result<ResolvedRelease>) -> Vec<(i64, Vec<Abi>)> {
    let variants = result.unwrap().variants.into_iter();
    variants
        .map(|variant| (variant.version_code.unwrap(), variant.abis))
        .collect()
}

/// Kind, name, and number of each file of the only variant.
fn files(release: &ResolvedRelease) -> Vec<(ArtifactKind, Option<&str>, &str)> {
    let [variant] = &release.variants[..] else {
        panic!("{:?}", release.variants);
    };
    let files = variant.artifacts.iter();
    files
        .map(|file| (file.kind, file.name.as_deref(), file.url.expose().path()))
        .collect()
}

fn module(name: &str, number: u64, delivery: &Value, splits: &Value) -> Value {
    json!({
        "name": name,
        "type": "FEATURE",
        "delivery_types": delivery,
        "md5sum": md5(0, number),
        "filesize": number,
        "path": format!("http://localhost/module/{number}"),
        "splits": splits,
    })
}

#[tokio::test]
async fn release_has_what_the_store_says() {
    let samples = [apk("1.0", 10, &[]), apk("2.0", 20, &[ARM64])];
    let (server, adapter) = store(&samples).await;

    let release = adapter.resolve(&package(), &ResolveQuery::default()).await;

    let release = release.unwrap();
    assert_eq!(release.source, "aptoide");
    assert_eq!(release.source, adapter.id());
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("2.0"));
    assert_eq!(release.trust_level, TRUSTED);
    assert_eq!(release.trust_level, adapter.capabilities().max_trust_level);
    assert_eq!(files(&release), [(ArtifactKind::Apk, None, "/files/20")]);
    let variant = &release.variants[0];
    assert_eq!(variant.version_code, Some(20));
    assert_eq!(variant.abis, [ARM64]);
    let artifact = &variant.artifacts[0];
    assert_eq!(artifact.size, Some(1000));
    let checksum = format!("md5:{}", md5(20, 0)).parse().unwrap();
    assert_eq!(artifact.checksums, [checksum]);
    // The store said it all.
    assert_eq!(count(&server, "GET /files/"), 0);
}

#[tokio::test]
async fn release_has_every_file_that_is_installed() {
    let install = json!(["INSTALL_TIME"]);
    let nested = json!([{
        "name": "camera.config.arm64_v8a",
        "type": "ABI",
        "md5sum": md5(0, 2),
        "filesize": 2,
        "path": "http://localhost/module/2",
    }]);
    let sample = bundle("1.0", 10, &[ARM64])
        .modules(json!([
            module("camera", 1, &install, &nested),
            module("later", 3, &json!(["ON_DEMAND"]), &nested),
            module("soon", 4, &json!(["FAST_FOLLOW"]), &json!([])),
            module(
                "both",
                5,
                &json!(["ON_DEMAND", "INSTALL_TIME"]),
                &Value::Null
            ),
        ]))
        .edited(|app| {
            let file = |kind: &str, number| {
                json!({
                    "filename": format!("{kind}.10.org.example.app.obb"),
                    "md5sum": md5(0, number),
                    "filesize": number,
                    "path": format!("http://localhost/obb/{number}"),
                })
            };
            app["obb"] = json!({"main": file("main", 7), "patch": file("patch", 8)});
        });

    let (release, _) = resolve(&[sample], &abis(&[ARM64])).await;

    let release = release.unwrap();
    let split = ArtifactKind::SplitApk;
    let obb = ArtifactKind::Obb;
    assert_eq!(
        files(&release),
        [
            (ArtifactKind::Apk, None, "/files/10"),
            (split, Some("config.arm64_v8a"), "/split/10/1"),
            (split, Some("config.xxhdpi"), "/split/10/480"),
            (obb, Some("main.10.org.example.app.obb"), "/obb/7"),
            (obb, Some("patch.10.org.example.app.obb"), "/obb/8"),
            (split, Some("camera"), "/module/1"),
            (split, Some("camera.config.arm64_v8a"), "/module/2"),
            (split, Some("both"), "/module/5"),
        ]
    );
    let variant = &release.variants[0];
    assert_eq!(variant.abis, [ARM64]);
    let checks = variant.artifacts.iter().map(|file| {
        let [checksum] = &file.checksums[..] else {
            panic!("{file:?}");
        };
        (file.size.unwrap(), checksum.to_string())
    });
    let expected = [
        (1000, 10, 0),
        (101, 10, 1),
        (580, 10, 480),
        (7, 0, 7),
        (8, 0, 8),
        (1, 0, 1),
        (2, 0, 2),
        (5, 0, 5),
    ];
    let expected = expected.map(|(size, id, number)| (size, format!("md5:{}", md5(id, number))));
    assert_eq!(checks.collect::<Vec<_>>(), expected);
}

/// The split with images.
fn images(release: &ResolvedRelease) -> &str {
    files(release)[2].1.unwrap()
}

#[tokio::test]
async fn images_are_for_a_usual_screen() {
    let (server, adapter) = store(&[bundle("1.0", 10, &[ARM64])]).await;
    let release = adapter.resolve(&package(), &abis(&[ARM64])).await;
    assert_eq!(images(&release.unwrap()), "config.xxhdpi");
    // The search, the upload, and its modules.
    assert_eq!(densities(&server), [None, Some(480), None]);

    // Without splits, there is nothing to choose from.
    let (server, adapter) = store(&[apk("1.0", 10, &[ARM64])]).await;
    let release = adapter.resolve(&package(), &abis(&[ARM64])).await;
    release.unwrap();
    assert_eq!(densities(&server), [None, None]);
}

#[tokio::test]
async fn upload_without_images_for_a_usual_screen_is_found() {
    let samples = [
        bundle("2.0", 20, &[ARM64]).densities(&[240, 320]),
        bundle("1.0", 10, &[ARM64]),
    ];
    for version in [VersionQuery::Latest, name("2.0"), code(20)] {
        for query in [ResolveQuery::default(), abis(&[ARM64])] {
            let query = pinned(version.clone(), query);
            let (server, adapter) = store(&samples).await;
            let release = adapter.resolve(&package(), &query).await.unwrap();
            assert_eq!(images(&release), "config.hdpi");
            assert_eq!(variants(Ok(release)), [(20, vec![ARM64])], "{query:?}");
            let mut asked = densities(&server);
            asked.retain(Option::is_some);
            assert_eq!(asked, [Some(480)]);
        }
    }
    let (server, adapter) = store(&samples).await;
    let versions = adapter.list_versions(&package(), &abis(&[ARM64])).await;
    assert_eq!(versions.unwrap().len(), 2);
    assert!(densities(&server).iter().all(Option::is_none));
}

/// Resolves a query while the store changes what it says about an upload if it is asked about the
/// screen.
async fn resolve_with_other_answer(edit: fn(&mut Value)) -> Result<ResolvedRelease> {
    let server = Server::start(move |_, request| {
        let device = Device::from_request(&parameters(request));
        let sample = bundle("1.0", 10, &[ARM64]);
        let is_other = device.density.is_some();
        let sample = if is_other {
            sample.edited(edit)
        } else {
            sample
        };
        answer(&[sample], request)
    })
    .await;
    adapter(&server).resolve(&package(), &abis(&[ARM64])).await
}

#[tokio::test]
async fn answer_about_the_screen_counts_only_if_nothing_is_missing() {
    for (edit, expected) in [
        ((|_| {}) as fn(&mut Value), "config.xxhdpi"),
        // The store may not say what is required.
        (
            |app| {
                app["aab"]["required_split_types"] = Value::Null;
                app["aab"]["splits"].as_array_mut().unwrap().remove(1);
            },
            "config.hdpi",
        ),
        (
            |app| {
                app["aab"]["required_split_types"] = Value::Null;
                let images = &mut app["aab"]["splits"][1];
                images["type"] = "LOCALE".into();
                images["name"] = "config.en".into();
            },
            "config.hdpi",
        ),
        (
            |app| {
                let required = json!(["ABI", "DENSITY", "TEXTURE"]);
                app["aab"]["required_split_types"] = required;
            },
            "config.hdpi",
        ),
    ] {
        let release = resolve_with_other_answer(edit).await.unwrap();
        assert_eq!(images(&release), expected);
        assert_eq!(release.trust_level, TRUSTED);
    }
}

#[tokio::test]
async fn answer_about_the_screen_does_not_lose_other_files() {
    let expansion = |app: &mut Value| {
        app["obb"] = json!({"main": {
            "filename": "main.10.org.example.app.obb",
            "md5sum": md5(0, 7),
            "filesize": 7,
            "path": "http://localhost/obb/7",
        }});
    };
    let server = Server::start(move |_, request| {
        let device = Device::from_request(&parameters(request));
        let sample = bundle("1.0", 10, &[ARM64]);
        let sample = if device.density.is_some() {
            sample
        } else {
            sample.edited(expansion)
        };
        answer(&[sample], request)
    })
    .await;
    let release = adapter(&server).resolve(&package(), &abis(&[ARM64])).await;
    let release = release.unwrap();
    assert_eq!(images(&release), "config.hdpi");
    assert_eq!(files(&release)[3].0, ArtifactKind::Obb);
}

#[tokio::test]
async fn screen_does_not_matter_without_images() {
    let sample = bundle("1.0", 10, &[ARM64]).edited(|app| {
        app["aab"]["required_split_types"] = json!(["ABI"]);
        app["aab"]["splits"].as_array_mut().unwrap().truncate(1);
    });
    let (server, adapter) = store(&[sample]).await;
    let release = adapter.resolve(&package(), &abis(&[ARM64])).await;
    assert_eq!(files(&release.unwrap()).len(), 2);
    assert_eq!(densities(&server), [None, None]);
}

#[tokio::test]
async fn answer_about_the_screen_is_about_the_same_upload() {
    for edit in [
        (|app| app["id"] = 11.into()) as fn(&mut Value),
        |app| app["file"]["vername"] = "1.1".into(),
        |app| app["file"]["vercode"] = 11.into(),
        |app| app["file"]["md5sum"] = md5(11, 0).into(),
        |app| app["file"]["md5sum"] = Value::Null,
    ] {
        let result = resolve_with_other_answer(edit).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
    let unsure: [fn(&mut Value); 2] = [
        |app| app["file"]["malware"]["rank"] = "UNKNOWN".into(),
        |app| {
            app["file"]["malware"]["rank"] = "UNKNOWN".into();
            app["aab"]["splits"].as_array_mut().unwrap().remove(1);
        },
    ];
    for edit in unsure {
        let release = resolve_with_other_answer(edit).await.unwrap();
        assert_eq!(release.trust_level, UNTRUSTED);
    }

    let server = Server::start(|_, request| {
        let device = Device::from_request(&parameters(request));
        if device.density.is_some() {
            return refusal(404, "APP-1");
        }
        answer(&[bundle("1.0", 10, &[ARM64])], request)
    })
    .await;
    let result = adapter(&server).resolve(&package(), &abis(&[ARM64])).await;
    assert!(
        matches!(&result, Err(Error::Parse(why)) if why.contains("just named")),
        "{result:?}"
    );
}

#[tokio::test]
async fn release_is_as_trusted_as_its_least_trusted_variant() {
    let server = Server::start(|_, request| {
        let device = Device::from_request(&parameters(request));
        let rank = if device.density.is_some() {
            "UNKNOWN"
        } else {
            "TRUSTED"
        };
        let samples = [
            apk("1.0", 10, &[ARM64]),
            bundle("1.0", 11, &[ARM32]).rank(rank),
        ];
        answer(&samples, request)
    })
    .await;
    let query = all(abis(&[ARM64, ARM32]));
    let release = adapter(&server).resolve(&package(), &query).await;
    let release = release.unwrap();
    assert_eq!(release.variants.len(), 2);
    assert_eq!(release.trust_level, UNTRUSTED);
}

#[tokio::test]
async fn package_without_all_its_parts_is_an_error() {
    let unknown = [json!([]), json!(["LATER"]), Value::Null];
    for delivery in unknown {
        let modules = json!([module("camera", 1, &delivery, &json!([]))]);
        let sample = apk("1.0", 10, &[]).modules(modules);
        let (result, _) = resolve(&[sample], &ResolveQuery::default()).await;
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }

    let samples = [bundle("1.0", 10, &[ARM64])];
    for (reply, expected) in [
        (refusal(404, "APP-1"), "doesn't know a file"),
        (refusal(400, "API-1"), "400"),
        (success("list", json!([{"name": "camera"}])), "says when"),
        (
            success("list", json!([{"delivery_types": ["INSTALL_TIME"]}])),
            "no URL",
        ),
    ] {
        let samples = samples.clone();
        let server = Server::start(move |_, request| {
            if request.line.contains("getDynamicSplits") {
                return reply.clone();
            }
            answer(&samples, request)
        })
        .await;
        let error = adapter(&server).resolve(&package(), &abis(&[ARM64])).await;
        let error = error.unwrap_err();
        // The package exists, so this isn't the reason.
        assert!(!matches!(error, Error::NotFound(_)), "{error:?}");
        let text = error.to_string().replace("doesn't say when", "says when");
        assert!(text.contains(expected), "{error}");
    }

    let samples = [bundle("1.0", 10, &[ARM64]).edited(|app| {
        app["aab"]["splits"].as_array_mut().unwrap().remove(0);
    })];
    let (result, _) = resolve(&samples, &abis(&[ARM64])).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn trusted_upload_wins_over_a_newer_one() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]).rank("UNKNOWN"),
        apk("3.0", 30, &[ARM32]).rank("WARNING"),
        apk("4.0", 40, &[X64]).rank("UNKNOWN"),
    ];
    for (requested, expected, trust_level) in [
        (&[][..], 10, TRUSTED),
        (&[ARM64], 10, TRUSTED),
        (&[ARM32, ARM64], 10, TRUSTED),
        (&[ARM32], 30, UNTRUSTED),
        (&[ARM32, X64], 40, UNTRUSTED),
        (&[X64, ARM32], 40, UNTRUSTED),
    ] {
        let (release, _) = resolve(&samples, &abis(requested)).await;
        let release = release.unwrap();
        assert_eq!(release.trust_level, trust_level, "{requested:?}");
        assert_eq!(variants(Ok(release))[0].0, expected, "{requested:?}");
    }
}

#[tokio::test]
async fn only_the_rank_makes_an_upload_trusted() {
    for (edit, expected) in [
        ((|_| {}) as fn(&mut Value), TRUSTED),
        (
            |app| app["file"]["malware"]["rank"] = "trusted".into(),
            UNTRUSTED,
        ),
        (
            |app| app["file"]["malware"]["rank"] = "CRITICAL".into(),
            UNTRUSTED,
        ),
        (
            |app| app["file"]["malware"]["rank"] = Value::Null,
            UNTRUSTED,
        ),
        (|app| app["file"]["malware"] = Value::Null, UNTRUSTED),
        (|app| app["file"]["malware"] = json!({}), UNTRUSTED),
    ] {
        let samples = [apk("1.0", 10, &[]).edited(edit)];
        let (server, adapter) = store(&samples).await;
        let query = ResolveQuery::default();
        let release = adapter.resolve(&package(), &query).await.unwrap();
        assert_eq!(release.trust_level, expected);
        let versions = adapter.list_versions(&package(), &query).await.unwrap();
        assert_eq!(versions[0].trust_level, expected);
        drop(server);
    }
}

#[tokio::test]
async fn release_is_not_more_trusted_than_any_answer_about_it() {
    for (listed, described, expected) in [
        ("TRUSTED", "TRUSTED", TRUSTED),
        ("TRUSTED", "WARNING", UNTRUSTED),
        ("WARNING", "TRUSTED", UNTRUSTED),
    ] {
        let server = Server::start(move |_, request| {
            let is_list = request.line.contains("listAppVersions");
            let rank = if is_list { listed } else { described };
            answer(&[apk("1.0", 10, &[ARM64]).rank(rank)], request)
        })
        .await;
        let query = pinned(name("1.0"), abis(&[ARM64]));
        let release = adapter(&server).resolve(&package(), &query).await;
        assert_eq!(release.unwrap().trust_level, expected);
    }
}

#[tokio::test]
async fn upload_that_differs_from_the_list_is_an_error() {
    for edit in [
        (|app| app["file"]["vername"] = "1.1".into()) as fn(&mut Value),
        |app| app["file"]["vercode"] = 11.into(),
        |app| app["id"] = 11.into(),
        |app| app["package"] = "org.example.other".into(),
    ] {
        let server = Server::start(move |_, request| {
            let sample = apk("1.0", 10, &[ARM64]);
            let is_list = request.line.contains("listAppVersions");
            let sample = if is_list { sample } else { sample.edited(edit) };
            answer(&[sample], request)
        })
        .await;
        let query = pinned(name("1.0"), abis(&[ARM64]));
        let error = adapter(&server).resolve(&package(), &query).await;
        assert!(matches!(error, Err(Error::Parse(_))), "{error:?}");
    }
}

#[tokio::test]
async fn pinned_version_is_found() {
    let samples = [
        apk("1.0", 15, &[ARM32]),
        apk("1.0", 16, &[ARM64]),
        apk("1.0", 18, &[X64]),
        apk("2.0", 26, &[ARM64]),
    ];
    let default = ResolveQuery::default();
    for (query, expected) in [
        (pinned(name("1.0"), default.clone()), 16),
        (pinned(name("1.0"), abis(&[X64, ARM64])), 18),
        (pinned(name("1.0"), abis(&[ARM64, X64])), 16),
        (pinned(code(18), default.clone()), 18),
        (pinned(code(15), abis(&[ARM64, ARM32])), 15),
    ] {
        let (release, _) = resolve(&samples, &query).await;
        assert_eq!(variants(release)[0].0, expected, "{query:?}");
    }

    let highest = i64::from(i32::MAX);
    let upload = apk("1.0", highest, &[ARM64]);
    let (release, _) = resolve(&[upload], &pinned(code(highest), default.clone())).await;
    assert_eq!(variants(release)[0].0, highest);

    // The store refuses codes that no upload can have.
    let impossible = [code(-1), code(highest + 1), code(i64::MAX)];
    for version in [name("1"), code(1), code(0)].into_iter().chain(impossible) {
        for query in [default.clone(), abis(&[ARM64, ARM32])] {
            let (result, _) = resolve(&samples, &pinned(version.clone(), query)).await;
            assert!(
                matches!(&result, Err(Error::VersionNotFound { version: missing, .. })
                    if *missing == version),
                "{result:?}"
            );
        }
    }
}

#[tokio::test]
async fn pinned_version_prefers_a_trusted_upload() {
    let samples = [
        apk("1.0", 10, &[ARM64]).rank("UNKNOWN"),
        apk("1.0", 10, &[ARM32]).id(11),
        apk("2.0", 20, &[ARM64]),
    ];
    for version in [name("1.0"), code(10)] {
        let query = pinned(version, abis(&[ARM64, ARM32]));
        let (release, _) = resolve(&samples, &query).await;
        let release = release.unwrap();
        assert_eq!(release.trust_level, TRUSTED);
        assert_eq!(variants(Ok(release)), [(10, vec![ARM32])]);
    }
}

#[tokio::test]
async fn trusted_pinned_version_is_not_looked_for_again() {
    let samples = [apk("1.0", 15, &[ARM32]), apk("1.0", 16, &[ARM64])];
    let (server, adapter) = store(&samples).await;
    let query = pinned(name("1.0"), ResolveQuery::default());
    adapter.resolve(&package(), &query).await.unwrap();
    // The list, the upload, and its modules.
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn newest_version_for_any_requested_abi_wins() {
    let samples = [
        apk("1.0", 15, &[ARM32]),
        apk("1.0", 16, &[ARM64]),
        // This one has a higher code than the build for the preferred ABI.
        apk("2.0", 28, &[X64]),
        apk("2.0", 26, &[ARM64]),
    ];
    for (requested, expected) in [
        (&[][..], 26),
        (&[ARM32], 15),
        (&[ARM64, X64], 26),
        (&[X64, ARM64], 28),
        (&[ARM32, X64], 28),
        (&[ARM32, ARM64], 26),
    ] {
        let (release, _) = resolve(&samples, &abis(requested)).await;
        assert_eq!(variants(release)[0].0, expected, "{requested:?}");
    }
}

#[tokio::test]
async fn preferred_abi_wins_if_nothing_else_differs() {
    // The same code, but different names, so they aren't builds of one version.
    let samples = [
        apk("1.0-arm64", 10, &[ARM64]),
        apk("1.0-arm32", 10, &[ARM32]).id(11),
        apk("1.0-x64", 10, &[X64]).id(12),
        apk("1.0-x86", 10, &[Abi::X86]).id(13),
    ];
    for (requested, expected) in [
        (&[][..], ARM64),
        (&[ARM64, ARM32], ARM64),
        (&[ARM32, ARM64], ARM32),
        (&[ARM64, X64], ARM64),
    ] {
        let (release, _) = resolve(&samples, &abis(requested)).await;
        assert_eq!(variants(release), [(10, vec![expected])], "{requested:?}");
    }
}

#[tokio::test]
async fn uploads_without_a_name_are_different_versions() {
    let samples = [apk("", 10, &[ARM64]), apk("", 11, &[ARM32])];
    let (release, _) = resolve(&samples, &abis(&[ARM64, ARM32])).await;
    let release = release.unwrap();
    assert_eq!(release.version_name, None);
    assert_eq!(variants(Ok(release)), [(11, vec![ARM32])]);

    let query = all(abis(&[ARM64, ARM32]));
    let (release, _) = resolve(&samples, &query).await;
    assert_eq!(variants(release), [(11, vec![ARM32])]);
}

#[tokio::test]
async fn build_for_a_rare_abi_is_found_without_asking_for_it() {
    let sample = apk("1.0", 10, &[Abi::Riscv64]);
    let unnamed = sample.clone().cpus(&[]).selected_for(&[Abi::Riscv64]);
    for (sample, looked) in [(sample, 0), (unnamed, 1)] {
        let (release, files) = resolve(&[sample], &ResolveQuery::default()).await;
        assert_eq!(variants(release), [(10, vec![Abi::Riscv64])]);
        assert_eq!(files, looked);
    }
}

#[tokio::test]
async fn abis_come_from_the_store_or_from_the_files() {
    let any = &[][..];
    let bundled = || bundle("1.0", 10, &[ARM64, ARM32]);
    for (sample, requested, expected, looked) in [
        (apk("1.0", 10, &[X64, ARM64]), any, vec![X64, ARM64], 0),
        (apk("1.0", 10, &[X64]), &[X64], vec![X64], 0),
        // The split tells more than the base APK.
        (bundled(), any, vec![ARM64], 0),
        (bundled(), &[ARM32], vec![ARM32], 0),
        (bundled().cpus(&["x86"]), &[ARM32], vec![ARM32], 0),
        (
            bundled().cpus(&["arm64-v8a", "armeabi-v7a"]),
            &[ARM32],
            vec![ARM32],
            0,
        ),
        (bundled().cpus(&["arm64-v8a"]), &[ARM32], vec![ARM32], 0),
        // Without native code
        (apk("1.0", 10, &[]), any, vec![Abi::Universal], 1),
        (apk("1.0", 10, &[]), &[ARM32], vec![Abi::Universal], 1),
        (
            apk("1.0", 10, &[]),
            &[Abi::Universal],
            vec![Abi::Universal],
            1,
        ),
        // The store doesn't know that there is native code, or for what.
        (apk("1.0", 10, &[X64]).cpus(&[]), &[X64], vec![X64], 1),
        (
            apk("1.0", 10, &[ARM64])
                .cpus(&["x86", "future"])
                .selected_for(&[ARM64]),
            &[ARM64],
            vec![ARM64],
            1,
        ),
        // This isn't the name of an ABI.
        (
            apk("1.0", 10, &[ARM64])
                .cpus(&["universal"])
                .selected_for(&[ARM64]),
            any,
            vec![ARM64],
            1,
        ),
        // The store names ABIs, but the split for them is missing.
        (
            apk("1.0", 10, &[]).cpus(&["x86"]).selected_for(&[ARM64]),
            &[ARM64],
            vec![],
            1,
        ),
        // Nobody knows.
        (
            apk("1.0", 10, &[ARM64]).cpus(&[]).without_ranges(),
            any,
            vec![],
            1,
        ),
        (
            apk("1.0", 10, &[ARM64]).cpus(&[]).without_ranges(),
            &[ARM64],
            vec![],
            1,
        ),
    ] {
        let description = (sample.cpus.clone(), requested);
        let (release, files) = resolve(&[sample], &abis(requested)).await;
        assert_eq!(variants(release), [(10, expected)], "{description:?}");
        assert_eq!(files, looked, "{description:?}");
    }
}

#[tokio::test]
async fn build_that_is_not_for_the_abi_is_passed_over() {
    let future = Sample {
        libraries: vec!["loongarch64"],
        cpus: Vec::new(),
        ..apk("2.0", 20, &[])
    };
    for wrong in [
        // The store knows nothing about the native code, so it has this for every device.
        apk("2.0", 20, &[X64]).cpus(&[]),
        apk("2.0", 20, &[X64])
            .cpus(&["armeabi-v7a"])
            .selected_for(&[ARM64, ARM32]),
        // It has no split for the device and offers another one.
        bundle("2.0", 20, &[X64]).selected_for(&[ARM64, ARM32]),
        future.clone(),
    ] {
        let (result, _) = resolve(std::slice::from_ref(&wrong), &abis(&[ARM64])).await;
        assert!(
            matches!(&result, Err(Error::ArchNotAvailable { requested, .. })
                if *requested == [ARM64]),
            "{result:?}"
        );
        for query in [
            pinned(name("2.0"), abis(&[ARM64])),
            pinned(code(20), abis(&[ARM64])),
            // The API level isn't the reason.
            sdk(29, abis(&[ARM64])),
        ] {
            let (result, _) = resolve(std::slice::from_ref(&wrong), &query).await;
            assert!(
                matches!(&result, Err(Error::ArchNotAvailable { .. })),
                "{result:?}"
            );
        }
        // Another ABI has an older version that fits.
        let samples = [wrong.selected_for(&[ARM64]), apk("1.0", 10, &[ARM32]).id(1)];
        let (release, _) = resolve(&samples, &abis(&[ARM64, ARM32])).await;
        assert_eq!(variants(release), [(10, vec![ARM32])]);
    }

    // If the ABI doesn't matter, it is just unknown.
    let (release, _) = resolve(&[future], &ResolveQuery::default()).await;
    assert_eq!(variants(release), [(20, vec![])]);
}

#[tokio::test]
async fn failure_to_look_into_a_file_is_an_error() {
    let server = Server::start(|_, request| {
        if request.line.starts_with("GET /files/") {
            return Reply::new(410, "");
        }
        answer(&[apk("1.0", 10, &[])], request)
    })
    .await;
    let error = adapter(&server).resolve(&package(), &abis(&[ARM64])).await;
    assert!(
        matches!(
            error,
            Err(Error::Http {
                status: Some(410),
                ..
            })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn all_variants_are_those_of_one_version_that_match() {
    let samples = [
        apk("1.0", 15, &[ARM32]),
        apk("1.0", 16, &[ARM64]),
        apk("2.0", 25, &[ARM32]).rank("UNKNOWN"),
        apk("2.0", 26, &[ARM64]),
        apk("2.0", 28, &[X64]),
        apk("2.0", 29, &[Abi::Mips]),
    ];
    let default = ResolveQuery::default();
    let mips = (29, vec![Abi::Mips]);
    let [arm64, arm32, x64] = [(26, vec![ARM64]), (15, vec![ARM32]), (28, vec![X64])];
    for (query, expected) in [
        // The build for 32-bit ARM isn't trusted.
        (default.clone(), vec![arm64.clone(), x64.clone(), mips]),
        (abis(&[X64, ARM32, ARM64]), vec![x64, arm64.clone()]),
        (abis(&[ARM32]), vec![arm32.clone()]),
        (
            pinned(name("1.0"), default.clone()),
            vec![(16, vec![ARM64]), arm32],
        ),
        (
            pinned(name("2.0"), abis(&[ARM32, ARM64])),
            vec![arm64.clone()],
        ),
        (pinned(code(26), default), vec![arm64]),
    ] {
        let (release, _) = resolve(&samples, &all(query.clone())).await;
        let release = release.unwrap();
        assert_eq!(release.trust_level, TRUSTED);
        assert_eq!(variants(Ok(release)), expected, "{query:?}");
    }
}

#[tokio::test]
async fn all_variants_include_builds_of_a_version_that_the_store_does_not_prefer() {
    let samples = [
        apk("1.0", 10, &[ARM64]).rank("UNKNOWN"),
        // Trusted, but older
        apk("0.9", 9, &[ARM32]),
        apk("2.0", 20, &[ARM64]),
        apk("2.0", 21, &[ARM32]).min_sdk(30),
        apk("3.0", 31, &[ARM32]),
        apk("3.0", 30, &[ARM64]).rank("UNKNOWN"),
    ];
    let query = all(abis(&[ARM64, ARM32]));
    let (release, _) = resolve(&samples, &query).await;
    assert_eq!(variants(release), [(31, vec![ARM32])]);

    let without_newest = &samples[..4];
    let (release, _) = resolve(without_newest, &query).await;
    assert_eq!(variants(release), [(20, vec![ARM64]), (21, vec![ARM32])]);
    let (release, _) = resolve(without_newest, &sdk(29, query)).await;
    assert_eq!(variants(release), [(20, vec![ARM64])]);

    // The store prefers another version for one of the ABIs, but has this one too.
    let samples = [
        apk("1.0", 16, &[ARM32]),
        apk("2.0", 15, &[ARM32]),
        apk("2.0", 26, &[ARM64]),
    ];
    let [arm64, arm32] = [(26, vec![ARM64]), (15, vec![ARM32])];
    let (release, _) = resolve(&samples, &all(abis(&[ARM64, ARM32]))).await;
    assert_eq!(variants(release), [arm64.clone(), arm32.clone()]);
    let (release, _) = resolve(&samples, &all(abis(&[ARM32, ARM64]))).await;
    assert_eq!(variants(release), [arm32, arm64]);

    // What it has of this version is less trusted.
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("1.0", 11, &[ARM32]),
        apk("0.5", 50, &[ARM32]).rank("UNKNOWN"),
        apk("0.5", 51, &[ARM64]),
    ];
    let (release, _) = resolve(&samples, &all(abis(&[ARM32, ARM64]))).await;
    assert_eq!(variants(release), [(51, vec![ARM64])]);
}

#[tokio::test]
async fn build_for_several_abis_is_one_variant() {
    for (sample, expected) in [
        (apk("1.0", 10, &[]), vec![(10, vec![Abi::Universal])]),
        (
            apk("1.0", 10, &[ARM64, ARM32]),
            vec![(10, vec![ARM64, ARM32])],
        ),
        // Each ABI has other files.
        (
            bundle("1.0", 10, &[ARM64, ARM32]),
            vec![(10, vec![ARM64]), (10, vec![ARM32])],
        ),
    ] {
        for query in [ResolveQuery::default(), abis(&[ARM64, ARM32])] {
            let (release, _) = resolve(std::slice::from_ref(&sample), &all(query)).await;
            assert_eq!(variants(release), expected);
        }
    }
}

#[tokio::test]
async fn old_android_gets_an_older_version() {
    let samples = [
        apk("1.0", 10, &[ARM64]).min_sdk(21),
        apk("2.0", 20, &[ARM64]).min_sdk(30),
    ];
    for (level, expected) in [(30, 20), (29, 10), (21, 10)] {
        let (release, _) = resolve(&samples, &sdk(level, ResolveQuery::default())).await;
        assert_eq!(variants(release)[0].0, expected);
    }
}

#[tokio::test]
async fn error_tells_why_nothing_matches() {
    let samples = [apk("1.0", 10, &[ARM64]).min_sdk(30)];
    let default = ResolveQuery::default();
    for query in [
        sdk(29, default.clone()),
        sdk(29, abis(&[ARM64])),
        sdk(29, abis(&[X64, ARM64])),
        sdk(29, pinned(name("1.0"), default.clone())),
        sdk(29, pinned(code(10), abis(&[ARM64]))),
    ] {
        let (result, _) = resolve(&samples, &query).await;
        assert!(
            matches!(&result, Err(Error::VersionNotFound { version, .. })
                if *version == query.version),
            "{result:?}"
        );
    }
    for query in [
        abis(&[X64]),
        sdk(29, abis(&[X64])),
        sdk(30, abis(&[X64, ARM32])),
        pinned(name("1.0"), abis(&[X64])),
        pinned(code(10), abis(&[X64])),
    ] {
        let (result, _) = resolve(&samples, &query).await;
        assert!(
            matches!(&result, Err(Error::ArchNotAvailable { requested, .. })
                if *requested == query.abis),
            "{query:?} {result:?}"
        );
    }
    for query in [default, abis(&[X64])] {
        let (result, _) = resolve(&[], &query).await;
        assert!(
            matches!(&result, Err(Error::NotFound(id)) if id.as_str() == PACKAGE),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn malformed_file_is_an_error_only_if_it_is_needed() {
    let malformed = apk("2.0", 20, &[ARM64]).edited(|app| app["file"]["md5sum"] = Value::Null);
    let good = apk("1.0", 10, &[ARM32]);
    let samples = [malformed.rank("UNKNOWN"), good];
    let (release, _) = resolve(&samples, &abis(&[ARM64, ARM32])).await;
    assert_eq!(variants(release), [(10, vec![ARM32])]);
    let (result, _) = resolve(&samples, &abis(&[ARM64])).await;
    assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");

    let (_server, adapter) = store(&samples).await;
    let query = ResolveQuery::default();
    let versions = adapter.list_versions(&package(), &query).await.unwrap();
    assert_eq!(versions.len(), 2);
}
