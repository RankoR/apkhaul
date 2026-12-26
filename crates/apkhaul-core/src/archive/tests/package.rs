use super::{app, file_with, signed};
use crate::archive::{PackageInfo, inspect, inspect_and_hash};
use crate::model::{Abi, Checksum};
use crate::tests::apk::{
    Apk, P256, P384, PROOF_OF_ROTATION, RSA, SchemeSigner, V2, V3, manifest, proof_of_rotation,
    sign,
};
use crate::tests::zip::Zip;
use crate::{Error, Result};

async fn inspect_bytes(content: &[u8]) -> Result<PackageInfo> {
    let file = file_with(content);
    inspect(file.path()).await
}

fn abis(package: &PackageInfo) -> Vec<Abi> {
    package.abis.iter().collect()
}

fn with_library(split: Option<&'static str>, abi: &str) -> Vec<u8> {
    signed(&app(split).stored(format!("lib/{abi}/liba.so"), "code"))
}

#[tokio::test]
async fn apk_is_identified() {
    let apk = inspect_bytes(&with_library(None, "x86")).await.unwrap();

    assert_eq!(apk.package_id.as_str(), "org.example.app");
    assert_eq!(apk.version_code, 7);
    assert_eq!(apk.version_name.as_deref(), Some("1.2"));
    assert_eq!(apk.split, None);
    assert_eq!(abis(&apk), [Abi::X86]);
    assert_eq!(apk.signers, [P256.sha256()]);
    assert_eq!(apk.past_signers, []);
}

#[tokio::test]
async fn apk_without_native_code_runs_everywhere() {
    let apk = inspect_bytes(&signed(&app(None))).await.unwrap();

    assert!(apk.abis.is_empty());
}

#[tokio::test]
async fn single_split_is_identified() {
    let split = with_library(Some("config.x86"), "x86");

    let split = inspect_bytes(&split).await.unwrap();

    assert_eq!(split.split.as_deref(), Some("config.x86"));
    assert_eq!(split.version_name, None);
}

#[tokio::test]
async fn unsigned_or_changed_apk_is_refused() {
    let mut changed = signed(&app(None));
    let code = changed.windows(4).position(|data| data == b"code");
    changed[code.unwrap()] ^= 1;
    for apk in [app(None).build(), changed] {
        let result = inspect_bytes(&apk).await;
        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn splits_of_an_xapk_are_combined() {
    let xapk = Zip::new()
        .stored("manifest.json", "{}")
        .stored(
            "config.arm64_v8a.apk",
            with_library(Some("config.arm64_v8a"), "arm64-v8a"),
        )
        .deflated("org.example.app.apk", with_library(None, "x86"))
        .deflated("config.en.apk", signed(&app(Some("config.en"))))
        .stored(
            "Android/obb/org.example.app/main.7.org.example.app.obb",
            "obb",
        );

    let package = inspect_bytes(&xapk.build()).await.unwrap();

    assert_eq!(package.package_id.as_str(), "org.example.app");
    assert_eq!(package.version_name.as_deref(), Some("1.2"));
    assert_eq!(package.split, None);
    // What is in the APKs counts, not how they are called.
    assert_eq!(abis(&package), [Abi::Arm64V8a, Abi::X86]);
    assert_eq!(package.signers, [P256.sha256()]);
}

#[tokio::test]
async fn apks_of_an_xapk_must_belong_together() {
    let base = || Zip::new().stored("base.apk", signed(&app(None)));
    let split = |package, version_code| {
        let split = Apk {
            package,
            version_code,
            ..Apk::split("config.en")
        };
        split.build()
    };
    inspect_bytes(
        &base()
            .stored("config.en.apk", split("org.example.app", 7))
            .build(),
    )
    .await
    .unwrap();

    for (xapk, what) in [
        (
            base().stored("config.en.apk", split("org.example.other", 7)),
            "different packages",
        ),
        (
            base().stored("config.en.apk", split("org.example.app", 8)),
            "different versions",
        ),
        (
            base().stored("other.apk", signed(&app(None))),
            "two base APKs",
        ),
        (
            Zip::new().stored("config.en.apk", split("org.example.app", 7)),
            "no base APK",
        ),
        (base().stored("other.apk", Zip::new().build()), "not an APK"),
        (base().stored("other.apk", "text"), "not an archive"),
        (
            base().stored("Android/OTHER.APK", signed(&app(None))),
            "another base APK in a directory",
        ),
        (Zip::new().stored("readme.txt", "text"), "no APK"),
    ] {
        let result = inspect_bytes(&xapk.build()).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{what}: {result:?}");
    }
}

#[tokio::test]
async fn apks_of_an_xapk_must_have_the_same_signers() {
    let base = signed(&app(None));
    let split = app(Some("config.en")).build();
    let both = vec![
        SchemeSigner::v2(&P256, 0x0201),
        SchemeSigner::v2(&RSA, 0x0103),
    ];
    for signers in [vec![SchemeSigner::v2(&RSA, 0x0103)], both] {
        let xapk = Zip::new()
            .stored("base.apk", &base)
            .stored("config.en.apk", sign(&split, &[(V2, signers)]));

        let result = inspect_bytes(&xapk.build()).await;

        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn past_signers_of_an_xapk_are_those_that_every_apk_proves() {
    let rotated = |apk: Apk| {
        let proof = proof_of_rotation(&[(&RSA, 0x0103), (&P256, 0x0201)]);
        let signer = SchemeSigner::v3(&P256, 0x0201).with_attribute(PROOF_OF_ROTATION, proof);
        let signatures = vec![(V3, vec![signer])];
        Apk { signatures, ..apk }.build()
    };
    let split = Apk::split("config.en");
    for (split, past) in [
        (rotated(split.clone()), vec![RSA.sha256()]),
        (split.build(), Vec::new()),
    ] {
        let xapk = Zip::new()
            .stored("base.apk", rotated(Apk::default()))
            .stored("config.en.apk", split);

        let package = inspect_bytes(&xapk.build()).await.unwrap();

        assert_eq!(package.signers, [P256.sha256()]);
        assert_eq!(package.past_signers, past);
    }
}

#[tokio::test]
async fn every_apk_of_an_xapk_is_verified() {
    for name in ["config.en.apk", "splits/config.en.apk", "config.en.APK"] {
        let xapk = |split: Vec<u8>| {
            Zip::new()
                .stored("base.apk", signed(&app(None)))
                .stored(name, split)
                .build()
        };
        let split = app(Some("config.en"));
        inspect_bytes(&xapk(signed(&split))).await.unwrap();
        let result = inspect_bytes(&xapk(split.build())).await;
        assert!(
            matches!(result, Err(Error::SignatureMismatch(_))),
            "{name}: {result:?}"
        );
    }
}

#[tokio::test]
async fn apks_of_an_xapk_share_the_limit_for_unpacking() {
    // Each one claims to contain 4 GiB.
    let large = |split| {
        let mut apk = app(split).deflated("large", "").build();
        let entry = apk
            .windows(4)
            .rposition(|data| data == b"PK\x01\x02")
            .unwrap();
        apk[entry + 24..entry + 28].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
        sign(&apk, &[(V2, vec![SchemeSigner::v2(&P256, 0x0201)])])
    };
    let xapk = |count| {
        (1..count).fold(
            Zip::new().stored("base.apk", large(None)),
            |xapk, number| xapk.stored(format!("split{number}.apk"), large(Some("split"))),
        )
    };

    inspect_bytes(&xapk(3).build()).await.unwrap();
    let result = inspect_bytes(&xapk(4).build()).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn error_names_the_nested_apk() {
    let unsupported = SchemeSigner {
        public_key: P384.public_key.clone(),
        ..SchemeSigner::v2(&RSA, 0x0103)
    };
    let unsupported = sign(&app(None).build(), &[(V2, vec![unsupported])]);
    for nested in [app(None).build(), b"text".to_vec(), unsupported] {
        let xapk = Zip::new().stored("broken.apk", nested);

        let error = inspect_bytes(&xapk.build()).await.unwrap_err();

        assert!(error.to_string().contains("\"broken.apk\""), "{error}");
    }
}

#[tokio::test]
async fn valid_signature_does_not_make_a_malformed_apk_readable() {
    let malformed = Zip::new().stored("AndroidManifest.xml", "<manifest/>");
    for file in [signed(&malformed), b"<html>".to_vec()] {
        let result = inspect_bytes(&file).await;
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }

    let result = inspect_bytes(&with_library(None, "loongarch64")).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn large_manifest_is_refused() {
    let mut manifest = manifest(None);
    manifest.resize((16 << 20) + 1, 0);
    let apk = signed(&Zip::new().deflated("AndroidManifest.xml", manifest));

    let result = inspect_bytes(&apk).await;

    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn missing_file_is_an_io_error() {
    let result = inspect("/nonexistent/app.apk").await;

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
}

#[tokio::test]
async fn only_a_regular_file_is_opened() {
    let dir = tempfile::tempdir().unwrap();

    let result = inspect(dir.path()).await;

    let Err(Error::Io { source, .. }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(source.to_string(), "it isn't a regular file");
}

fn sha256(content: &[u8]) -> Checksum {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, content);
    Checksum::Sha256(digest.as_ref().try_into().unwrap())
}

#[tokio::test]
async fn whole_file_is_hashed() {
    // It has more than one block.
    let apk = signed(&app(None).stored("large", vec![1; 3 << 20]));

    let (package, hash) = inspect_and_hash(file_with(&apk).path()).await.unwrap();

    assert_eq!(package.package_id.as_str(), "org.example.app");
    assert_eq!(hash, sha256(&apk));
    let unsigned = file_with(&app(None).build());
    let result = inspect_and_hash(unsigned.path()).await;
    assert!(matches!(result, Err(Error::SignatureMismatch(_))));
}

/// On Windows, replacing an open file can fail.
#[cfg(unix)]
#[test]
fn checksum_belongs_to_the_inspected_file() {
    use crate::archive::file::Section;
    use crate::archive::package::inspect_and_hash_file;

    let apk = signed(&app(None));
    let file = file_with(&apk);
    let section = Section::open(file.path()).unwrap();
    std::fs::rename(file_with(b"another file").path(), file.path()).unwrap();

    let (_, hash) = inspect_and_hash_file(section).unwrap();

    assert_eq!(hash, sha256(&apk));
}
