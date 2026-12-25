use super::{Sample, abis, apk, inspected, package, sha1, store, version_name};
use crate::model::{Abi, ArtifactKind, ResolveQuery, ResolvedRelease, TrustLevel, VersionQuery};
use crate::store::Store;
use crate::tests::server::Reply;
use crate::tests::zip::Zip;
use crate::{Error, Result};

const ARM64: Abi = Abi::Arm64V8a;
const ARM32: Abi = Abi::ArmeabiV7a;
const X64: Abi = Abi::X86_64;

/// Resolves a query and returns which files were looked into too.
async fn resolve(
    samples: &[Sample],
    query: &ResolveQuery,
) -> (Result<ResolvedRelease>, Vec<usize>) {
    let (server, adapter) = store(samples).await;
    let result = adapter.resolve(&package(), query).await;
    (result, inspected(&server))
}

fn all(query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        all_variants: true,
        ..query
    }
}

fn pinned(name: &str, query: ResolveQuery) -> ResolveQuery {
    ResolveQuery {
        version: version_name(name),
        ..query
    }
}

/// Codes and ABIs of the variants.
fn variants(result: Result<ResolvedRelease>) -> Vec<(i64, Vec<Abi>)> {
    let variants = result.unwrap().variants.into_iter();
    variants
        .map(|variant| (variant.version_code.unwrap(), variant.abis))
        .collect()
}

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

#[tokio::test]
async fn release_has_what_the_store_says() {
    let samples = [apk("1.0", 10, &[]), apk("2.0", 20, &[ARM64])];
    let (server, adapter) = store(&samples).await;

    let release = adapter.resolve(&package(), &ResolveQuery::default()).await;

    let release = release.unwrap();
    assert_eq!(release.source, "apkpure");
    assert_eq!(release.source, adapter.id());
    assert_eq!(release.package_id, package());
    assert_eq!(release.version_name.as_deref(), Some("2.0"));
    assert_eq!(release.trust_level, TrustLevel::ThirdPartyUntrusted);
    assert_eq!(release.trust_level, adapter.capabilities().max_trust_level);
    let [variant] = &release.variants[..] else {
        panic!("{:?}", release.variants);
    };
    assert_eq!(variant.version_code, Some(20));
    // Nobody asked for them, so they weren't looked up.
    assert_eq!(variant.abis, []);
    assert!(inspected(&server).is_empty());
    let [artifact] = &variant.artifacts[..] else {
        panic!("{:?}", variant.artifacts);
    };
    assert_eq!(artifact.kind, ArtifactKind::Apk);
    assert_eq!(artifact.name, None);
    assert_eq!(artifact.url.expose().path(), "/files/1");
    assert_eq!(artifact.size, Some(samples[1].content.len() as u64));
    let checksum = format!("sha1:{}", sha1(1)).parse().unwrap();
    assert_eq!(artifact.checksums, [checksum]);
}

#[tokio::test]
async fn any_abi_prefers_arm_but_not_an_older_version() {
    let samples = split_by_abi();
    let query = ResolveQuery::default();
    let (result, _) = resolve(&samples, &query).await;
    assert_eq!(variants(result), [(26, vec![])]);

    let (result, files) = resolve(&samples, &all(query.clone())).await;
    let codes: Vec<_> = variants(result).into_iter().map(|(code, _)| code).collect();
    assert_eq!(codes, [26, 25, 28, 27]);
    assert!(files.is_empty());

    let only_for_x86 = [apk("1.0", 10, &[ARM64]), apk("2.0", 20, &[Abi::X86])];
    let (result, _) = resolve(&only_for_x86, &query).await;
    assert_eq!(variants(result), [(20, vec![])]);
}

#[tokio::test]
async fn pinned_version_is_found() {
    let samples = split_by_abi();
    let (result, _) = resolve(&samples, &pinned("1.0", ResolveQuery::default())).await;
    assert_eq!(
        result.as_ref().unwrap().version_name.as_deref(),
        Some("1.0")
    );
    assert_eq!(variants(result), [(16, vec![])]);

    let query = ResolveQuery {
        version: VersionQuery::VersionCode(18),
        ..ResolveQuery::default()
    };
    let (result, _) = resolve(&samples, &query).await;
    assert_eq!(variants(result), [(18, vec![])]);

    for version in [version_name("1"), VersionQuery::VersionCode(1)] {
        let query = ResolveQuery {
            version: version.clone(),
            ..ResolveQuery::default()
        };
        let (result, _) = resolve(&samples, &query).await;
        assert!(
            matches!(&result, Err(Error::VersionNotFound { version: missing, .. })
                if *missing == version),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn version_is_all_builds_with_its_name() {
    // The first digit stands for the ABI, so that the versions are mixed.
    let samples = [
        apk("2.0", 1002, &[ARM32]),
        apk("1.0", 2001, &[ARM64]),
        apk("2.0", 2002, &[ARM64]),
        apk("1.0", 1001, &[ARM32]),
    ];
    let (result, _) = resolve(&samples, &all(abis(&[ARM64, ARM32]))).await;
    assert_eq!(variants(result), [(2002, vec![ARM64]), (1002, vec![ARM32])]);

    let (result, _) = resolve(&samples, &pinned("1.0", all(ResolveQuery::default()))).await;
    assert_eq!(variants(result), [(2001, vec![]), (1001, vec![])]);

    // Versions without a name aren't the same one.
    let unnamed = [apk("", 1, &[]), apk("", 2, &[])];
    let (result, _) = resolve(&unnamed, &all(ResolveQuery::default())).await;
    assert_eq!(result.as_ref().unwrap().version_name, None);
    assert_eq!(variants(result), [(2, vec![])]);
}

#[tokio::test]
async fn first_requested_abi_wins() {
    let samples = split_by_abi();
    for (requested, code, files) in [
        (vec![ARM64], 26, vec![4]),
        (vec![ARM64, ARM32], 26, vec![4]),
        // The more preferred ABI is looked for first, although the other build is newer.
        (vec![ARM32, ARM64], 25, vec![3]),
        (vec![Abi::X86, ARM64], 27, vec![5]),
        (vec![X64, ARM64], 28, vec![6]),
    ] {
        let (result, inspected) = resolve(&samples, &abis(&requested)).await;
        assert_eq!(variants(result), [(code, vec![requested[0]])]);
        assert_eq!(inspected, files, "{requested:?}");
    }

    let (result, inspected) = resolve(&samples, &abis(&[Abi::Mips, ARM64])).await;
    assert_eq!(variants(result), [(26, vec![ARM64])]);
    assert_eq!(inspected, [4]);

    // Neither of these changes how many files it takes.
    let same_abi = [25, 26, 27].map(|code| apk("2.0", code, &[ARM64]));
    for requested in [
        [Abi::X86, Abi::X86, ARM64],
        [Abi::X86, Abi::Universal, ARM64],
    ] {
        let (result, inspected) = resolve(&same_abi, &abis(&requested)).await;
        assert_eq!(variants(result), [(27, vec![ARM64])]);
        assert_eq!(inspected, [2], "{requested:?}");
    }

    // The store offers both for the first ABI, but only a look into the files shows which one has it.
    let same_code = [apk("1.0", 1, &[ARM32]), apk("1.0", 1, &[ARM64, ARM32])];
    let (result, inspected) = resolve(&same_code, &abis(&[ARM64, ARM32])).await;
    assert_eq!(variants(result), [(1, vec![ARM64, ARM32])]);
    assert_eq!(inspected, [0, 1]);

    let (result, _) = resolve(&same_code[..1], &abis(&[ARM64, ARM32])).await;
    assert_eq!(variants(result), [(1, vec![ARM32])]);
}

#[tokio::test]
async fn older_version_is_used_only_if_the_newer_ones_lack_the_abi() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]),
        apk("3.0", 30, &[ARM32]),
        apk("4.0", 40, &[Abi::X86]),
    ];
    let (result, files) = resolve(&samples, &abis(&[ARM64])).await;
    assert_eq!(
        result.as_ref().unwrap().version_name.as_deref(),
        Some("2.0")
    );
    assert_eq!(variants(result), [(20, vec![ARM64])]);
    assert_eq!(files, [2, 1]);

    // Any requested ABI is better than an older version.
    let (result, _) = resolve(&samples, &abis(&[ARM64, ARM32])).await;
    assert_eq!(variants(result), [(30, vec![ARM32])]);

    // The store offers 3.0 for the ABI, but not 4.0.
    for version in ["3.0", "4.0"] {
        let query = pinned(version, abis(&[ARM64]));
        let (result, _) = resolve(&samples, &query).await;
        assert!(
            matches!(&result, Err(Error::ArchNotAvailable { requested, .. })
                if *requested == [ARM64]),
            "{version}: {result:?}"
        );
    }
}

#[tokio::test]
async fn all_variants_are_those_of_one_version_that_match() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM32]),
        apk("2.0", 20, &[ARM64, ARM32]),
        apk("2.0", 20, &[]),
        apk("2.0", 21, &[ARM64]),
        apk("2.0", 22, &[X64]),
    ];
    let (result, files) = resolve(&samples, &all(abis(&[ARM64]))).await;
    assert_eq!(
        variants(result),
        [
            (21, vec![ARM64]),
            (20, vec![ARM64, ARM32]),
            (20, vec![Abi::Universal]),
        ]
    );
    assert_eq!(files, [4, 1, 2, 3]);

    // The build for both ABIs is in both lists.
    let (result, files) = resolve(&samples, &all(abis(&[ARM32, ARM64, ARM32]))).await;
    assert_eq!(
        variants(result),
        [
            (20, vec![ARM32]),
            (20, vec![ARM64, ARM32]),
            (20, vec![Abi::Universal]),
            (21, vec![ARM64]),
        ]
    );
    assert_eq!(files, [1, 2, 3, 4]);

    let (result, _) = resolve(&samples, &pinned("1.0", all(abis(&[ARM64])))).await;
    assert_eq!(variants(result), [(10, vec![ARM64])]);
}

#[tokio::test]
async fn build_without_native_code_matches_every_abi() {
    // It fits the first ABI, so it is better than the newer one.
    let samples = [apk("1.0", 10, &[]), apk("1.0", 11, &[ARM64])];
    let (result, _) = resolve(&samples, &abis(&[Abi::Universal, ARM64])).await;
    assert_eq!(variants(result), [(10, vec![Abi::Universal])]);

    let samples = [apk("1.0", 10, &[]), apk("2.0", 20, &[ARM64])];
    for requested in [Abi::X86, Abi::Mips, Abi::Riscv64, Abi::Universal] {
        let (result, _) = resolve(&samples, &abis(&[requested])).await;
        assert_eq!(
            variants(result),
            [(10, vec![Abi::Universal])],
            "{requested}"
        );
    }

    for requested in [Abi::Riscv64, Abi::Universal] {
        let (result, _) = resolve(&samples[1..], &abis(&[requested])).await;
        assert!(
            matches!(result, Err(Error::ArchNotAvailable { .. })),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn abis_of_an_xapk_are_found() {
    let base = |abi: &str| {
        let apk = Zip::new().stored("AndroidManifest.xml", "");
        apk.stored(format!("lib/{abi}/libapp.so"), "").build()
    };
    let splits = Zip::new()
        .stored("org.example.app.apk", "not read")
        .stored("config.arm64_v8a.apk", "not read");
    let nested = Zip::new().stored("org.example.app.apk", base("armeabi-v7a"));
    // What the store lists for the ABIs comes from `apk`.
    let samples = [
        apk("1.0", 10, &[ARM64]).xapk(&splits),
        apk("2.0", 20, &[ARM32]).xapk(&nested),
    ];

    let (result, files) = resolve(&samples, &abis(&[ARM64])).await;
    let kind = result.as_ref().unwrap().variants[0].artifacts[0].kind;
    assert_eq!(kind, ArtifactKind::Xapk);
    assert_eq!(variants(result), [(10, vec![ARM64])]);
    assert_eq!(files.first(), Some(&1));
    assert_eq!(files.last(), Some(&0));

    let (result, _) = resolve(&samples, &abis(&[ARM32])).await;
    assert_eq!(variants(result), [(20, vec![ARM32])]);
}

#[tokio::test]
async fn selection_of_the_store_counts_if_the_server_has_no_ranges() {
    let samples = split_by_abi().map(Sample::without_ranges);
    for (requested, code) in [
        (vec![ARM64], 26),
        (vec![ARM32, ARM64], 25),
        (vec![Abi::Riscv64, X64], 28),
        // The list for the unknown ABI has this build too.
        (vec![Abi::Riscv64, ARM64], 26),
    ] {
        let (result, _) = resolve(&samples, &abis(&requested)).await;
        // The ABIs aren't known, so they aren't claimed.
        assert_eq!(variants(result), [(code, vec![])], "{requested:?}");
    }

    let (result, files) = resolve(&samples, &all(abis(&[ARM64]))).await;
    assert_eq!(variants(result), [(26, vec![]), (25, vec![])]);
    assert_eq!(files, [4, 3]);
}

#[tokio::test]
async fn verified_build_is_better_than_an_unverified_one() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]),
        apk("2.0", 21, &[ARM64]).without_ranges(),
    ];
    let (result, _) = resolve(&samples, &abis(&[ARM64])).await;
    assert_eq!(variants(result), [(20, vec![ARM64])]);

    let (result, _) = resolve(&samples, &all(abis(&[ARM64]))).await;
    assert_eq!(variants(result), [(20, vec![ARM64]), (21, vec![])]);

    // But an older version isn't.
    let samples = [samples[0].clone(), samples[2].clone()];
    let (result, _) = resolve(&samples, &abis(&[ARM64])).await;
    assert_eq!(variants(result), [(21, vec![])]);
}

#[tokio::test]
async fn unverified_build_does_not_count_without_a_selection_of_the_store() {
    let hidden = apk("2.0", 20, &[ARM64]).without_ranges();
    let unknown = Zip::new()
        .stored("AndroidManifest.xml", "")
        .stored("lib/loongarch64/libapp.so", "");
    let unknown = Sample {
        content: unknown.build(),
        ..apk("2.0", 20, &[ARM64])
    };
    for (newest, requested) in [
        (&hidden, Abi::Riscv64),
        (&hidden, Abi::Universal),
        (&unknown, ARM64),
    ] {
        let query = abis(&[requested]);
        let (result, _) = resolve(std::slice::from_ref(newest), &query).await;
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");

        let samples = [apk("1.0", 10, &[]), newest.clone()];
        let (result, _) = resolve(&samples, &query).await;
        assert_eq!(variants(result), [(10, vec![Abi::Universal])]);
    }
}

#[tokio::test]
async fn number_of_inspected_files_is_limited() {
    let mut samples = vec![apk("1.0", 1, &[ARM64])];
    samples.extend((2..=48).map(|code| apk("2.0", code, &[ARM32])));
    let (result, files) = resolve(&samples, &abis(&[ARM64])).await;
    assert_eq!(variants(result), [(1, vec![ARM64])]);
    assert_eq!(files.len(), 48);

    samples.push(apk("2.0", 49, &[ARM32]));
    let (result, files) = resolve(&samples, &abis(&[ARM64])).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert_eq!(files.len(), 48);
}

#[tokio::test]
async fn failure_to_look_into_a_file_is_an_error() {
    let old = apk("1.0", 10, &[ARM64]);
    let new = apk("2.0", 20, &[ARM64]);
    let challenge = Reply::new(403, "<html>").with("cf-mitigated", "challenge");
    for (reply, kind) in [
        (Reply::new(404, ""), "http"),
        (challenge, "blocked_by_anti_bot"),
        (Reply::new(429, "").with("retry-after", 0), "rate_limited"),
        (
            Reply::new(206, "<html>").with("content-range", "bytes 0-5/6"),
            "parse",
        ),
    ] {
        let samples = [old.clone(), new.clone().replies(reply)];
        let (result, _) = resolve(&samples, &abis(&[ARM64])).await;
        assert_eq!(result.unwrap_err().kind(), kind);
    }
}

#[tokio::test]
async fn malformed_file_is_an_error_only_if_it_is_needed() {
    let broken = |name, code| apk(name, code, &[ARM64]).edited(|file| file.without(3));
    for query in [ResolveQuery::default(), abis(&[ARM64])] {
        let samples = [broken("1.0", 10), apk("2.0", 20, &[ARM64])];
        let (result, _) = resolve(&samples, &query).await;
        assert_eq!(variants(result)[0].0, 20);

        let samples = [apk("1.0", 10, &[ARM64]), broken("2.0", 20)];
        for query in [query.clone(), all(query.clone())] {
            let (result, _) = resolve(&samples, &query).await;
            assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
        }
    }
}

#[tokio::test]
async fn error_tells_why_nothing_matches() {
    let samples = [
        apk("1.0", 10, &[ARM64]),
        apk("2.0", 20, &[ARM64]).min_sdk(30),
    ];
    let old_device = |query| ResolveQuery {
        target_sdk: Some(29),
        ..query
    };
    let ancient_device = |query| ResolveQuery {
        target_sdk: Some(10),
        ..query
    };
    let any = ResolveQuery::default();
    let (result, _) = resolve(&samples, &old_device(any.clone())).await;
    assert_eq!(variants(result), [(10, vec![])]);

    for (query, kind) in [
        (ancient_device(any.clone()), "version_not_found"),
        (ancient_device(abis(&[ARM64])), "version_not_found"),
        (ancient_device(abis(&[X64])), "arch_not_available"),
        (abis(&[X64]), "arch_not_available"),
        (old_device(pinned("2.0", any.clone())), "version_not_found"),
        (
            old_device(pinned("2.0", abis(&[ARM64]))),
            "version_not_found",
        ),
        (
            old_device(pinned("2.0", abis(&[X64]))),
            "arch_not_available",
        ),
        (pinned("3.0", abis(&[ARM64])), "version_not_found"),
        (pinned("3.0", abis(&[X64])), "version_not_found"),
    ] {
        let (result, _) = resolve(&samples, &query).await;
        assert_eq!(result.unwrap_err().kind(), kind, "{query:?}");
        let (result, _) = resolve(&[], &query).await;
        assert_eq!(result.unwrap_err().kind(), "not_found", "{query:?}");
    }
}
