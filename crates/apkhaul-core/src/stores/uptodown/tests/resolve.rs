use serde_json::json;

use super::{
    ARM32, ARM64, PACKAGE, Sample, Shop, X64, abis, all, apk, code, count, file_url, name, package,
    sdk, sha256, size, variants,
};
use crate::Error;
use crate::model::{Abi, ArtifactKind, ResolveQuery, TrustLevel, VersionQuery};
use crate::store::Store;

/// Two versions with a build for each ABI, like VLC.
fn split_by_abi() -> [Sample; 7] {
    [
        apk("1.0", 15, &[ARM32]),
        apk("1.0", 16, &[ARM64]),
        apk("1.0", 18, &[X64]),
        apk("2.0", 25, &[ARM32]),
        apk("2.0", 26, &[ARM64]),
        apk("2.0", 27, &[Abi::X86]),
        apk("2.0", 28, &[X64]),
    ]
}

/// A version whose builds have the same code, like Clash of Clans.
fn same_code() -> [Sample; 4] {
    [
        apk("2.0", 20, &[ARM64]),
        apk("2.0", 20, &[ARM32]),
        apk("2.0", 20, &[X64]),
        apk("1.0", 10, &[ARM64, ARM32]),
    ]
}

#[tokio::test]
async fn release_has_what_the_store_says() {
    let samples = [apk("1.0", 10, &[ARM64]), apk("2.0", 20, &[ARM64, ARM32])];
    let (server, adapter) = Shop::new(&samples).open().await;

    let release = adapter.resolve(&package(), &ResolveQuery::default()).await;

    let release = release.unwrap();
    assert_eq!(release.source, "uptodown");
    assert_eq!(release.source, adapter.id());
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("2.0"));
    assert_eq!(release.trust_level, TrustLevel::ThirdPartyUntrusted);
    assert_eq!(release.trust_level, adapter.capabilities().max_trust_level);
    let [variant] = &release.variants[..] else {
        panic!("{:?}", release.variants);
    };
    assert_eq!(variant.version_code, Some(20));
    assert_eq!(variant.abis, [ARM64, ARM32]);
    let [artifact] = &variant.artifacts[..] else {
        panic!("{:?}", variant.artifacts);
    };
    assert_eq!(artifact.kind, ArtifactKind::Apk);
    assert_eq!(artifact.name, None);
    assert_eq!(artifact.url.expose().as_str(), file_url(1));
    assert_eq!(artifact.size, Some(size(1) as u64));
    let checksums: Vec<_> = artifact.checksums.iter().map(ToString::to_string).collect();
    assert_eq!(checksums, [format!("sha256:{}", sha256(1))]);
    assert_eq!(count(&server, "downloadUrl"), 1);
}

#[tokio::test]
async fn xapk_is_recognized() {
    let sample = Sample {
        kind: "xapk",
        ..apk("1.0", 10, &[ARM64])
    };
    let release = Shop::new(&[sample]).resolve(&ResolveQuery::default()).await;
    let release = release.unwrap();
    assert_eq!(release.variants[0].artifacts[0].kind, ArtifactKind::Xapk);
}

#[tokio::test]
async fn version_is_found_by_name_and_code() {
    let cases = [
        (name("1.0", abis(&[])), vec![(18, vec![X64])]),
        (name("1.0", abis(&[ARM64])), vec![(16, vec![ARM64])]),
        (code(25, abis(&[])), vec![(25, vec![ARM32])]),
        (code(15, abis(&[ARM64, ARM32])), vec![(15, vec![ARM32])]),
    ];
    for (query, expected) in cases {
        let result = Shop::new(&split_by_abi()).resolve(&query).await;
        assert_eq!(variants(result), expected, "{query:?}");
    }
}

#[tokio::test]
async fn missing_version_is_an_error() {
    let requested = [
        name("1", abis(&[])),
        name("3.0", abis(&[ARM64])),
        code(17, abis(&[])),
        code(17, sdk(30, abis(&[ARM64]))),
    ];
    for query in requested {
        let result = Shop::new(&split_by_abi()).resolve(&query).await;
        assert!(
            matches!(
                &result,
                Err(Error::VersionNotFound { package, version })
                    if package.as_str() == PACKAGE && *version == query.version
            ),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn app_without_files_has_no_latest_version() {
    let result = Shop::new(&[]).resolve(&ResolveQuery::default()).await;
    assert!(
        matches!(
            result,
            Err(Error::VersionNotFound {
                version: VersionQuery::Latest,
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn first_abi_that_the_newest_version_supports_wins() {
    let cases: [(&[Abi], i64); 5] = [
        (&[], 28),
        (&[ARM32], 25),
        (&[ARM64, X64], 26),
        (&[Abi::Riscv64, ARM32, ARM64], 25),
        (&[ARM64, ARM64], 26),
    ];
    for (requested, expected) in cases {
        let result = Shop::new(&split_by_abi()).resolve(&abis(requested)).await;
        let codes: Vec<_> = variants(result).iter().map(|(code, _)| *code).collect();
        assert_eq!(codes, [expected], "{requested:?}");
    }
}

#[tokio::test]
async fn query_without_abis_accepts_every_one() {
    for abi in [
        ARM64,
        ARM32,
        Abi::Armeabi,
        X64,
        Abi::X86,
        Abi::Mips,
        Abi::Mips64,
        Abi::Riscv64,
    ] {
        let result = Shop::new(&[apk("1.0", 10, &[abi])])
            .resolve(&abis(&[]))
            .await;
        assert_eq!(variants(result), [(10, vec![abi])]);
    }
}

#[tokio::test]
async fn builds_with_the_same_code_are_told_apart() {
    for abi in [ARM64, ARM32, X64] {
        let result = Shop::new(&same_code()).resolve(&abis(&[abi])).await;
        assert_eq!(variants(result), [(20, vec![abi])]);
    }
    let both = [ARM32, ARM64];
    let result = Shop::new(&same_code()).resolve(&all(abis(&both))).await;
    assert_eq!(variants(result), [(20, vec![ARM32]), (20, vec![ARM64])]);
}

#[tokio::test]
async fn build_without_native_code_runs_on_every_abi() {
    let samples = [
        apk("1.0", 10, &[X64]),
        apk("2.0", 20, &[Abi::Universal]),
        apk("2.0", 21, &[ARM64]),
    ];
    for (requested, expected) in [
        (X64, vec![(20, vec![Abi::Universal])]),
        (Abi::Universal, vec![(20, vec![Abi::Universal])]),
        (ARM64, vec![(21, vec![ARM64])]),
    ] {
        let result = Shop::new(&samples).resolve(&abis(&[requested])).await;
        assert_eq!(variants(result), expected);
    }
}

#[tokio::test]
async fn older_version_is_found_for_a_dropped_abi() {
    let samples = [apk("1.0", 10, &[ARM32]), apk("2.0", 20, &[ARM64])];
    let result = Shop::new(&samples).resolve(&abis(&[ARM32])).await;
    assert_eq!(variants(result), [(10, vec![ARM32])]);
}

#[tokio::test]
async fn version_without_the_abi_isnt_missing() {
    let queries = [
        abis(&[Abi::Mips]),
        name("1.0", abis(&[Abi::Mips, Abi::X86])),
        code(16, abis(&[ARM32])),
        code(16, sdk(30, abis(&[ARM32]))),
    ];
    for query in queries {
        let result = Shop::new(&split_by_abi()).resolve(&query).await;
        assert!(
            matches!(
                &result,
                Err(Error::ArchNotAvailable { package, requested })
                    if package.as_str() == PACKAGE && *requested == query.abis
            ),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn version_without_a_known_abi_isnt_skipped() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        // The store lists it for the device, but doesn't tell why.
        apk("2.0", 20, &[ARM64]).edited(|entry| entry["abis"] = json!(["armv9"])),
    ];
    let result = Shop::new(&samples).resolve(&abis(&[ARM64])).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    // Nothing has to match here.
    let result = Shop::new(&samples).resolve(&abis(&[])).await;
    assert_eq!(variants(result), [(20, vec![])]);

    // A certain code is searched for until a build is known to fit.
    let same_code = [
        apk("2.0", 20, &[ARM64]).edited(|entry| entry["abis"] = json!([])),
        apk("2.0", 20, &[ARM32]),
    ];
    let query = code(20, abis(&[ARM64, ARM32]));
    let result = Shop::new(&same_code).resolve(&query).await;
    assert_eq!(variants(result), [(20, vec![ARM32])]);

    // Another build of the version is known to fit.
    let known = [samples.as_slice(), &[apk("2.0", 19, &[ARM64])]].concat();
    let result = Shop::new(&known).resolve(&abis(&[ARM64])).await;
    assert_eq!(variants(result), [(19, vec![ARM64])]);
}

#[tokio::test]
async fn api_level_restricts_the_versions() {
    let samples = [
        apk("1.0", 10, &[ARM64]).targets(22),
        apk("2.0", 20, &[ARM64]).needs(26),
        apk("3.0", 30, &[ARM64]).needs(35),
    ];
    for (level, expected) in [(23, 10), (30, 20), (34, 20), (35, 30)] {
        for query in [abis(&[]), abis(&[ARM64])] {
            let result = Shop::new(&samples).resolve(&sdk(level, query)).await;
            assert_eq!(variants(result), [(expected, vec![ARM64])], "{level}");
        }
    }
    // Without a level, neither the oldest nor the newest is hidden.
    for wanted in [10, 30] {
        let query = code(wanted, abis(&[]));
        let result = Shop::new(&samples).resolve(&query).await;
        assert_eq!(variants(result), [(wanted, vec![ARM64])]);
    }
    // The version exists, and so does the ABI.
    for (level, wanted) in [(34, 10), (30, 30)] {
        let query = sdk(level, code(wanted, abis(&[ARM64])));
        let result = Shop::new(&samples).resolve(&query).await;
        assert!(
            matches!(result, Err(Error::VersionNotFound { .. })),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn api_level_is_also_checked_here() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]).edited(|entry| entry["sdkVersion"] = json!(31)),
    ];
    let query = sdk(30, ResolveQuery::default());
    let result = Shop::new(&samples).resolve(&query).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    let query = sdk(31, ResolveQuery::default());
    let result = Shop::new(&samples).resolve(&query).await;
    assert_eq!(variants(result), [(20, vec![ARM64])]);
}

#[tokio::test]
async fn all_variants_are_those_of_one_version() {
    let samples = split_by_abi();
    let every = [
        (28, vec![X64]),
        (27, vec![Abi::X86]),
        (26, vec![ARM64]),
        (25, vec![ARM32]),
    ];
    let result = Shop::new(&samples).resolve(&all(abis(&[]))).await;
    assert_eq!(variants(result), every);

    let query = all(name("1.0", abis(&[ARM32, X64])));
    let result = Shop::new(&samples).resolve(&query).await;
    assert_eq!(variants(result), [(15, vec![ARM32]), (18, vec![X64])]);

    let result = Shop::new(&same_code()).resolve(&all(abis(&[]))).await;
    let mut found = variants(result);
    found.sort();
    assert_eq!(
        found,
        [(20, vec![ARM64]), (20, vec![ARM32]), (20, vec![X64])]
    );
}

#[tokio::test]
async fn number_of_variants_is_limited() {
    let samples = |count| -> Vec<_> { (0..count).map(|code| apk("1.0", code, &[ARM64])).collect() };
    let query = all(ResolveQuery::default());

    let result = Shop::new(&samples(48)).resolve(&query).await;
    assert_eq!(variants(result).len(), 48);

    let (server, adapter) = Shop::new(&samples(49)).open().await;
    let result = adapter.resolve(&package(), &query).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert_eq!(count(&server, "downloadUrl"), 0);
}

#[tokio::test]
async fn best_build_takes_few_requests() {
    let (server, adapter) = Shop::new(&split_by_abi()).open().await;
    let result = adapter.resolve(&package(), &sdk(33, abis(&[ARM64]))).await;
    assert_eq!(variants(result), [(26, vec![ARM64])]);
    let lines: Vec<_> = server.requests().into_iter().map(|it| it.line).collect();
    // A token, the app, its description, the list, a device for it, the list again, and the URL
    assert_eq!(lines.len(), 7, "{lines:?}");
    assert_eq!(count(&server, "page%5Blimit%5D=500&"), 2, "{lines:?}");
}

#[tokio::test]
async fn unknown_package_is_not_found() {
    let (server, adapter) = Shop::new(&split_by_abi()).open().await;
    let query = ResolveQuery::default();
    // The store finds the second one, but for Android it's another package.
    for unknown in ["org.example.other", "org.example.App"] {
        let unknown = unknown.parse().unwrap();
        let result = adapter.resolve(&unknown, &query).await;
        assert!(
            matches!(&result, Err(Error::NotFound(package)) if *package == unknown),
            "{result:?}"
        );
        let result = adapter.list_versions(&unknown, &query).await;
        assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
    }
    assert_eq!(count(&server, "versions"), 0);
}

#[tokio::test]
async fn app_that_isnt_offered_is_refused_before_a_file_is_requested() {
    let price = |name: &str| json!({ "distributionModelName": name });
    let refused = [
        ("downloadStatus", json!("ExternalDownload")),
        ("downloadStatus", json!("Discontinued")),
        ("downloadStatus", json!("PreRegister")),
        ("downloadStatus", json!("ReadingMode")),
        ("distributionDetail", price("Paid")),
        ("distributionDetail", price("Kostenlos")),
    ];
    for (field, value) in refused {
        let shop = Shop::new(&split_by_abi()).with(field, value.clone());
        let (server, adapter) = shop.open().await;
        let result = adapter.resolve(&package(), &ResolveQuery::default()).await;
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{value}: {result:?}"
        );
        assert_eq!(count(&server, "/versions"), 0);
        assert_eq!(count(&server, "downloadUrl"), 0);
    }
    for free in ["Free", "Freemium", "Demo", "Trial"] {
        let shop = Shop::new(&split_by_abi()).with("distributionDetail", price(free));
        let result = shop.resolve(&ResolveQuery::default()).await;
        assert_eq!(variants(result), [(28, vec![X64])]);
    }
}

#[tokio::test]
async fn app_for_other_countries_is_an_error_of_its_own() {
    let status = json!("AppNotAvailableInThisCountry");
    let shop = Shop::new(&split_by_abi()).with("downloadStatus", status);
    let result = shop.resolve(&ResolveQuery::default()).await;
    assert!(
        matches!(
            &result,
            Err(Error::RegionNotAvailable { package, region: None }) if package.as_str() == PACKAGE
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn country_cant_be_chosen() {
    let (server, adapter) = Shop::new(&split_by_abi()).open().await;
    let query = ResolveQuery {
        region: Some("US".into()),
        ..ResolveQuery::default()
    };
    let result = adapter.resolve(&package(), &query).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    let result = adapter.list_versions(&package(), &query).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn locale_selects_the_language() {
    let locale = |locale: &str| ResolveQuery {
        locale: Some(locale.into()),
        ..ResolveQuery::default()
    };
    for (requested, language) in [("pt-BR", "pt"), ("DE", "de"), ("zh_Hans_CN", "zh")] {
        let (server, adapter) = Shop::new(&split_by_abi()).open().await;
        let result = adapter.resolve(&package(), &locale(requested)).await;
        assert_eq!(variants(result), [(28, vec![X64])]);
        let language = format!("lang={language}");
        for part in ["byPackagename", "/versions?", "downloadUrl?"] {
            let requests = server.requests();
            let request = requests.iter().find(|it| it.line.contains(part)).unwrap();
            assert!(request.line.ends_with(&language), "{}", request.line);
        }
        // The price must stay readable.
        assert_eq!(count(&server, "/device/0?lang=en"), 1);
    }
    let (server, adapter) = Shop::new(&split_by_abi()).open().await;
    for invalid in [
        "",
        "e",
        "engl",
        "e1",
        "en-",
        "en-a-b-c-d",
        "en-US&x=1",
        "en US",
        "дe",
    ] {
        let result = adapter.resolve(&package(), &locale(invalid)).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
    assert!(server.requests().is_empty());
}
