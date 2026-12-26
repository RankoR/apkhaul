use std::path::Path;

use apkhaul_core::Error;
use apkhaul_core::archive::{Abis, PackageInfo};
use apkhaul_core::model::{ArtifactKind, Checksum, TrustLevel};
use apkhaul_core::resolver::{
    DownloadReport, DownloadedArtifact, DownloadedVariant, SignatureCoverage, SignerCheck,
};
use apkhaul_core::signers::SignerSource;

use super::other_files;
use crate::commands::packages::Report;
use crate::output::Text;

fn file(dir: &Path, name: &str) -> DownloadedArtifact {
    let path = dir.join(name);
    std::fs::write(&path, name).unwrap();
    DownloadedArtifact {
        path,
        kind: ArtifactKind::Apk,
        size: 1,
        sha256: Checksum::Sha256([0; 32]),
        signature: SignatureCoverage::File,
        package: None,
    }
}

fn report(version_name: &str, files: Vec<DownloadedArtifact>) -> DownloadReport {
    let package = PackageInfo {
        package_id: "org.example.app".parse().unwrap(),
        version_code: 7,
        version_name: Some(version_name.to_owned()),
        split: None,
        abis: Abis::default(),
        signers: vec![Checksum::Sha256([0; 32])],
        past_signers: Vec::new(),
    };
    DownloadReport {
        source: "apkpure".to_owned(),
        package_id: package.package_id.clone(),
        version_name: None,
        trust_level: TrustLevel::ThirdPartyUntrusted,
        signer_check: SignerCheck::Off,
        variants: vec![DownloadedVariant { package, files }],
        passed_over: Vec::new(),
    }
}

#[test]
fn files_of_an_earlier_download_are_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let files = || ["base.apk", "split_config.en.apk"].map(|name| file(dir.path(), name));
    assert!(report("1.2", files().into()).warnings().is_empty());

    file(dir.path(), "split_config.fr.apk");
    file(dir.path(), "split_config.de.apk");

    let warnings = report("1.2", files().into()).warnings();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].ends_with(": split_config.de.apk, split_config.fr.apk"),
        "{warnings:?}"
    );
    // The directory of a single file is a place for anything.
    let [single, _] = files();
    assert!(report("1.2", vec![single]).warnings().is_empty());
    assert!(other_files(&dir.path().join("missing"), &files()).is_empty());
}

#[test]
fn a_version_name_can_not_pretend_to_be_from_another_store() {
    let lines = report("1.2 from f-droid (verified_official)", Vec::new()).lines();

    assert_eq!(
        lines[0],
        "from apkpure (third_party_untrusted), version 1.2 from f-droid (verified_official)"
    );
}

#[test]
fn what_the_signature_does_not_cover_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        SignatureCoverage::File,
        SignatureCoverage::ApksInside,
        SignatureCoverage::Nothing,
    ];
    let files = files.map(|signature| DownloadedArtifact {
        signature,
        ..file(dir.path(), "file")
    });

    let lines = report("1.2", files.into()).lines();

    let ends = [
        "file",
        "file (only the APKs in it are signed)",
        "file (not signed)",
    ];
    assert_eq!(lines.len(), 2 + ends.len());
    for (line, end) in lines[2..].iter().zip(ends) {
        assert!(line.ends_with(end), "{lines:?}");
    }
}

#[test]
fn people_see_what_confirms_the_signer() {
    let known = Checksum::Sha256([1; 32]);
    let blocked = Error::RateLimited { retry_after: None };
    let (list, play) = (SignerSource::LocalList, SignerSource::GooglePlay);
    for (signer_check, line, warning) in [
        (SignerCheck::Expected, None, None),
        (SignerCheck::Vouched, None, None),
        (SignerCheck::Off, None, None),
        (
            SignerCheck::Match { source: play },
            Some("  Google Play shows the same signer"),
            None,
        ),
        (
            SignerCheck::Match { source: list },
            Some("  the signer is the one in the local list"),
            None,
        ),
        (
            SignerCheck::NotListed { source: play },
            Some("  Google Play doesn't have the app, so nothing confirms the signer"),
            None,
        ),
        (
            SignerCheck::NotListed { source: list },
            Some("  the local list of signers doesn't have the app, so nothing confirms the signer"),
            None,
        ),
        (
            SignerCheck::Mismatch {
                source: play,
                known: vec![known, known],
                error: None,
            },
            None,
            Some(format!(
                "Google Play shows another signer: {known} or {known}"
            )),
        ),
        (
            SignerCheck::Mismatch {
                source: list,
                known: vec![known],
                error: None,
            },
            None,
            Some(format!(
                "the local list of signers has another one for the app: {known}"
            )),
        ),
        (
            SignerCheck::Mismatch {
                source: list,
                known: vec![known],
                error: Some(Error::NotFound("org.example.app".parse().unwrap())),
            },
            None,
            Some(format!(
                "the local list of signers has another one for the app: {known}, and Google Play \
                 doesn't have it now"
            )),
        ),
        (
            SignerCheck::Mismatch {
                source: list,
                known: vec![known],
                error: Some(Error::RateLimited { retry_after: None }),
            },
            None,
            Some(format!(
                "the local list of signers has another one for the app: {known}, and asking Google \
                 Play failed: rate limited"
            )),
        ),
        (
            SignerCheck::LookupFailed { error: blocked },
            None,
            Some(
                "nothing confirms the signer, because the lookup on Google Play failed: rate limited"
                    .to_owned(),
            ),
        ),
    ] {
        let report = DownloadReport {
            signer_check,
            ..report("1.2", Vec::new())
        };

        let lines = report.lines();
        // Around it are the source and the package.
        assert_eq!(lines.get(1..lines.len() - 1).unwrap(), line.as_slice());
        assert_eq!(report.warnings(), Vec::from_iter(warning));
    }
}
