use std::io;
use std::time::Duration;

use serde_json::json;

use super::Error;
use crate::model::{Abi, Checksum, PackageId, TrustLevel, VersionQuery};

fn package() -> PackageId {
    "org.example.app".parse().unwrap()
}

#[test]
fn messages_name_what_was_asked_for() {
    let cases = [
        (
            Error::NotFound(package()),
            "package org.example.app not found",
        ),
        (
            Error::VersionNotFound {
                package: package(),
                version: VersionQuery::VersionName("1.2".into()),
            },
            "version 1.2 of org.example.app not found",
        ),
        (
            Error::ArchNotAvailable {
                package: package(),
                requested: vec![Abi::Arm64V8a, Abi::X86_64],
            },
            "org.example.app has no build for arm64-v8a, x86_64",
        ),
        (
            Error::RegionNotAvailable {
                package: package(),
                region: Some("DE".into()),
            },
            "org.example.app isn't available in DE",
        ),
        (
            Error::RegionNotAvailable {
                package: package(),
                region: None,
            },
            "org.example.app isn't available in the country of the account or the connection",
        ),
        (
            Error::Untrusted {
                level: TrustLevel::ThirdPartyUntrusted,
                minimum: TrustLevel::OfficialStore,
            },
            "the trust level is third_party_untrusted, but at least official_store is required",
        ),
        (
            Error::SignerUnknown {
                package: package(),
                reason: None,
            },
            "it isn't known who signs org.example.app: Google Play doesn't have it",
        ),
        (Error::RateLimited { retry_after: None }, "rate limited"),
        (
            Error::RateLimited {
                retry_after: Some(Duration::from_millis(29_001)),
            },
            "rate limited, retry after 30 s",
        ),
    ];

    for (error, message) in cases {
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn json_has_the_kind_and_the_whole_cause() {
    let error = Error::Io {
        context: "can't read app.apk".into(),
        source: io::Error::other("disk on fire"),
    };

    assert_eq!(
        serde_json::to_value(error).unwrap(),
        json!({ "kind": "io", "message": "can't read app.apk: disk on fire" })
    );
}

#[test]
fn kinds_are_stable() {
    let checksum = Checksum::Md5([0; 16]);
    let cases = [
        (Error::NotFound(package()), "not_found"),
        (
            Error::VersionNotFound {
                package: package(),
                version: VersionQuery::Latest,
            },
            "version_not_found",
        ),
        (
            Error::ArchNotAvailable {
                package: package(),
                requested: Vec::new(),
            },
            "arch_not_available",
        ),
        (
            Error::RegionNotAvailable {
                package: package(),
                region: None,
            },
            "region_not_available",
        ),
        (
            Error::Untrusted {
                level: TrustLevel::ThirdPartyUntrusted,
                minimum: TrustLevel::OfficialStore,
            },
            "untrusted",
        ),
        (Error::AuthRequired(String::new()), "auth_required"),
        (Error::RateLimited { retry_after: None }, "rate_limited"),
        (Error::BlockedByAntiBot, "blocked_by_anti_bot"),
        (
            Error::ChecksumMismatch {
                expected: checksum,
                actual: checksum,
            },
            "checksum_mismatch",
        ),
        (
            Error::SizeMismatch {
                expected: 1,
                actual: 2,
            },
            "size_mismatch",
        ),
        (Error::AlreadyExists("app.apk".into()), "already_exists"),
        (
            Error::SignatureMismatch(String::new()),
            "signature_mismatch",
        ),
        (
            Error::SignerUnknown {
                package: package(),
                reason: None,
            },
            "signer_unknown",
        ),
        (Error::PackageMismatch(String::new()), "package_mismatch"),
        (Error::Unsupported(String::new()), "unsupported"),
        (Error::InvalidConfig(String::new()), "invalid_config"),
        (
            Error::Http {
                status: None,
                message: String::new(),
                source: None,
            },
            "http",
        ),
        (Error::Parse(String::new()), "parse"),
    ];

    for (error, kind) in cases {
        assert_eq!(error.kind(), kind);
    }
}
