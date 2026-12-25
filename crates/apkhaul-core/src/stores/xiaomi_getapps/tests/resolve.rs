use std::slice::from_ref;

use serde_json::json;

use super::{
    ID, OTHER_ID, PACKAGE, Stores, abis, adapter, code, coded, in_country, is_arch_not_available,
    is_version_not_found, named, package, paths, resolve, sample, start, target, with_sdk,
};
use crate::Error;
use crate::model::{
    Abi, ArtifactKind, Checksum, DownloadArtifact, DownloadUrl, ReleaseVariant, ResolveQuery,
    ResolvedRelease, TrustLevel, VersionQuery,
};
use crate::store::Store;
use crate::tests::log::Log;
use crate::tests::server::{Reply, Server, part};
use crate::tests::zip::Zip;

const ARM64: Abi = Abi::Arm64V8a;
const ARM32: Abi = Abi::ArmeabiV7a;

const LOOKUP: &str = "/china/lookup";
const GLOBAL_LOOKUP: &str = "/global/lookup";

fn download() -> String {
    format!("/china/download/{ID}")
}

#[tokio::test]
async fn release_has_everything_that_the_store_says() {
    let build = sample("1.0", 42, &[ARM64]);
    let server = start(Stores::china(from_ref(&build))).await;

    let release = adapter(&server, "")
        .resolve(&package(), &abis(&[ARM64]))
        .await
        .unwrap();

    assert_eq!(
        release,
        ResolvedRelease {
            source: "xiaomi-getapps".into(),
            package_id: package(),
            version_name: Some("1.0".into()),
            trust_level: TrustLevel::OfficialStore,
            variants: vec![ReleaseVariant {
                version_code: Some(42),
                abis: vec![ARM64],
                artifacts: vec![DownloadArtifact {
                    kind: ArtifactKind::Apk,
                    name: None,
                    url: DownloadUrl::parse(server.url("/files/42").as_str()).unwrap(),
                    size: Some(build.content().len() as u64),
                    checksums: vec![format!("md5:{}", build.md5()).parse::<Checksum>().unwrap()],
                }],
            }],
        }
    );
    assert_eq!(paths(&server), [LOOKUP, &download(), "/files/42"]);
}

#[tokio::test]
async fn file_is_not_looked_into_if_any_abi_will_do() {
    let (result, paths) = resolve(
        Stores::china(&[sample("1.0", 42, &[ARM64])]),
        &ResolveQuery::default(),
    )
    .await;

    assert_eq!(result.unwrap().variants[0].abis, []);
    assert_eq!(paths, [LOOKUP, &download()]);
}

#[tokio::test]
async fn country_of_the_query_beats_the_configured_region() {
    const CN: &str = "stores.xiaomi-getapps.region = 'cn'";
    const GLOBAL: &str = "stores.xiaomi-getapps.region = 'global'";
    let stores = Stores {
        china: vec![sample("cn", 1, &[ARM64])],
        ..Stores::global(&[sample("global", 2, &[ARM64])], &["ID", "RU"])
    };
    let server = start(stores).await;
    for (options, country, expected, lo) in [
        ("", None, "cn", "CN"),
        (CN, None, "cn", "CN"),
        (GLOBAL, None, "global", "ID"),
        (GLOBAL, Some("CN"), "cn", "CN"),
        (GLOBAL, Some("cn"), "cn", "CN"),
        (GLOBAL, Some("RU"), "global", "RU"),
        (CN, Some("ru"), "global", "RU"),
    ] {
        let query = ResolveQuery {
            region: country.map(Into::into),
            ..ResolveQuery::default()
        };
        let release = adapter(&server, options)
            .resolve(&package(), &query)
            .await
            .unwrap();

        assert_eq!(release.version_name.as_deref(), Some(expected));
        let trust_level = match expected {
            "cn" => TrustLevel::OfficialStore,
            _ => TrustLevel::ThirdPartyTrusted,
        };
        assert_eq!(release.trust_level, trust_level);
        let requests = server.requests();
        for request in &requests[requests.len() - 2..] {
            let url = target(request);
            let (_, value) = url.query_pairs().find(|(name, _)| name == "lo").unwrap();
            assert_eq!(value, lo, "{options:?} {country:?}");
        }
    }
}

#[tokio::test]
async fn missing_package_is_not_looked_for_in_the_other_store() {
    let only_global = Stores::global(&[sample("1.0", 1, &[ARM64])], &["ID"]);
    let (result, paths) = resolve(only_global, &ResolveQuery::default()).await;
    assert!(matches!(result, Err(Error::NotFound(id)) if id == package()));
    assert_eq!(paths, [LOOKUP]);

    let only_china = Stores::china(&[sample("1.0", 1, &[ARM64])]);
    let (result, paths) = resolve(only_china.clone(), &in_country("ID")).await;
    assert!(matches!(result, Err(Error::NotFound(id)) if id == package()));
    assert_eq!(paths, [GLOBAL_LOOKUP]);

    let (result, paths) = resolve(only_china, &in_country("US")).await;
    assert!(matches!(result, Err(Error::NotFound(id)) if id == package()));
    assert_eq!(paths, [GLOBAL_LOOKUP, GLOBAL_LOOKUP]);
}

#[tokio::test]
async fn package_for_other_countries_is_reported_as_such() {
    let stores = Stores::global(&[sample("1.0", 1, &[ARM64])], &["ID", "RU"]);

    let (result, paths) = resolve(stores, &in_country("us")).await;

    let Err(Error::RegionNotAvailable { package, region }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(package.as_str(), PACKAGE);
    assert_eq!(region.as_deref(), Some("US"));
    assert_eq!(paths, [GLOBAL_LOOKUP, GLOBAL_LOOKUP]);
}

#[tokio::test]
async fn split_package_has_all_apks_and_the_base_first() {
    let stores = Stores::global(&[sample("1.0", 42, &[ARM64])], &["ID"]).edited(|answer| {
        let part = |module: &str, name: &str, kind: &str, size: u64| {
            json!({
                "module": module, "name": name, "type": kind, "url": format!("AppStore/{name}"),
                "originUrl": "http://internal.example/secret", "hash": "0".repeat(32), "size": size,
            })
        };
        answer["apks"] = json!([
            part("main", "config.arm64_v8a", "arm64-v8a", 2),
            part("camera", "camera", "base", 3),
            part("main", "base", "base", 1),
            part("main", "config.xhdpi", "xhdpi", 4),
        ]);
    });
    let query = ResolveQuery {
        abis: vec![ARM64],
        ..in_country("ID")
    };

    let (result, paths) = resolve(stores, &query).await;

    let release = result.unwrap();
    let variant = &release.variants[0];
    let files: Vec<_> = variant
        .artifacts
        .iter()
        .map(|file| (file.kind, file.name.as_deref(), file.size.unwrap()))
        .collect();
    assert_eq!(
        files,
        [
            (ArtifactKind::Apk, None, 1),
            (ArtifactKind::SplitApk, Some("config.arm64_v8a"), 2),
            (ArtifactKind::SplitApk, Some("camera"), 3),
            (ArtifactKind::SplitApk, Some("config.xhdpi"), 4),
        ]
    );
    let url = variant.artifacts[1].url.expose();
    assert_eq!(url.path(), "/files/AppStore/config.arm64_v8a");
    assert_eq!(variant.abis, [ARM64]);
    // The names of the splits already tell the ABI.
    assert_eq!(
        paths,
        [GLOBAL_LOOKUP, &format!("/global/download/{OTHER_ID}")]
    );
}

#[tokio::test]
async fn newest_version_for_any_of_the_abis_comes_first() {
    let stores = Stores::china(&[sample("2.0", 20, &[ARM64]), sample("1.0", 10, &[ARM32])]);
    for order in [[ARM64, ARM32], [ARM32, ARM64]] {
        let (result, _) = resolve(stores.clone(), &abis(&order)).await;
        assert_eq!(code(result), 20);
    }
    let (result, paths) = resolve(stores, &abis(&[ARM32, Abi::X86, ARM32])).await;
    assert_eq!(code(result), 10);
    // One request for each ABI, however often the query names it.
    let downloads = paths.iter().filter(|path| **path == download());
    assert_eq!(downloads.count(), 2);
}

#[tokio::test]
async fn preferred_abi_decides_between_builds_with_the_same_code() {
    let mut arm = sample("1.0", 10, &[ARM64]);
    arm.devices = vec![ARM64];
    let stores = Stores::china(&[arm]).edited(|answer| {
        // Two builds may share a versionCode. The size tells them apart here.
        if answer["fitness"] == 1 {
            answer["fitness"] = json!(0);
            answer["apks"][0]["size"] = json!(7);
        }
    });
    let size = |release: ResolvedRelease| release.variants[0].artifacts[0].size.unwrap();

    let (result, _) = resolve(stores.clone(), &abis(&[Abi::X86, ARM64])).await;
    assert_eq!(size(result.unwrap()), 7);
    let (result, _) = resolve(stores, &abis(&[ARM64, Abi::X86])).await;
    assert_ne!(size(result.unwrap()), 7);
}

#[tokio::test]
async fn file_decides_which_abis_a_build_has() {
    let x86 = [Abi::X86_64];
    let emulated = sample("1.0", 10, &[ARM32]).offered_to(&[ARM32, Abi::X86_64]);
    let (result, paths) = resolve(Stores::china(from_ref(&emulated)), &abis(&x86)).await;
    assert!(is_arch_not_available(result, &x86));
    assert_eq!(paths, [LOOKUP, &download(), "/files/10"]);

    // A build for another requested ABI is found behind it.
    let older = sample("0.9", 9, &[ARM64]);
    let query = abis(&[Abi::X86_64, ARM64]);
    let (result, _) = resolve(Stores::china(&[emulated, older]), &query).await;
    assert_eq!(code(result), 9);
}

#[tokio::test]
async fn build_without_native_code_runs_everywhere() {
    for abi in [ARM64, Abi::Riscv64, Abi::Universal] {
        let (result, _) = resolve(Stores::china(&[sample("1.0", 10, &[])]), &abis(&[abi])).await;
        assert_eq!(result.unwrap().variants[0].abis, [Abi::Universal]);
    }
    let native = Stores::china(&[sample("1.0", 10, &[ARM64])]);
    let (result, _) = resolve(native, &abis(&[Abi::Universal])).await;
    assert!(is_arch_not_available(result, &[Abi::Universal]));
}

#[tokio::test]
async fn unknown_abis_are_not_taken_for_a_match() {
    let hidden = sample("1.0", 10, &[ARM64]).without_ranges();
    let (result, _) = resolve(Stores::china(from_ref(&hidden)), &abis(&[ARM64])).await;
    let message = result.unwrap_err().to_string();
    assert!(
        message.starts_with("not supported: finding out the ABIs"),
        "{message}"
    );

    let older = sample("0.9", 9, &[Abi::X86]);
    let stores = Stores::china(&[hidden.clone(), older]);
    let (result, _) = resolve(stores, &abis(&[ARM64, Abi::X86])).await;
    assert_eq!(code(result), 9);

    let (result, _) = resolve(Stores::china(&[hidden]), &ResolveQuery::default()).await;
    assert_eq!(code(result), 10);
}

#[tokio::test]
async fn error_says_why_the_abis_are_unknown() {
    let stores = Stores::china(&[sample("1.0", 10, &[]).offered_to(&[ARM64])]);
    let content = Zip::new()
        .stored("AndroidManifest.xml", "")
        .stored("lib/loongarch64/libapp.so", "")
        .build();
    let server = Server::start(move |_, request| {
        if target(request).path() == "/files/10" {
            part(&content, request)
        } else {
            stores.answer(request)
        }
    })
    .await;

    let result = adapter(&server, "")
        .resolve(&package(), &abis(&[ARM64]))
        .await;

    let error = result.unwrap_err();
    assert!(matches!(&error, Error::Unsupported(_)), "{error:?}");
    assert!(error.to_string().contains("loongarch64"), "{error}");
}

#[tokio::test]
async fn file_for_several_abis_is_looked_into_once() {
    let devices = [Abi::X86, Abi::X86_64, Abi::Mips];
    let hidden = sample("1.0", 10, &[ARM32])
        .offered_to(&devices)
        .without_ranges();
    let build = sample("1.0", 10, &[ARM32]).offered_to(&devices);
    for build in [build, hidden] {
        let looks = async |abis: &[Abi]| {
            let (result, paths) =
                resolve(Stores::china(from_ref(&build)), &super::abis(abis)).await;
            result.unwrap_err();
            paths.iter().filter(|path| *path == "/files/10").count()
        };
        let once = looks(&devices[..1]).await;
        assert!(once > 0);
        assert_eq!(looks(&devices).await, once);
    }
}

#[tokio::test]
async fn failure_to_look_into_a_file_is_an_error() {
    let stores = Stores::china(&[sample("1.0", 10, &[ARM64])]).edited(|answer| {
        answer["apks"][0]["url"] = json!("missing");
    });

    let (result, _) = resolve(stores, &abis(&[ARM64])).await;

    let error = result.unwrap_err();
    assert!(
        matches!(
            error,
            Error::Http {
                status: Some(404),
                ..
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn device_that_can_not_run_the_app_gets_no_file() {
    let store = Stores::china(&[sample("1.0", 10, &[ARM64]).min_sdk(23)]);

    let (result, paths) = resolve(store.clone(), &abis(&[Abi::X86_64])).await;
    assert!(is_arch_not_available(result, &[Abi::X86_64]));
    assert_eq!(paths, [LOOKUP, &download()]);

    let old = ResolveQuery {
        target_sdk: Some(22),
        ..abis(&[ARM64])
    };
    let (result, _) = resolve(store.clone(), &old).await;
    assert!(is_version_not_found(result, &old));

    // The build for one of the ABIs only needs a newer Android version, so the ABIs aren't the reason.
    let both = ResolveQuery {
        abis: vec![Abi::X86_64, ARM64],
        ..old.clone()
    };
    let (result, _) = resolve(store.clone(), &both).await;
    assert!(is_version_not_found(result, &both));

    let new = ResolveQuery {
        target_sdk: Some(23),
        ..old
    };
    assert_eq!(code(resolve(store, &new).await.0), 10);
}

#[tokio::test]
async fn older_version_is_offered_to_an_older_device() {
    let store = Stores::china(&[
        sample("2.0", 20, &[ARM64]).min_sdk(30),
        sample("1.0", 10, &[ARM64]),
    ]);
    let query = ResolveQuery {
        target_sdk: Some(29),
        ..ResolveQuery::default()
    };

    assert_eq!(code(resolve(store.clone(), &query).await.0), 10);
    let (result, _) = resolve(store, &ResolveQuery::default()).await;
    assert_eq!(code(result), 20);
}

#[tokio::test]
async fn abi_is_no_obstacle_if_the_query_names_none() {
    let store = Stores::china(&[sample("1.0", 10, &[Abi::X86])]);
    let (result, _) = resolve(store.clone(), &ResolveQuery::default()).await;
    assert_eq!(code(result), 10);

    // The store names only one reason, so it isn't known whether the API level is enough.
    let query = ResolveQuery {
        target_sdk: Some(30),
        ..ResolveQuery::default()
    };
    let (result, _) = resolve(store, &query).await;
    let message = result.unwrap_err().to_string();
    assert!(message.contains("which API level"), "{message}");
}

#[tokio::test]
async fn reason_is_understood_in_every_language() {
    let store = Stores::china(&[sample("1.0", 10, &[ARM64]).min_sdk(23)]);
    for locale in [None, Some("zh"), Some("en-US"), Some("ru")] {
        let query = |query: ResolveQuery| ResolveQuery {
            locale: locale.map(Into::into),
            ..query
        };
        let (result, _) = resolve(store.clone(), &query(abis(&[Abi::X86_64]))).await;
        assert!(is_arch_not_available(result, &[Abi::X86_64]), "{locale:?}");

        let old = query(with_sdk(22, abis(&[ARM64])));
        let (result, _) = resolve(store.clone(), &old).await;
        assert!(is_version_not_found(result, &old), "{locale:?}");
    }
}

#[tokio::test]
async fn unknown_obstacle_is_not_ignored() {
    let store = Stores::china(&[sample("1.0", 10, &[ARM64])]);
    let edits: [super::Edit; 4] = [
        // The words alone don't count, because they can change.
        |answer| {
            answer["fitness"] = json!(1);
            answer["unfitnessDesc"] = json!("您的CPU类型");
        },
        |answer| {
            answer["fitness"] = json!(1);
            answer["filterCode"] = json!(8);
            answer["unfitnessDesc"] = json!("您的安卓版本");
        },
        |answer| {
            answer["fitness"] = json!(1);
            answer["unfitnessDesc"] = json!("secret");
        },
        |answer| answer["fitness"] = json!(2),
    ];
    for edit in edits {
        for query in [ResolveQuery::default(), abis(&[ARM64])] {
            let (result, _) = resolve(store.clone().edited(edit), &query).await;
            let error = result.unwrap_err();
            assert!(matches!(&error, Error::Unsupported(_)), "{error:?}");
            let message = error.to_string();
            assert!(message.contains("doesn't explain"), "{message}");
            assert!(!message.contains("secret"), "{message}");
        }
    }
}

/// Has a build for each of three ABIs. That for `arm64-v8a` needs Android 6.
fn three_builds() -> Stores {
    Stores::china(&[
        sample("3.0", 30, &[ARM64]).min_sdk(23),
        sample("2.0", 20, &[ARM32]),
        // It says that it is for x86, but has other code.
        sample("1.0", 10, &[Abi::Mips64]).offered_to(&[Abi::X86]),
    ])
}

#[tokio::test]
async fn unexplained_reason_counts_more_than_the_android_version_and_this_more_than_the_abi() {
    let withheld: super::Edit = |answer| {
        if answer["versionCode"] == 20 {
            answer["fitness"] = json!(1);
            answer["filterCode"] = json!(8);
        }
    };
    let no_file: super::Edit = |answer| {
        if answer["versionCode"] == 20 {
            *answer = json!({ "id": 0, "fitness": 1, "unfitnessDesc": "维护中" });
        }
    };
    let (old_arm64, other_code, unavailable) = (ARM64, Abi::X86, Abi::Mips);
    for edit in [withheld, no_file] {
        for other in [old_arm64, other_code, unavailable] {
            for order in [[ARM32, other], [other, ARM32]] {
                let query = with_sdk(22, abis(&order));
                let (result, _) = resolve(three_builds().edited(edit), &query).await;
                let error = result.unwrap_err();
                assert!(
                    matches!(&error, Error::Unsupported(_)),
                    "{order:?}: {error:?}"
                );
                assert!(error.to_string().contains("doesn't explain"), "{error}");
            }
        }
    }
    for other in [other_code, unavailable] {
        for order in [[old_arm64, other], [other, old_arm64]] {
            let query = with_sdk(22, abis(&order));
            let (result, _) = resolve(three_builds(), &query).await;
            assert!(is_version_not_found(result, &query), "{order:?}");
        }
    }
    let both = [other_code, unavailable];
    let (result, _) = resolve(three_builds(), &abis(&both)).await;
    assert!(is_arch_not_available(result, &both));
}

#[tokio::test]
async fn failure_for_a_less_preferred_abi_is_an_error() {
    for status in [400, 429] {
        let stores = Stores::china(&[sample("1.0", 10, &[])]);
        let server = Server::start(move |_, request| {
            let is_x86 = |(name, value): (_, _)| name == "cpuArchitecture" && value == "x86";
            if target(request).query_pairs().any(is_x86) {
                Reply::new(status, "")
            } else {
                stores.answer(request)
            }
        })
        .await;
        let adapter = adapter(&server, "");

        adapter.resolve(&package(), &abis(&[ARM64])).await.unwrap();
        let result = adapter.resolve(&package(), &abis(&[ARM64, Abi::X86])).await;

        let is_expected = match status {
            429 => matches!(result, Err(Error::RateLimited { .. })),
            _ => matches!(
                result,
                Err(Error::Http {
                    status: Some(400),
                    ..
                })
            ),
        };
        assert!(is_expected, "{result:?}");
    }
}

#[tokio::test]
async fn older_build_does_not_replace_the_newest_one_silently() {
    const WITHHELD: &str = "the store withholds a build";
    const UNKNOWN_ABIS: &str = "a build with unknown ABIs";
    const NO_FILE: &str = "the store has no file for an ABI";
    let builds = [sample("2.0", 20, &[ARM64]), sample("1.0", 10, &[ARM32])];
    let [new, old] = builds.clone();
    let china = Stores::china(&builds);
    let withheld = china.clone().edited(|answer| {
        if answer["versionCode"] == 20 {
            answer["fitness"] = json!(1);
            answer["filterCode"] = json!(8);
        }
    });
    let without_ranges = Stores::china(&[new.without_ranges(), old]);
    let no_file: super::Edit = |answer| {
        if answer["versionCode"] == 20 {
            *answer = json!({ "id": 0 });
        }
    };
    let global = Stores::global(&builds, &["ID"]);
    for (stores, country, expected) in [
        (&withheld, "CN", Some(WITHHELD)),
        (&without_ranges, "CN", Some(UNKNOWN_ABIS)),
        (&china.clone().edited(no_file), "CN", Some(NO_FILE)),
        (&global.clone().edited(no_file), "ID", Some(NO_FILE)),
        (&china, "CN", None),
        (&global, "ID", None),
    ] {
        let query = |abis: &[Abi]| ResolveQuery {
            abis: abis.to_vec(),
            ..in_country(country)
        };
        let (log, _guards) = Log::start();
        let (result, _) = resolve(stores.clone(), &query(&[ARM64, ARM32])).await;
        assert_eq!(code(result), if expected.is_some() { 10 } else { 20 });
        let text = log.text();
        for message in [WITHHELD, UNKNOWN_ABIS, NO_FILE] {
            assert_eq!(text.contains(message), expected == Some(message), "{text}");
        }
        let names_it = text.contains("version_code=20") && text.contains("app_id=org.example.app");
        assert_eq!(names_it, expected.is_some(), "{text}");

        // Nobody asked about the newest one.
        let (log, _guards) = Log::start();
        let pinned = ResolveQuery {
            version: named("1.0").version,
            ..query(&[ARM64, ARM32])
        };
        assert_eq!(code(resolve(stores.clone(), &pinned).await.0), 10);
        assert!(!log.text().contains("version_code"), "{}", log.text());
    }
}

#[tokio::test]
async fn build_that_is_not_better_than_the_chosen_one_needs_no_warning() {
    let stores = Stores::china(&[sample("2.0", 20, &[ARM64]), sample("1.0", 10, &[ARM32])]);
    let edits: [super::Edit; 2] = [
        |answer| {
            if answer["versionCode"] == 10 {
                answer["fitness"] = json!(1);
            }
        },
        |answer| {
            if answer["versionCode"] == 10 {
                *answer = json!({ "id": 0 });
            }
        },
    ];
    for edit in edits {
        let (log, _guards) = Log::start();
        let (result, _) = resolve(stores.clone().edited(edit), &abis(&[ARM32, ARM64])).await;
        assert_eq!(code(result), 20);
        assert!(!log.text().contains("version_code"), "{}", log.text());
    }
}

#[tokio::test]
async fn known_reason_or_a_less_preferred_abi_needs_no_warning() {
    let builds = [
        sample("2.0", 20, &[ARM64]).min_sdk(30),
        sample("1.0", 10, &[ARM32]),
    ];
    let unexplained: super::Edit = |answer| {
        if answer["fitness"] == 1 {
            answer["filterCode"] = json!(8);
        }
    };
    let single = Stores::china(&[sample("1.0", 10, &[ARM64])]);
    for (stores, query) in [
        (Stores::china(&builds), with_sdk(29, abis(&[ARM64, ARM32]))),
        (Stores::china(&builds), abis(&[Abi::X86, ARM32])),
        // The store withholds the same version, but only from the other device.
        (single.edited(unexplained), abis(&[ARM64, Abi::X86])),
    ] {
        let (log, _guards) = Log::start();
        let (result, _) = resolve(stores, &query).await;
        assert_eq!(code(result), 10);
        assert!(!log.text().contains("version_code"), "{}", log.text());
    }
}

#[tokio::test]
async fn unknown_abis_count_more_than_a_known_reason() {
    let hidden = sample("1.0", 10, &[ARM64]).min_sdk(23).without_ranges();
    for other in [Abi::X86, ARM32] {
        for order in [[ARM64, other], [other, ARM64]] {
            let (result, _) = resolve(Stores::china(from_ref(&hidden)), &abis(&order)).await;
            let message = result.unwrap_err().to_string();
            assert!(message.contains("finding out the ABIs"), "{message}");
        }
    }
}

#[tokio::test]
async fn version_can_be_requested_in_china() {
    let store = Stores::china(&[
        sample("2.0", 20, &[ARM64]).min_sdk(30),
        sample("1.0", 10, &[ARM64]),
    ]);
    for query in [named("2.0"), coded(20)] {
        assert_eq!(code(resolve(store.clone(), &query).await.0), 20);
    }
    // The store finds another version only by its code.
    assert_eq!(code(resolve(store.clone(), &coded(10)).await.0), 10);
    for query in [named("1.0"), named("3.0"), named(""), coded(30), coded(0)] {
        let (result, _) = resolve(store.clone(), &query).await;
        assert!(is_version_not_found(result, &query), "{:?}", query.version);
    }

    for version in [named("2.0").version, coded(20).version] {
        let query = ResolveQuery {
            version: version.clone(),
            ..abis(&[Abi::X86])
        };
        let (result, _) = resolve(store.clone(), &query).await;
        assert!(is_arch_not_available(result, &[Abi::X86]), "{version:?}");

        let query = ResolveQuery {
            version: version.clone(),
            target_sdk: Some(29),
            ..abis(&[ARM64])
        };
        let (result, _) = resolve(store.clone(), &query).await;
        assert!(is_version_not_found(result, &query), "{version:?}");
    }
    let query = ResolveQuery {
        target_sdk: Some(29),
        ..named("1.0")
    };
    assert_eq!(code(resolve(store, &query).await.0), 10);
}

#[tokio::test]
async fn version_is_missing_only_if_the_store_says_so() {
    let edits: [super::Edit; 4] = [
        |answer| *answer = json!({ "id": 0, "fitness": 1, "unfitnessDesc": "维护中" }),
        |answer| *answer = json!({ "id": 0, "downloadCtl": 1 }),
        |answer| *answer = json!({ "id": 0, "fitness": 1, "filterCode": 9 }),
        |answer| *answer = json!({ "id": 0 }),
    ];
    let store = Stores::china(&[sample("2.0", 20, &[ARM64])]);
    for edit in edits {
        for query in [named("2.0"), coded(20), coded(10), named("1.0")] {
            let (result, _) = resolve(store.clone().edited(edit), &query).await;
            let error = result.unwrap_err();
            assert!(matches!(&error, Error::Unsupported(_)), "{error:?}");
            let message = error.to_string();
            assert!(
                message.contains("names no file for this query"),
                "{message}"
            );
        }
    }
    // It says that in Chinese even if it is asked in another language.
    let query = ResolveQuery {
        locale: Some("en".into()),
        ..coded(10)
    };
    let (result, _) = resolve(store.clone(), &query).await;
    assert!(is_version_not_found(result, &query));

    let missing = store.edited(|answer| {
        *answer = json!({ "id": 0, "fitness": 1, "unfitnessDesc": "到下载版本" });
    });
    // Even the newest version can be gone after the lookup. That has nothing to do with the ABI.
    for version in [named("2.0").version, coded(20).version] {
        let query = ResolveQuery {
            version,
            ..abis(&[ARM64])
        };
        let (result, _) = resolve(missing.clone(), &query).await;
        assert!(is_version_not_found(result, &query), "{:?}", query.version);
    }
    // The store wasn't asked for a version.
    for query in [ResolveQuery::default(), named("1.0")] {
        let (result, _) = resolve(missing.clone(), &query).await;
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }
}

#[tokio::test]
async fn version_must_be_the_offered_one_elsewhere() {
    let store = Stores::global(
        &[sample("2.0", 20, &[ARM64]), sample("1.0", 10, &[ARM32])],
        &["ID"],
    );
    let query = |version: &VersionQuery, abi| ResolveQuery {
        version: version.clone(),
        abis: vec![abi],
        ..in_country("ID")
    };
    let server = start(store).await;
    let adapter = adapter(&server, "");
    for (version, abi) in [
        (named("2.0").version, ARM64),
        (coded(20).version, ARM64),
        (named("1.0").version, ARM32),
        (coded(10).version, ARM32),
    ] {
        let query = query(&version, abi);
        adapter.resolve(&package(), &query).await.unwrap();
    }
    for version in [named("2.0").version, coded(20).version] {
        let result = adapter.resolve(&package(), &query(&version, ARM32)).await;
        assert!(is_arch_not_available(result, &[ARM32]), "{version:?}");
        // The store has nothing for the first one.
        let two = ResolveQuery {
            abis: vec![Abi::X86, ARM32],
            ..query(&version, ARM32)
        };
        let result = adapter.resolve(&package(), &two).await;
        assert!(is_arch_not_available(result, &two.abis), "{version:?}");

        // Now it could also be the API level, which the store doesn't say.
        let query = ResolveQuery {
            target_sdk: Some(30),
            ..query(&version, ARM32)
        };
        let result = adapter.resolve(&package(), &query).await;
        assert!(is_version_not_found(result, &query), "{version:?}");
    }
    for version in [named("1.0").version, coded(10).version, coded(30).version] {
        let query = query(&version, ARM64);
        let result = adapter.resolve(&package(), &query).await;
        assert!(is_version_not_found(result, &query), "{version:?}");
    }
    for request in server.requests() {
        assert!(!request.line.contains("targetVersionCode"));
    }
}

#[tokio::test]
async fn app_without_a_file_is_not_reported_as_missing() {
    let store = Stores::global(&[sample("1.0", 10, &[ARM64])], &["ID"]);
    for version in [VersionQuery::Latest, coded(10).version] {
        let query = ResolveQuery {
            version,
            abis: vec![Abi::X86],
            ..in_country("ID")
        };
        let (result, _) = resolve(store.clone(), &query).await;
        let message = result.unwrap_err().to_string();
        assert!(
            message.contains("names no file for this query"),
            "{message}"
        );
    }

    let store = Stores::china(&[sample("1.0", 10, &[ARM64])]).edited(|answer| {
        answer["id"] = json!(0);
    });
    let (result, _) = resolve(store, &ResolveQuery::default()).await;
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("names no file for this query"),
        "{message}"
    );
}

#[tokio::test]
async fn refusal_of_the_store_is_a_block() {
    let edits: [super::Edit; 3] = [
        // This is all that is wrong with it.
        |answer| answer["asscMsg"] = json!("接口刷量"),
        |answer| *answer = json!({ "id": 0, "downloadCtl": 3 }),
        |answer| *answer = json!({ "id": 0, "downloadCtl": 0, "asscMsg": "接口刷量" }),
    ];
    for edit in edits {
        let store = Stores::china(&[sample("1.0", 10, &[ARM64])]).edited(edit);
        let (result, paths) = resolve(store, &ResolveQuery::default()).await;
        assert!(matches!(result, Err(Error::BlockedByAntiBot)), "{result:?}");
        assert_eq!(paths, [LOOKUP, &download()]);
    }
}

#[tokio::test]
async fn language_is_passed_on() {
    let stores = Stores {
        china: vec![sample("cn", 1, &[ARM64])],
        ..Stores::global(&[sample("global", 2, &[ARM64])], &["ID"])
    };
    let server = start(stores).await;
    let adapter = adapter(&server, "");
    for (country, locale, expected) in [
        ("CN", None, "zh"),
        ("ID", None, "en"),
        ("CN", Some("en"), "en"),
        ("ID", Some("pt-BR"), "pt"),
        ("ID", Some("FIL_ph"), "fil"),
    ] {
        let query = ResolveQuery {
            locale: locale.map(Into::into),
            ..in_country(country)
        };
        adapter.resolve(&package(), &query).await.unwrap();
        let url = target(server.requests().last().unwrap());
        let (_, value) = url.query_pairs().find(|(name, _)| name == "la").unwrap();
        assert_eq!(value, expected);
    }
}

#[tokio::test]
async fn what_the_store_can_not_answer_needs_no_request() {
    let server = start(Stores::china(&[sample("1.0", 10, &[ARM64])])).await;
    let adapter = adapter(&server, "");
    let app_id = package();

    let all_variants = ResolveQuery {
        all_variants: true,
        ..ResolveQuery::default()
    };
    let result = adapter.resolve(&app_id, &all_variants).await;
    assert!(matches!(result, Err(Error::Unsupported(_))));
    let result = adapter
        .list_versions(&app_id, &ResolveQuery::default())
        .await;
    assert!(matches!(result, Err(Error::Unsupported(_))));

    for country in ["", "CHN", "C1", "é"] {
        let result = adapter.resolve(&app_id, &in_country(country)).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{country:?}");
    }
    for locale in ["", "e", "engl", "e1", "en-", "en&x=1", "en-verylongpart"] {
        let query = ResolveQuery {
            locale: Some(locale.into()),
            ..ResolveQuery::default()
        };
        let result = adapter.resolve(&app_id, &query).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{locale:?}");
    }
    assert_eq!(paths(&server), [""; 0]);

    assert_eq!(adapter.id(), "xiaomi-getapps");
    let capabilities = adapter.capabilities();
    assert_eq!(capabilities.max_trust_level, TrustLevel::OfficialStore);
    assert!(!capabilities.list_versions);
    assert!(capabilities.version_name && capabilities.version_code);
}
