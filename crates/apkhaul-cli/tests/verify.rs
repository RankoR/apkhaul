//! `apkhaul verify`

use std::path::PathBuf;
use std::process::Stdio;

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;
use aws_lc_rs::digest::{SHA256, digest};
use serde_json::json;
use tempfile::TempDir;

#[cfg(test)]
mod common;

use common::apk::{
    P256, P521, PROOF_OF_ROTATION, SchemeSigner, V2, V3, VERSION_CODE, VERSION_NAME, Value,
    manifest, proof_of_rotation, sign, xml,
};
use common::zip::Zip;
use common::{Run, apkhaul, command};

/// ECDSA with SHA-256, the algorithm of the key.
const ECDSA: u32 = 0x0201;

fn signed(zip: &Zip) -> Vec<u8> {
    sign(&zip.build(), &[(V2, vec![SchemeSigner::v2(&P256, ECDSA)])])
}

fn apk(manifest: &[u8]) -> Zip {
    Zip::new().deflated("AndroidManifest.xml", manifest)
}

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn file(content: &[u8]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.apk");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn verify(content: &[u8], options: &[&str]) -> Run {
    let (_dir, path) = file(content);
    apkhaul(&[&["verify", path.to_str().unwrap()], options].concat())
}

fn sha256(content: &[u8]) -> String {
    let digest = digest(&SHA256, content);
    let digest = digest.as_ref().iter().map(|byte| format!("{byte:02x}"));
    format!("sha256:{}", digest.collect::<String>())
}

#[test]
fn a_signed_apk_is_described() {
    let content = signed(&apk(&manifest(None)).stored("lib/x86/liba.so", "code"));

    let run = verify(&content, &[]);

    let expected = format!(
        "package:      org.example.app\n\
         version name: 1.2\n\
         version code: 7\n\
         ABIs:         x86\n\
         signer:       {}\n\
         file:         {}\n",
        P256.sha256(),
        sha256(&content)
    );
    assert_eq!(run.stdout, expected);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_split_and_a_replaced_key_are_shown() {
    let proof = proof_of_rotation(&[(&P521, 0x0202), (&P256, ECDSA)]);
    let signer = SchemeSigner::v3(&P256, ECDSA).with_attribute(PROOF_OF_ROTATION, proof);
    let split = apk(&manifest(Some("config.en"))).build();

    let run = verify(&sign(&split, &[(V3, vec![signer])]), &[]);

    let expected = format!(
        "version name: -\n\
         version code: 7\n\
         split:        config.en\n\
         ABIs:         universal\n\
         signer:       {}\n\
         past signer:  {}\n",
        P256.sha256(),
        P521.sha256()
    );
    assert!(run.stdout.contains(&expected), "{run:?}");
}

#[test]
fn json_has_the_same() {
    let content = signed(&apk(&manifest(Some("config.en"))));

    let run = verify(&content, &["--format", "json"]);

    assert_eq!(
        run.json(),
        json!({
            "package_id": "org.example.app",
            "version_name": null,
            "version_code": 7,
            "split": "config.en",
            "abis": ["universal"],
            "signers": [P256.sha256().to_string()],
            "past_signers": [],
            "sha256": sha256(&content),
        })
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn an_xapk_is_described_as_a_whole() {
    let split = apk(&manifest(Some("config.x86"))).stored("lib/x86/liba.so", "code");
    let xapk = Zip::new()
        .stored("base.apk", signed(&apk(&manifest(None))))
        .stored("config.x86.apk", signed(&split));

    let result = verify(&xapk.build(), &["--format=json"]).json();

    assert_eq!(result["abis"], json!(["x86"]));
    assert_eq!(result["split"], json!(null));
}

#[test]
fn a_file_that_is_not_a_signed_package_is_rejected() {
    let unsigned = apk(&manifest(None)).build();
    let mut changed = signed(&apk(&manifest(None)).stored("code", "code"));
    let code = changed.windows(4).rposition(|data| data == b"code");
    changed[code.unwrap()] ^= 1;
    for (content, kind) in [
        (&unsigned[..], "signature_mismatch"),
        (&changed, "signature_mismatch"),
        (b"", "parse"),
        (b"<html>", "parse"),
        (&Zip::new().stored("a.txt", "a").build(), "parse"),
    ] {
        let text = verify(content, &[]);
        assert_eq!(text.code, Some(3), "{kind}: {text:?}");
        assert_eq!(text.stdout, "", "{kind}");
        assert!(text.stderr.starts_with("error: "), "{kind}: {text:?}");

        let json = verify(content, &["--format", "json"]);
        assert_eq!(json.code, Some(3), "{kind}: {json:?}");
        let error = &json.json()["error"];
        assert_eq!(error["kind"], kind, "{json:?}");
        let message = error["message"].as_str().unwrap();
        assert_eq!(json.stderr, format!("error: {message}\n"));
    }
}

#[test]
fn the_signer_has_to_be_the_expected_one() {
    let content = signed(&apk(&manifest(None)));
    let signer = P256.sha256().to_string();
    let with_colons = signer.trim_start_matches("sha256:").to_uppercase();
    let pairs: Vec<_> = with_colons.as_bytes().chunks(2).collect();
    let with_colons = String::from_utf8(pairs.join(&b':')).unwrap();
    let other = P521.sha256().to_string();
    for (expected, code) in [
        (&[&signer[..]][..], 0),
        (&[&with_colons], 0),
        (&[&other], 3),
        // Both have to sign it.
        (&[&signer, &other], 3),
    ] {
        let options = expected.iter().flat_map(|it| ["--expected-signer", it]);
        let options: Vec<_> = options.chain(["--format", "json"]).collect();

        let run = verify(&content, &options);

        assert_eq!(run.code, Some(code), "{run:?}");
        let error = &run.json()["error"];
        if code == 0 {
            assert_eq!(*error, json!(null));
        } else {
            assert_eq!(error["kind"], "signature_mismatch");
        }
    }
}

#[test]
fn the_signer_has_to_be_that_of_another_file() {
    let content = signed(&apk(&manifest(None)));
    let (_dir, same) = file(&signed(&apk(&manifest(None)).stored("other", "content")));
    let other_key = [(V2, vec![SchemeSigner::v2(&P521, 0x0202)])];
    let (_dir, other) = file(&sign(&apk(&manifest(None)).build(), &other_key));

    let same = verify(&content, &["--match-signer", same.to_str().unwrap()]);
    let other = verify(&content, &["--match-signer", other.to_str().unwrap()]);

    assert_eq!(same.code, Some(0), "{same:?}");
    assert_eq!(other.code, Some(3), "{other:?}");
    assert_eq!(other.stdout, "");
    assert!(other.stderr.contains("the expected signer is"), "{other:?}");
}

/// It must not look like a file with the wrong signer.
#[test]
fn a_useless_signer_is_an_error() {
    let content = signed(&apk(&manifest(None)));
    let (_dir, unsigned) = file(&apk(&manifest(None)).build());
    let unsigned = unsigned.to_str().unwrap();
    let signer = P256.sha256().to_string();
    for (options, message) in [
        (&["--expected-signer", "abc"][..], "--expected-signer: "),
        (&["--expected-signer", ""], "--expected-signer: "),
        (&["--match-signer", unsigned], unsigned),
        (&["--match-signer", "missing.apk"], "missing.apk"),
        (
            &["--expected-signer", &signer, "--match-signer", unsigned],
            "cannot be used with",
        ),
    ] {
        let run = verify(&content, &[options, &["--format", "json"]].concat());

        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.stderr.contains(message), "{run:?}");
        assert!(run.json()["error"].is_object());
    }
}

#[test]
fn a_file_that_can_not_be_read_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    for path in [dir.path().join("missing.apk"), dir.path().to_owned()] {
        let run = apkhaul(&["verify", path.to_str().unwrap(), "--format", "json"]);
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(run.json()["error"]["kind"], "io");
    }
}

/// It has no length, so it would look like an empty file.
#[cfg(unix)]
#[test]
fn a_pipe_is_not_called_a_bad_package() {
    let run = apkhaul(&["verify", "/dev/stdin"]);

    assert_eq!(
        run.stderr,
        "error: can't open /dev/stdin: it isn't a regular file\n"
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn the_text_of_a_package_can_not_drive_the_terminal() {
    let name = "1\u{1b}[2J\nsigner: me\u{9b}\u{202e}";
    let attributes = [
        (VERSION_CODE, "versionCode", Value::Number(7)),
        (VERSION_NAME, "versionName", Value::Text(name)),
        (0, "package", Value::Text("org.example.app")),
    ];
    let content = signed(&apk(&xml("manifest", &attributes, true)));

    let text = verify(&content, &[]).stdout;
    assert!(
        text.contains("version name: 1\u{fffd}[2J\u{fffd}signer: me\u{fffd}\u{fffd}\n"),
        "{text:?}"
    );

    let json = verify(&content, &["--format", "json"]);
    assert_eq!(json.json()["version_name"], name);
    let is_harmless = |char: char| char == '\n' || matches!(char, ' '..='~');
    assert!(json.stdout.chars().all(is_harmless), "{json:?}");
}

#[test]
fn a_closed_pipe_is_not_an_error() {
    let (dir, path) = file(&signed(&apk(&manifest(None))));
    let mut child = command(dir.path(), &["verify", path.to_str().unwrap()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());

    let output = child.wait_with_output().unwrap();

    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(output.status.code(), Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn a_result_that_can_not_be_written_is_an_error() {
    let (dir, path) = file(&signed(&apk(&manifest(None))));
    let output = command(dir.path(), &["verify", path.to_str().unwrap()])
        .stdout(std::fs::File::create("/dev/full").unwrap())
        .output()
        .unwrap();

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("error: can't write to stdout: "),
        "{stderr}"
    );
    assert_eq!(output.status.code(), Some(1));
}
