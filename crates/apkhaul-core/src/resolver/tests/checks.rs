//! What a downloaded release has to be.

use super::{Setup, release, request, variant};
use crate::archive::{PackageInfo, inspect};
use crate::model::{Abi, ArtifactKind, DownloadArtifact, ReleaseVariant, VersionQuery};
use crate::resolver::{Cause, Outcome, PackageRequest, SignatureCoverage, SignerPin};
use crate::tests::apk::{
    Apk, P256, PROOF_OF_ROTATION, RSA, SchemeSigner, V2, V3, Value, proof_of_rotation,
};
use crate::tests::log::Log;
use crate::tests::zip::Zip;

const OTHER: &str = "org.example.other";

fn named(name: &str) -> PackageRequest {
    let mut request = request();
    request.query.version = VersionQuery::VersionName(name.into());
    request
}

fn for_abi(abi: Abi) -> PackageRequest {
    let mut request = request();
    request.query.abis = vec![abi];
    request
}

fn signed_by_other(apk: Apk) -> Apk {
    let signatures = vec![(V2, vec![SchemeSigner::v2(&RSA, 0x0103)])];
    Apk { signatures, ..apk }
}

/// Signed with a key that replaced the one of `signed_by_other`.
fn rotated(apk: Apk) -> Apk {
    let proof = proof_of_rotation(&[(&RSA, 0x0103), (&P256, 0x0201)]);
    let signer = SchemeSigner::v3(&P256, 0x0201).with_attribute(PROOF_OF_ROTATION, proof);
    let signatures = vec![(V3, vec![signer])];
    Apk { signatures, ..apk }
}

/// Offers a variant in a store before one with the right file, which has to deliver. Returns kind and
/// message of the error, after checking that nothing of the first store is left.
async fn passed_over(
    request: &PackageRequest,
    outcome: Outcome,
    describe: impl FnOnce(&Setup) -> ReleaseVariant,
) -> (&'static str, String) {
    let mut setup = Setup::new().await;
    let wrong = describe(&setup);
    setup.offer_release(release("wrong", vec![wrong]));
    let right = Apk {
        abis: &["arm64-v8a"],
        ..Apk::default()
    };
    let right = setup.base("right.apk", &right);
    setup.offer("right", vec![right]);

    let report = setup.download(request).await.unwrap();

    assert_eq!(report.source, "right");
    assert_eq!(setup.tree(), ["right/right.apk"]);
    let passed_over = &report.passed_over[0];
    assert_eq!(passed_over.outcome, outcome, "{passed_over:?}");
    (passed_over.error.kind(), passed_over.error.to_string())
}

/// The release has these files and is refused.
async fn refused(
    request: &PackageRequest,
    files: impl FnOnce(&Setup) -> Vec<DownloadArtifact>,
) -> (&'static str, String) {
    let describe = |setup: &Setup| variant(files(setup));
    passed_over(request, Outcome::Rejected, describe).await
}

#[tokio::test]
async fn package_must_be_the_requested_one() {
    let other = Apk {
        package: OTHER,
        ..Apk::default()
    };
    let xapk = Zip::new().stored("base.apk", other.build()).build();

    let result = refused(&request(), |setup| vec![setup.base("a.apk", &other)]).await;
    assert_eq!(result.0, "package_mismatch");
    assert!(result.1.contains(OTHER), "{result:?}");

    let file = |setup: &Setup| vec![setup.file(ArtifactKind::Xapk, "a.xapk", xapk)];
    let result = refused(&request(), file).await;
    assert_eq!(result.0, "package_mismatch");
}

#[tokio::test]
async fn version_code_must_be_the_one_that_the_store_named() {
    let other = Apk {
        version_code: 8,
        ..Apk::default()
    };

    let (kind, message) = refused(&request(), |setup| vec![setup.base("a.apk", &other)]).await;

    assert_eq!(kind, "package_mismatch");
    assert!(message.contains("is 8, but the store named 7"), "{message}");
}

#[tokio::test]
async fn version_code_must_be_the_requested_one() {
    let mut request = request();
    request.query.version = VersionQuery::VersionCode(7);
    let without_code = |setup: &Setup| {
        let other = Apk {
            version_code: 8,
            ..Apk::default()
        };
        ReleaseVariant {
            version_code: None,
            ..variant(vec![setup.base("a.apk", &other)])
        }
    };

    let (kind, message) = passed_over(&request, Outcome::Rejected, without_code).await;

    assert_eq!(kind, "package_mismatch");
    assert!(message.contains("is 8, but 7 was requested"), "{message}");
}

/// Downloads an APK with this `versionName` that the store calls `by_store`, for a query for `1.2`.
async fn download_named(
    in_package: Option<Value<'static>>,
    by_store: Option<&str>,
    version_code: Option<i64>,
) -> (bool, String) {
    let mut setup = Setup::new().await;
    let apk = Apk {
        version_name: in_package,
        ..Apk::default()
    };
    let variant = ReleaseVariant {
        version_code,
        ..variant(vec![setup.base("app.apk", &apk)])
    };
    let mut release = release("store", vec![variant]);
    release.version_name = by_store.map(str::to_owned);
    setup.offer_release(release);
    let (log, _guard) = Log::start();
    let result = setup.download(&named("1.2")).await;
    if let Err(failure) = &result {
        assert!(matches!(failure.cause, Cause::Rejected), "{failure:?}");
        assert!(setup.tree().is_empty());
    }
    (result.is_ok(), log.text())
}

#[tokio::test]
async fn requested_version_name_must_match_something() {
    let text = |name| Some(Value::Text(name));
    let resource = Some(Value::Reference(0x7f01_0000));
    let code = Some(7);
    for (in_package, by_store, version_code, is_accepted) in [
        (text("1.2"), Some("1.2"), code, true),
        // Nobody knows better than the package.
        (text("1.2"), Some("1.2 (new)"), code, true),
        (text("1.2"), None, None, true),
        // The name is only in the resources.
        (resource, Some("1.2"), None, true),
        (None, Some("1.2"), None, true),
        (resource, None, code, false),
        (resource, Some("1.3"), code, false),
        // The store shortens the name.
        (text("1.2-beta"), Some("1.2"), code, true),
        (text("1.2-beta"), Some("1.2"), None, false),
        (text("1.3"), Some("1.3"), code, false),
        (text("1.3"), None, code, false),
    ] {
        let (accepted, _) = download_named(in_package, by_store, version_code).await;
        assert_eq!(
            accepted, is_accepted,
            "{in_package:?} {by_store:?} {version_code:?}"
        );
    }
}

#[tokio::test]
async fn other_version_name_than_that_of_the_store_is_logged() {
    let (_, log) = download_named(Some(Value::Text("1.2-beta")), Some("1.2"), Some(7)).await;
    assert!(log.contains("WARN") && log.contains("1.2-beta"), "{log}");

    // Here, there is only the word of the store.
    for name in [None, Some(Value::Reference(0x7f01_0000))] {
        let (_, log) = download_named(name, Some("1.2"), Some(7)).await;
        assert!(
            log.contains("WARN") && log.contains("only the store"),
            "{log}"
        );
    }

    let (_, log) = download_named(Some(Value::Text("1.2")), Some("1.2"), Some(7)).await;
    assert!(!log.contains("WARN"), "{log}");
}

#[tokio::test]
async fn name_does_not_matter_if_the_latest_version_is_requested() {
    let mut setup = Setup::new().await;
    let apk = Apk {
        version_name: Some(Value::Text("1.2-beta")),
        ..Apk::default()
    };
    let file = setup.base("app.apk", &apk);
    setup.offer("store", vec![file]);

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.version_name.as_deref(), Some("1.2"));
    let name = &report.variants[0].package.version_name;
    assert_eq!(name.as_deref(), Some("1.2-beta"));
}

#[tokio::test]
async fn apks_must_belong_together() {
    let base = Apk::default();
    let split = Apk::split("config.en");
    let other_package = Apk {
        package: OTHER,
        ..split.clone()
    };
    let other_version = Apk {
        version_code: 8,
        ..split.clone()
    };
    for (what, second, kind) in [
        ("package", &other_package, ArtifactKind::SplitApk),
        ("version", &other_version, ArtifactKind::SplitApk),
        ("two base APKs", &base, ArtifactKind::Apk),
        ("base APK as a split", &base, ArtifactKind::SplitApk),
        ("split as a base APK", &split, ArtifactKind::Apk),
    ] {
        let files = |setup: &Setup| {
            let second = setup.file(kind, "b.apk", second.build());
            vec![setup.base("a.apk", &base), second]
        };
        let result = refused(&request(), files).await;
        assert_eq!(result.0, "package_mismatch", "{what}: {result:?}");
    }

    let other_signer = signed_by_other(split.clone());
    let files = |setup: &Setup| {
        vec![
            setup.base("a.apk", &base),
            setup.split("b.apk", &other_signer),
        ]
    };
    let result = refused(&request(), files).await;
    assert_eq!(result.0, "signature_mismatch", "{result:?}");
}

#[tokio::test]
async fn there_must_be_a_base_apk() {
    let split = Apk::split("config.en");
    let result = refused(&request(), |setup| vec![setup.split("a.apk", &split)]).await;
    assert_eq!(result.0, "package_mismatch");

    let result = refused(&request(), |setup| vec![setup.base("a.apk", &split)]).await;
    assert_eq!(result.0, "package_mismatch");

    let obb = |setup: &Setup| vec![setup.file(ArtifactKind::Obb, "a.obb", "obb")];
    assert_eq!(refused(&request(), obb).await.0, "package_mismatch");
}

#[tokio::test]
async fn roles_of_the_base_apk_and_a_split_must_not_be_swapped() {
    let files = |setup: &Setup| {
        vec![
            setup.split("base.apk", &Apk::default()),
            setup.base("split.apk", &Apk::split("config.en")),
        ]
    };

    let (kind, message) = refused(&request(), files).await;

    assert_eq!(kind, "package_mismatch");
    assert!(message.contains("split APK for the base APK"), "{message}");
}

#[tokio::test]
async fn native_code_must_fit() {
    let request = for_abi(Abi::Arm64V8a);
    let x86 = Apk {
        abis: &["x86"],
        ..Apk::default()
    };

    let unknown = |setup: &Setup| variant(vec![setup.base("a.apk", &x86)]);
    let (kind, _) = passed_over(&request, Outcome::Unavailable, unknown).await;
    assert_eq!(kind, "arch_not_available");

    let promised = |setup: &Setup| ReleaseVariant {
        abis: vec![Abi::Arm64V8a],
        ..unknown(setup)
    };
    let (kind, message) = passed_over(&request, Outcome::Rejected, promised).await;
    assert_eq!(kind, "package_mismatch");
    assert!(message.contains("only for x86"), "{message}");
}

#[tokio::test]
async fn native_code_may_be_in_a_split() {
    let mut setup = Setup::new().await;
    let split = Apk {
        abis: &["arm64-v8a"],
        ..Apk::split("config.arm64_v8a")
    };
    let files = vec![
        setup.base("base.apk", &Apk::default()),
        setup.split("split.apk", &split),
    ];
    setup.offer("store", files);

    let report = setup.download(&for_abi(Abi::Arm64V8a)).await.unwrap();
    let abis = report.variants[0].package.abis.iter();
    assert_eq!(abis.collect::<Vec<_>>(), [Abi::Arm64V8a]);

    let request = PackageRequest {
        overwrite: true,
        ..for_abi(Abi::X86)
    };
    let failure = setup.download(&request).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::NotFound), "{failure:?}");
    assert_eq!(setup.tree(), ["store/base.apk", "store/split.apk"]);
}

#[tokio::test]
async fn package_without_native_code_runs_everywhere() {
    let mut setup = Setup::new().await;
    setup.offer_app("store");

    for abi in [Abi::Riscv64, Abi::Universal] {
        let mut request = for_abi(abi);
        request.overwrite = true;
        setup.download(&request).await.unwrap();
    }
}

#[tokio::test]
async fn signature_must_be_valid() {
    let unsigned = Apk::default().zip().build();
    let file = |setup: &Setup| vec![setup.file(ArtifactKind::Apk, "a.apk", unsigned)];

    assert_eq!(refused(&request(), file).await.0, "signature_mismatch");
}

#[tokio::test]
async fn file_that_can_not_be_checked_is_refused() {
    let unknown_abi = Apk {
        abis: &["loongarch64"],
        ..Apk::default()
    };
    for (content, expected) in [
        (b"<html>Sorry</html>".to_vec(), "parse"),
        (unknown_abi.build(), "unsupported"),
    ] {
        let file = |setup: &Setup| vec![setup.file(ArtifactKind::Apk, "a.apk", content)];
        assert_eq!(refused(&request(), file).await.0, expected);
    }
}

#[tokio::test]
async fn file_must_have_the_format_that_the_store_named() {
    let apk = Apk::default().build();
    let xapk = Zip::new().stored("base.apk", apk.clone());
    let xapk = xapk.stored("main.obb", "obb").build();
    for (kind, content, expected) in [
        // The signature doesn't cover the expansion file, but the report would say so.
        (ArtifactKind::Apk, xapk, "isn't an APK"),
        (ArtifactKind::Xapk, apk, "is an APK"),
    ] {
        let file = |setup: &Setup| vec![setup.file(kind, "a.apk", content)];
        let (error, message) = refused(&request(), file).await;
        assert_eq!(error, "package_mismatch");
        assert!(message.contains(expected), "{message}");
    }
}

#[tokio::test]
async fn size_and_checksum_must_be_those_of_the_store() {
    let wrong_size = |setup: &Setup| {
        let file = setup.base("a.apk", &Apk::default());
        vec![DownloadArtifact {
            size: file.size.map(|size| size + 1),
            ..file
        }]
    };
    assert_eq!(refused(&request(), wrong_size).await.0, "size_mismatch");

    let wrong_checksum = |setup: &Setup| {
        let file = setup.base("b.apk", &Apk::default());
        vec![
            setup.base("a.apk", &Apk::default()),
            DownloadArtifact {
                checksums: vec![P256.sha256()],
                ..file
            },
        ]
    };
    let result = refused(&request(), wrong_checksum).await;
    assert_eq!(result.0, "checksum_mismatch");
}

#[tokio::test]
async fn wrong_variant_spoils_the_release() {
    let mut setup = Setup::new().await;
    let other = Apk {
        package: OTHER,
        ..Apk::default()
    };
    let variants = vec![
        variant(vec![setup.base("a.apk", &Apk::default())]),
        variant(vec![setup.base("b.apk", &other)]),
    ];
    setup.offer_release(release("store", variants));

    let failure = setup.download(&request()).await.unwrap_err();

    assert!(matches!(failure.cause, Cause::Rejected), "{failure:?}");
    assert!(setup.tree().is_empty());
}

fn pinned(keys: &[&crate::tests::apk::Key]) -> PackageRequest {
    let keys = keys.iter().map(|key| key.sha256().to_string());
    PackageRequest {
        signers: Some(SignerPin::new(keys).unwrap()),
        ..request()
    }
}

#[tokio::test]
async fn pinned_signer_must_have_signed_the_package() {
    let other = signed_by_other(Apk::default());
    let request = pinned(&[&P256]);

    let result = refused(&request, |setup| vec![setup.base("a.apk", &other)]).await;
    assert_eq!(result.0, "signature_mismatch");
    let signer = RSA.sha256().to_string();
    assert!(result.1.contains(&signer), "{result:?}");

    let xapk = Zip::new().stored("base.apk", other.build()).build();
    let file = |setup: &Setup| vec![setup.file(ArtifactKind::Xapk, "a.xapk", xapk)];
    assert_eq!(refused(&request, file).await.0, "signature_mismatch");
}

#[tokio::test]
async fn pinned_signer_may_have_been_replaced_if_every_apk_proves_it() {
    let base = rotated(Apk::default());
    let split = Apk::split("config.en");
    let mut setup = Setup::new().await;
    let files = |setup: &Setup, split: &Apk| {
        vec![
            setup.base("base.apk", &base),
            setup.split("split.apk", split),
        ]
    };
    let without_proof = files(&setup, &split);
    setup.offer("store", without_proof);

    let failure = setup.download(&pinned(&[&RSA])).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::Rejected), "{failure:?}");

    let mut setup = Setup::new().await;
    let with_proof = files(&setup, &rotated(split));
    setup.offer("store", with_proof);
    let report = setup.download(&pinned(&[&RSA])).await.unwrap();
    assert_eq!(report.variants[0].package.past_signers, [RSA.sha256()]);
}

#[tokio::test]
async fn xapk_is_checked_like_an_apk() {
    let mut setup = Setup::new().await;
    let split = Apk {
        abis: &["arm64-v8a"],
        ..Apk::split("config.arm64_v8a")
    };
    let xapk = Zip::new()
        .deflated("base.apk", Apk::default().build())
        .stored("config.arm64_v8a.apk", split.build())
        .stored("main.obb", "obb");
    let file = setup.file(ArtifactKind::Xapk, "app.xapk", xapk.build());
    setup.offer("store", vec![file]);
    let request = PackageRequest {
        query: for_abi(Abi::Arm64V8a).query,
        ..pinned(&[&P256])
    };

    let report = setup.download(&request).await.unwrap();

    let file = &report.variants[0].files[0];
    assert_eq!(file.signature, SignatureCoverage::ApksInside);
    let package = inspect(&file.path).await.unwrap();
    assert_eq!(file.package.as_ref(), Some(&package));
    assert_eq!(report.variants[0].package, package);
}

#[tokio::test]
async fn files_without_a_signature_are_reported_as_such() {
    let mut setup = Setup::new().await;
    let files = vec![
        setup.file(ArtifactKind::Obb, "main.obb", "obb"),
        setup.base("base.apk", &Apk::default()),
        setup.file(ArtifactKind::DexMetadata, "base.dm", "dm"),
    ];
    setup.offer("store", files);

    let report = setup.download(&request()).await.unwrap();

    let files = report.variants[0].files.iter();
    let found: Vec<(_, _, Option<&PackageInfo>)> = files
        .map(|file| (file.kind, file.signature, file.package.as_ref()))
        .collect();
    let package = &report.variants[0].package;
    let expected = [
        (ArtifactKind::Obb, SignatureCoverage::Nothing, None),
        (ArtifactKind::Apk, SignatureCoverage::File, Some(package)),
        (ArtifactKind::DexMetadata, SignatureCoverage::Nothing, None),
    ];
    assert_eq!(found, expected);
}

#[tokio::test]
async fn one_of_the_requested_abis_is_enough() {
    let mut setup = Setup::new().await;
    let arm64 = Apk {
        abis: &["arm64-v8a"],
        ..Apk::default()
    };
    let files = vec![setup.base("a.apk", &arm64)];
    setup.offer("store", files);
    let mut request = for_abi(Abi::Arm64V8a);
    request.query.abis.push(Abi::ArmeabiV7a);

    setup.download(&request).await.unwrap();
}
