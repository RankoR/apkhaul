use serde_json::json;

use super::{
    Abi, ArtifactKind, Checksum, ChecksumAlgorithm, DownloadArtifact, DownloadUrl, PackageId,
    ReleaseVariant, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo, VersionQuery,
};
use crate::Error;
use crate::config::{Config, ConfigLayer};
use crate::store::{Store, StoreCapabilities};

#[test]
fn package_id_accepts_application_ids() {
    let longest = format!("a.{}", "b".repeat(221));
    for id in ["org.example", "a.b", "Org.Ex4mple.app_1", "a.b_", &longest] {
        assert_eq!(PackageId::new(id).unwrap().as_str(), id);
        assert_eq!(id.parse::<PackageId>().unwrap().to_string(), id);
    }
}

#[test]
fn package_id_rejects_everything_else() {
    let too_long = format!("a.{}", "b".repeat(222));
    for id in [
        "",
        "app",
        ".",
        ".org.example",
        "org.example.",
        "org..example",
        "org.4xample",
        "org._example",
        "org.exam-ple",
        "org.exam ple",
        "org.example\n",
        "org.example/..",
        "org.exämple",
        "../org.example",
        &too_long,
    ] {
        assert!(
            matches!(PackageId::new(id), Err(Error::Parse(_))),
            "{id:?} was accepted"
        );
        assert!(serde_json::from_value::<PackageId>(json!(id)).is_err());
    }
}

#[test]
fn abi_names_are_those_of_android() {
    for (abi, name) in [
        (Abi::Arm64V8a, "arm64-v8a"),
        (Abi::ArmeabiV7a, "armeabi-v7a"),
        (Abi::Armeabi, "armeabi"),
        (Abi::X86, "x86"),
        (Abi::X86_64, "x86_64"),
        (Abi::Mips, "mips"),
        (Abi::Mips64, "mips64"),
        (Abi::Riscv64, "riscv64"),
        (Abi::Universal, "universal"),
    ] {
        assert_eq!(abi.to_string(), name);
        assert_eq!(name.parse::<Abi>().unwrap(), abi);
        assert_eq!(serde_json::to_value(abi).unwrap(), json!(name));
        assert_eq!(serde_json::from_value::<Abi>(json!(name)).unwrap(), abi);
    }
    for name in ["", "arm64", "ARM64-V8A", "x86-64"] {
        assert!(matches!(name.parse::<Abi>(), Err(Error::Parse(_))));
    }
}

#[test]
fn checksum_round_trips_as_text() {
    for (algorithm, digits) in [
        (ChecksumAlgorithm::Sha256, 64),
        (ChecksumAlgorithm::Sha1, 40),
        (ChecksumAlgorithm::Md5, 32),
    ] {
        let hex = "0fA9".repeat(digits / 4);
        let checksum = Checksum::from_hex(algorithm, &hex).unwrap();
        let text = format!("{}:{}", algorithm.as_str(), hex.to_lowercase());

        assert_eq!(checksum.algorithm(), algorithm);
        let name = serde_json::to_value(algorithm).unwrap();
        assert_eq!(name, json!(algorithm.as_str()));
        assert_eq!(checksum.as_bytes()[..2], [0x0f, 0xa9]);
        assert_eq!(checksum.as_bytes().len(), digits / 2);
        assert_eq!(checksum.to_string(), text);
        assert_eq!(format!("{checksum:?}"), text);
        assert_eq!(text.parse::<Checksum>().unwrap(), checksum);
        assert_eq!(serde_json::to_value(checksum).unwrap(), json!(text));
        let parsed: Checksum = serde_json::from_value(json!(text)).unwrap();
        assert_eq!(parsed, checksum);
    }
}

#[test]
fn malformed_checksums_are_rejected() {
    let md5 = "0".repeat(32);
    for text in [
        md5.clone(),
        format!("md4:{md5}"),
        format!("md5:{}", "0".repeat(31)),
        format!("md5:{}", "0".repeat(33)),
        format!("md5:{}", "0".repeat(34)),
        format!("md5:{}", "g".repeat(32)),
        format!("md5:+{}", "0".repeat(31)),
        format!("md5:{}", "й".repeat(16)),
        format!("sha1:{md5}"),
        format!("sha256:{md5}"),
        "md5:".into(),
    ] {
        assert!(
            matches!(text.parse::<Checksum>(), Err(Error::Parse(_))),
            "{text:?} was accepted"
        );
    }
}

#[test]
fn trust_levels_are_ordered() {
    assert!(TrustLevel::ThirdPartyUntrusted < TrustLevel::ThirdPartyTrusted);
    assert!(TrustLevel::ThirdPartyTrusted < TrustLevel::OfficialStore);
    assert!(TrustLevel::OfficialStore < TrustLevel::VerifiedOfficial);
    assert_eq!(
        serde_json::to_value(TrustLevel::ThirdPartyUntrusted).unwrap(),
        json!("third_party_untrusted")
    );
}

#[test]
fn query_has_defaults_and_rejects_unknown_keys() {
    let query: ResolveQuery = serde_json::from_value(json!({})).unwrap();
    assert_eq!(query, ResolveQuery::default());
    assert_eq!(query.version, VersionQuery::Latest);
    assert!(serde_json::from_value::<ResolveQuery>(json!({ "abi": ["x86"] })).is_err());
}

#[test]
fn query_is_serialized_for_output() {
    let query = ResolveQuery {
        version: VersionQuery::VersionCode(42),
        abis: vec![Abi::Arm64V8a],
        target_sdk: Some(35),
        all_variants: true,
        locale: Some("en-US".into()),
        region: Some("US".into()),
    };
    let json = json!({
        "version": { "version_code": 42 },
        "abis": ["arm64-v8a"],
        "target_sdk": 35,
        "all_variants": true,
        "locale": "en-US",
        "region": "US",
    });

    assert_eq!(serde_json::to_value(&query).unwrap(), json);
    assert_eq!(serde_json::from_value::<ResolveQuery>(json).unwrap(), query);
}

#[test]
fn version_query_is_readable() {
    assert_eq!(VersionQuery::Latest.to_string(), "latest");
    assert_eq!(VersionQuery::VersionName("1.0".into()).to_string(), "1.0");
    assert_eq!(VersionQuery::VersionCode(42).to_string(), "code 42");
}

#[test]
fn release_is_serialized_without_the_signed_part_of_the_url() {
    let url = "https://user:secret@cdn.example:8443/secret/app.apk?token=secret#secret";
    let release = ResolvedRelease {
        source: "stub".into(),
        package_id: "org.example.app".parse().unwrap(),
        version_name: Some("1.0".into()),
        trust_level: TrustLevel::OfficialStore,
        variants: vec![ReleaseVariant {
            version_code: Some(42),
            abis: vec![Abi::Universal],
            artifacts: vec![DownloadArtifact {
                kind: ArtifactKind::SplitApk,
                name: Some("config.en".into()),
                url: DownloadUrl::parse(url).unwrap(),
                size: Some(1024),
                checksums: vec![Checksum::Md5([0; 16])],
            }],
        }],
    };

    assert_eq!(
        serde_json::to_value(&release).unwrap(),
        json!({
            "source": "stub",
            "package_id": "org.example.app",
            "version_name": "1.0",
            "trust_level": "official_store",
            "variants": [{
                "version_code": 42,
                "abis": ["universal"],
                "artifacts": [{
                    "kind": "split_apk",
                    "name": "config.en",
                    "url": "https://cdn.example:8443",
                    "size": 1024,
                    "checksums": ["md5:00000000000000000000000000000000"],
                }],
            }],
        })
    );
    assert!(!format!("{release:?}").contains("secret"));
    assert_eq!(release.variants[0].artifacts[0].url.expose().as_str(), url);
}

#[test]
fn download_url_must_be_http() {
    for url in [
        "",
        "/secret.apk",
        "ftp://cdn.example/secret.apk",
        "file:///secret.apk",
        "data:secret",
        "https://",
        "https://cdn.example:secret/",
    ] {
        let error = DownloadUrl::parse(url).unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{url:?}");
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn unencrypted_download_url_can_be_changed_to_https() {
    for (url, expected) in [
        ("http://h.example/p?a=b#c", "https://h.example/p?a=b#c"),
        ("http://h.example:80/p", "https://h.example/p"),
        ("https://h.example/p", "https://h.example/p"),
        ("https://h.example:8443/p", "https://h.example:8443/p"),
    ] {
        let url = DownloadUrl::parse(url).unwrap().encrypted().unwrap();
        assert_eq!(url.expose().as_str(), expected);
    }
    let url = DownloadUrl::parse("http://h.example:80/p").unwrap();
    let url = url.encrypted().unwrap();
    assert_eq!(url.expose().port_or_known_default(), Some(443));

    for port in [443, 8080] {
        let url = DownloadUrl::parse(&format!("http://h.example:{port}/secret")).unwrap();
        let error = url.encrypted().unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{error:?}");
        assert!(!error.to_string().contains("h.example"), "{error}");
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn core_types_are_send_and_sync() {
    fn check<T: Send + Sync + ?Sized>() {}

    check::<Abi>();
    check::<ArtifactKind>();
    check::<Checksum>();
    check::<Config>();
    check::<ConfigLayer>();
    check::<DownloadArtifact>();
    check::<Error>();
    check::<PackageId>();
    check::<ResolveQuery>();
    check::<ResolvedRelease>();
    check::<StoreCapabilities>();
    check::<TrustLevel>();
    check::<VersionInfo>();
    check::<dyn Store>();
}

#[test]
fn country_is_a_code_in_capital_letters() {
    let country = |region: Option<&str>| {
        let query = ResolveQuery {
            region: region.map(str::to_owned),
            ..ResolveQuery::default()
        };
        query.country()
    };

    assert_eq!(country(None).unwrap(), None);
    assert_eq!(country(Some("us")).unwrap().as_deref(), Some("US"));
    for region in ["", "USA", "U1", "é"] {
        let result = country(Some(region));
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
}

#[test]
fn query_is_checked_without_a_store() {
    let query = |region: Option<&str>, locale: Option<&str>| ResolveQuery {
        region: region.map(str::to_owned),
        locale: locale.map(str::to_owned),
        ..ResolveQuery::default()
    };

    query(None, None).validate().unwrap();
    query(Some("de"), Some("pt-BR")).validate().unwrap();
    for (region, locale) in [(Some("DEU"), None), (None, Some("german"))] {
        let result = query(region, locale).validate();
        assert!(matches!(result, Err(Error::Parse(_))), "{result:?}");
    }
}

#[test]
fn trust_level_has_the_same_name_everywhere() {
    for level in TrustLevel::ALL {
        let name = level.to_string();
        assert_eq!(serde_json::to_value(level).unwrap(), name);
        assert_eq!(name.parse::<TrustLevel>().unwrap(), level);
    }
    assert!("official".parse::<TrustLevel>().is_err());
    assert!(TrustLevel::ALL.is_sorted());
}
