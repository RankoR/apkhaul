//! `apkhaul download`

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;
use serde_json::{Value, json};

#[cfg(test)]
mod common;
#[cfg(test)]
#[cfg(unix)]
#[path = "download/progress.rs"]
mod progress;

use common::Run;
use common::apk::{Apk, P256, P521, SchemeSigner, V2};
use common::repo::{Reply, Server, Setup, files, files_with_names, repository, sha256};

const APP: &str = "org.example.app";
const NAME: &str = "org.example.app-1.2-7-universal-first.apk";

fn app() -> Apk {
    Apk::default()
}

fn other_app() -> Apk {
    Apk {
        package: "org.example.other",
        ..app()
    }
}

/// The app, signed by somebody else.
fn foreign() -> Apk {
    Apk {
        signatures: vec![(V2, vec![SchemeSigner::v2(&P521, 0x0202)])],
        ..app()
    }
}

/// A store that answers everything like this.
fn broken(reply: Reply) -> Server {
    Server::start(move |_| reply.clone())
}

/// A repository whose APKs aren't those in the index.
fn tampered() -> Server {
    let mut files = files(&[app()]);
    let apk = &mut files[0].1;
    let last = apk.len() - 1;
    apk[last] ^= 1;
    repository(files)
}

/// A store with the app, and the APK that it has.
fn store() -> (Server, Vec<u8>) {
    let files = files(&[app(), other_app()]);
    let apk = files[0].1.clone();
    (repository(files), apk)
}

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn packages(run: &Run) -> Vec<Value> {
    let document = run.json();
    assert_eq!(document.as_object().unwrap().len(), 1, "{document}");
    document["packages"].as_array().unwrap().clone()
}

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn statuses(run: &Run) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let packages = packages(run).into_iter();
    packages
        .map(|it| (text(&it["request"]), text(&it["status"])))
        .collect()
}

#[test]
fn a_package_is_downloaded_and_described() {
    let (store, apk) = store();
    let setup = Setup::new(vec![store]);

    let (run, downloaded) = setup.download(&[APP]);

    let path = std::path::Path::new("out").join(NAME);
    assert_eq!(
        run.stdout,
        format!(
            "org.example.app: from first (verified_official), version 1.2\n  \
               version code 7, universal, signed by {}\n  \
               {}\n",
            P256.sha256(),
            path.display()
        )
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(downloaded, [NAME]);
    assert!(setup.read(NAME) == apk);
}

#[test]
fn the_document_has_everything_about_the_files() {
    let (store, apk) = store();
    let setup = Setup::new(vec![repository(files(&[])), store]);

    let (run, _) = setup.download(&[APP, "--format", "json"]);

    assert_eq!(run.code, Some(0), "{run:?}");
    let package = json!({
        "package_id": APP,
        "version_code": 7,
        "version_name": "1.2",
        "split": null,
        "abis": ["universal"],
        "signers": [P256.sha256().to_string()],
        "past_signers": [],
    });
    let path = std::path::Path::new("out").join(NAME.replace("first", "second"));
    assert_eq!(
        packages(&run),
        [json!({
            "request": APP,
            "status": "ok",
            "source": "second",
            "package_id": APP,
            "version_name": "1.2",
            "trust_level": "verified_official",
            "signer_check": { "status": "vouched" },
            "variants": [{
                "package": package,
                "files": [{
                    "path": path.to_str().unwrap(),
                    "kind": "apk",
                    "size": apk.len(),
                    "sha256": format!("sha256:{}", sha256(&apk)),
                    "signature": "file",
                    "package": package,
                }],
            }],
            "passed_over": [{
                "source": "first",
                "outcome": "unavailable",
                "error": {
                    "kind": "not_found",
                    "message": "package org.example.app not found",
                },
            }],
        })]
    );
}

#[test]
fn a_version_can_be_requested() {
    let old = Apk {
        version_code: 3,
        version_name: Some(common::apk::Value::Text("1.0")),
        ..app()
    };
    let setup = Setup::with_apks(&[app(), old]);
    for request in ["org.example.app@1.0", "org.example.app@code:3"] {
        let (run, downloaded) = setup.download(&[request, "--overwrite"]);

        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(downloaded, ["org.example.app-1.0-3-universal-first.apk"]);
        assert!(run.stdout.starts_with(&format!(
            "{request}: from first (verified_official), version 1.0\n"
        )));
    }

    let (run, _) = setup.download(&["org.example.app@2.0"]);
    assert_eq!(run.code, Some(3));
    assert_eq!(
        run.stderr,
        "error: org.example.app@2.0: no store is known to have it: first (version not found)\n"
    );
}

#[test]
fn the_package_knows_its_version_better_than_the_store() {
    let files = files_with_names(&[app()], |_| Some("2.0"));
    let setup = Setup::new(vec![repository(files)]);

    let (run, _) = setup.download(&[APP]);

    assert!(
        run.stdout
            .starts_with("org.example.app: from first (verified_official), version 1.2\n"),
        "{run:?}"
    );
}

#[test]
fn an_unknown_package_is_not_found() {
    let setup = Setup::with_apks(&[app()]);

    let (text, downloaded) = setup.download(&["org.example.unknown"]);
    let (json, _) = setup.download(&["org.example.unknown", "--format", "json"]);

    assert_eq!(text.code, Some(3));
    assert_eq!(text.stdout, "");
    let message = "error: org.example.unknown: no store is known to have it: first (not found)\n";
    assert_eq!(text.stderr, message);
    assert!(downloaded.is_empty());
    assert_eq!(json.code, Some(3));
    assert_eq!(json.stderr, message);
    let package = &packages(&json)[0];
    assert_eq!(package["status"], "failed");
    assert_eq!(package["cause"], "not_found");
    assert_eq!(package["passed_over"][0]["source"], "first");
}

#[test]
fn a_package_of_somebody_else_is_rejected() {
    let setup = Setup::with_apks(&[foreign()]);
    let mine = setup.file("mine.apk", app().build());
    let signer = P256.sha256().to_string();
    for pin in [
        ["--expected-signer", &signer],
        ["--match-signer", mine.to_str().unwrap()],
    ] {
        let (run, downloaded) = setup.download(&[&[APP], &pin[..]].concat());

        assert_eq!(run.code, Some(3), "{run:?}");
        assert_eq!(run.stdout, "");
        assert!(
            run.stderr.contains(
                "error: org.example.app: REJECTED: what a store delivered was refused, and no other store \
                 is known to have it: first (REJECTED: signature mismatch)\n"
            ),
            "{run:?}"
        );
        assert!(downloaded.is_empty(), "{downloaded:?}");
    }

    let (run, _) = setup.download(&[APP, "--expected-signer", &signer, "--format", "json"]);
    assert_eq!(run.code, Some(3));
    let package = &packages(&run)[0];
    assert_eq!(package["cause"], "rejected");
    assert_eq!(package["passed_over"][0]["outcome"], "rejected");
    let error = &package["passed_over"][0]["error"];
    assert_eq!(error["kind"], "signature_mismatch");

    let signer = P521.sha256().to_string();
    let (run, downloaded) = setup.download(&[APP, "--expected-signer", &signer]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(downloaded.len(), 1);
}

/// This is also the test that the warnings of the library are shown at all.
#[test]
fn the_failure_of_a_store_is_always_a_warning_on_stderr() {
    for (first, warning) in [
        (
            broken(Reply::challenge()),
            "warning: a store failed source=\"first\" app_id=org.example.app \
             error=\"blocked by the anti-bot protection of the store\"\n",
        ),
        (
            tampered(),
            "warning: refused what a store delivered source=\"first\" app_id=org.example.app \
             error=\"checksum mismatch: ",
        ),
    ] {
        let setup = Setup::new(vec![first, repository(files(&[app()]))]);
        for format in ["text", "json"] {
            for options in [&[][..], &["--quiet"]] {
                let args = [&[APP, "--overwrite", "--format", format], options].concat();

                let (run, downloaded) = setup.download(&args);

                assert_eq!(run.code, Some(0), "{run:?}");
                assert!(run.stderr.starts_with(warning), "{run:?}");
                assert!(!run.stdout.contains("warning"), "{run:?}");
                assert_eq!(downloaded, [NAME.replace("first", "second")]);
                // The warning stays, but nobody needs this.
                let note = "\nnote: org.example.app: passed over first (";
                assert_eq!(run.stderr.contains(note), options.is_empty(), "{run:?}");
                if format == "json" {
                    let package = &packages(&run)[0];
                    assert_eq!(package["passed_over"][0]["source"], "first");
                }
            }
        }
    }
}

#[test]
fn a_broken_store_is_not_a_missing_package() {
    let setup = Setup::new(vec![
        broken(Reply::challenge()),
        repository(files(&[other_app()])),
    ]);

    let (run, _) = setup.download(&[APP, "--format", "json"]);

    assert_eq!(run.code, Some(1));
    let package = &packages(&run)[0];
    assert_eq!(package["cause"], "failed");
    let kinds = [0, 1].map(|at| package["passed_over"][at]["error"]["kind"].clone());
    assert_eq!(kinds, ["blocked_by_anti_bot", "not_found"]);
    assert!(
        run.stderr.contains(
            "error: org.example.app: no store delivered it, and at least one failed: \
             first (failed: blocked by anti bot), second (not found)\n"
        ),
        "{run:?}"
    );
}

#[test]
fn a_batch_goes_on_after_a_failure() {
    let setup = Setup::with_apks(&[app(), other_app()]);
    let list = "# apps\norg.example.unknown\norg.example.app@1.2\n\norg.example.other # too\norg.example.app@1.2\n";
    let file = setup.file("apps.txt", list);
    let args = ["download", "--output-dir", "out", "--batch"];

    let text = setup.run(&[&args, &[file.to_str().unwrap()][..]].concat());
    let json = setup.run_with(
        &[
            &args,
            &[
                "-",
                "--batch-format",
                "plain",
                "--overwrite",
                "--format",
                "json",
            ][..],
        ]
        .concat(),
        list,
    );

    assert_eq!(text.code, Some(2), "{text:?}");
    let first_lines = text.stdout.lines().filter(|line| !line.starts_with(' '));
    assert_eq!(
        first_lines.collect::<Vec<_>>(),
        [
            "org.example.app@1.2: from first (verified_official), version 1.2",
            "org.example.other: from first (verified_official), version 1.2",
        ]
    );
    assert!(
        text.stderr
            .ends_with("\nerror: 1 of 3 packages are missing: 1 not found\n"),
        "{text:?}"
    );
    assert_eq!(setup.downloaded().len(), 2);
    assert_eq!(json.code, Some(2), "{json:?}");
    let expected = [
        ("org.example.unknown", "failed"),
        ("org.example.app@1.2", "ok"),
        ("org.example.other", "ok"),
    ];
    let expected = expected.map(|(request, status)| (request.to_owned(), status.to_owned()));
    assert_eq!(statuses(&json), expected);
}

#[test]
fn a_rejected_package_is_named_at_the_end_too() {
    let setup = Setup::new(vec![tampered()]);

    let (run, _) = setup.download(&["org.example.unknown", APP, "org.example.unknown2"]);

    // Nothing succeeded, and nothing was broken.
    assert_eq!(run.code, Some(3), "{run:?}");
    let last = run.stderr.lines().last().unwrap();
    assert_eq!(
        last,
        "error: 3 of 3 packages are missing: 1 REJECTED (org.example.app), 2 not found"
    );
}

#[test]
fn a_csv_file_can_have_other_columns() {
    let setup = Setup::with_apks(&[app(), other_app()]);
    let file = setup.file("apps", "app;x,release,id\n\"a, b\",9,org.example.app\n");

    let (run, downloaded) = setup.download(&[
        "--batch",
        file.to_str().unwrap(),
        "--batch-format",
        "csv",
        "--csv-package-column",
        "id",
    ]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(downloaded, [NAME]);

    let file = setup.file("apps.CSV", "package,release\norg.example.app,1.3\n");
    let (run, _) = setup.download(&[
        "--batch",
        file.to_str().unwrap(),
        "--csv-version-column",
        "release",
    ]);
    assert_eq!(run.code, Some(3), "{run:?}");
    assert!(run.stderr.contains("error: org.example.app@1.3: "));
}

#[test]
fn a_toml_file_has_options_for_each_package() {
    let arm = Apk {
        package: "org.example.arm",
        abis: &["arm64-v8a"],
        ..app()
    };
    let servers = [files(&[app()]), files(&[app(), other_app(), arm])];
    let setup = Setup::new(servers.map(repository).into());
    let manifest = format!(
        "[[package]]\nid = \"{APP}\"\nsources = [\"second\", \"second\"]\n\
         expected_signer = \"{}\"\n\
         [[package]]\nid = \"org.example.other\"\nsources = [\"second\", \"second\"]\n\
         expected_signer = \"{}\"\n\
         [[package]]\nid = \"org.example.arm\"\nabis = [\"x86\"]\n",
        P256.sha256(),
        P521.sha256()
    );
    let file = setup.file("apps", manifest);

    let args = ["--batch", file.to_str().unwrap(), "--batch-format", "toml"];
    let options = ["--abi", "arm64-v8a", "--format", "json"];
    let (run, downloaded) = setup.download(&[args, options].concat());

    assert_eq!(run.code, Some(2), "{run:?}");
    assert_eq!(downloaded, [NAME.replace("first", "second")]);
    let packages = packages(&run);
    assert_eq!(packages[0]["source"], "second");
    assert_eq!(packages[0]["passed_over"], json!([]));
    assert_eq!(packages[1]["cause"], "rejected");
    // A repeated store is asked once.
    assert_eq!(packages[1]["passed_over"].as_array().unwrap().len(), 1);
    assert_eq!(packages[2]["cause"], "not_found");
    let missing = &packages[2]["passed_over"][1]["error"];
    assert_eq!(missing["kind"], "arch_not_available");
    // Each store is opened once, so its index is requested only once.
    for server in &setup.servers {
        let requests = server.requests();
        let indexes = requests.iter().filter(|path| *path == "/repo/entry.jar");
        assert_eq!(indexes.count(), 1, "{requests:?}");
    }
}

#[test]
fn an_existing_file_is_kept_and_does_not_end_the_batch() {
    let (store, apk) = store();
    let setup = Setup::new(vec![store]);
    std::fs::create_dir(setup.home.path().join("out")).unwrap();
    setup.file(&format!("out/{NAME}"), "mine");

    let (run, downloaded) = setup.download(&[APP, "org.example.other"]);

    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(run.stderr.contains(NAME), "{run:?}");
    assert!(run.stderr.contains(" already exists\n"), "{run:?}");
    assert!(run.stderr.contains("\nhint: --overwrite "), "{run:?}");
    assert_eq!(setup.read(NAME), b"mine");
    assert_eq!(downloaded.len(), 2);

    let (run, _) = setup.download(&[APP, "--quiet"]);
    assert_eq!(run.code, Some(1));
    assert!(!run.stderr.contains("hint"), "{run:?}");

    let (run, _) = setup.download(&[APP, "--overwrite"]);
    assert_eq!(run.code, Some(0));
    assert!(setup.read(NAME) == apk);
}

/// Firefox uses `.part` too, for example.
#[test]
fn a_partial_file_of_another_program_is_left_alone() {
    for extension in ["part", "part.info"] {
        let setup = Setup::with_apks(&[app()]);
        std::fs::create_dir(setup.home.path().join("out")).unwrap();
        let part = format!("{NAME}.{extension}");
        setup.file(&format!("out/{part}"), "mine");

        let (run, downloaded) = setup.download(&[APP, "--overwrite"]);

        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.stderr.contains("\nhint: "), "{run:?}");
        assert!(run.stderr.contains("move it away"), "{run:?}");
        assert!(!run.stderr.contains("--overwrite replaces"), "{run:?}");
        assert_eq!(downloaded, [part.as_str()]);
        assert_eq!(setup.read(&part), b"mine");
    }
}

#[test]
fn a_package_does_not_replace_another_one_of_the_same_run() {
    let (store, apk) = store();
    let setup = Setup::new(vec![store]);
    let args = [APP, "org.example.other", "--overwrite", "--format", "json"];

    let (run, downloaded) =
        setup.download(&[&args[..], &["--filename-template", "{source}/App"]].concat());

    assert_eq!(run.code, Some(2), "{run:?}");
    assert_eq!(packages(&run)[1]["error"]["kind"], "already_exists");
    assert_eq!(downloaded, ["first/App.apk"]);
    assert!(setup.read("first/App.apk") == apk);
}

#[test]
fn every_build_can_be_downloaded() {
    let build = |version_code, abis| Apk {
        version_code,
        abis,
        ..app()
    };
    let setup = Setup::with_apks(&[build(71, &["arm64-v8a"]), build(72, &["x86_64"])]);

    let (one, _) = setup.download(&[APP, "--abi", "x86_64,arm64-v8a"]);
    let (all, downloaded) = setup.download(&[APP, "--all-variants", "--overwrite"]);

    assert!(one.stdout.contains("version code 72, x86_64, "), "{one:?}");
    assert_eq!(all.code, Some(0), "{all:?}");
    assert_eq!(
        downloaded,
        [
            "org.example.app-1.2-71-arm64-v8a-first.apk",
            "org.example.app-1.2-72-x86_64-first.apk",
        ]
    );
    assert_eq!(all.stdout.lines().count(), 5, "{all:?}");
}

/// The repository is from the configuration, so a user name and a password for it are too. The other
/// packages would only fail for the same reason.
#[test]
fn an_error_of_the_account_ends_the_batch() {
    let setup = Setup::new(vec![broken(Reply::error("401 Unauthorized"))]);

    let (run, _) = setup.download(&[APP, "org.example.other", "--format", "json"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    let packages = packages(&run);
    assert_eq!(packages[0]["cause"], "stopped");
    assert_eq!(packages[0]["source"], "first");
    assert_eq!(packages[0]["error"]["kind"], "auth_required");
    assert_eq!(
        packages[1],
        json!({"request": "org.example.other", "status": "not_tried"})
    );
    assert_eq!(setup.servers[0].requests().len(), 1);
    assert!(
        run.stderr
            .ends_with("error: 2 of 2 packages are missing: 1 failed, 1 not tried\n"),
        "{run:?}"
    );
}

#[test]
fn an_error_of_the_account_is_fatal_for_every_order_of_the_packages() {
    let refusing = broken(Reply::error("401 Unauthorized"));
    let setup = Setup::new(vec![repository(files(&[app(), other_app()])), refusing]);
    let [good, bad, next] = [
        (APP, "first"),
        ("org.example.b", "second"),
        ("org.example.other", "first"),
    ]
    .map(|(id, store)| format!("[[package]]\nid = \"{id}\"\nsources = [\"{store}\"]\n"));
    for list in [good.clone() + &bad, good + &bad + &next] {
        let file = setup.file("apps.toml", list);

        let (run, downloaded) = setup.download(&["--overwrite", "--batch", file.to_str().unwrap()]);

        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(downloaded, [NAME]);
    }
}

/// The index of a repository can have many megabytes.
#[test]
fn the_next_run_uses_the_index_of_the_last_one() {
    let setup = Setup::with_apks(&[app()]);

    for _ in 0..2 {
        let (run, _) = setup.download(&[APP, "--overwrite"]);
        assert_eq!(run.code, Some(0), "{run:?}");
    }

    let requests = setup.servers[0].requests();
    let indexes = requests
        .iter()
        .filter(|path| *path == "/repo/index-v2.json");
    assert_eq!(indexes.count(), 1, "{requests:?}");
}

#[test]
fn an_untrusted_store_is_not_even_asked() {
    let setup = Setup::with_apks(&[]);
    let args = [APP, "--sources", "apkpure,taptap"];

    let (run, _) = setup.download(&args);
    assert_eq!(run.code, Some(3), "{run:?}");
    assert_eq!(
        run.stderr,
        "error: org.example.app: no store is known to have it: apkpure (untrusted), taptap (untrusted)\n\
         hint: --allow-untrusted also accepts files from apkpure, taptap\n"
    );

    let (run, _) = setup.download(&[APP, "--min-trust", "verified_official"]);
    assert!(run.stderr.contains("first (not found)"), "{run:?}");
    // Whoever asks for more trust doesn't want to hear how to get less.
    let (run, _) = setup.download(&[&args[..], &["--min-trust", "official_store"]].concat());
    assert_eq!(run.code, Some(3), "{run:?}");
    assert!(!run.stderr.contains("hint"), "{run:?}");
}

/// Nothing is requested before the whole command line and the whole batch are checked.
#[test]
fn a_mistake_is_found_before_the_first_download() {
    let setup = Setup::with_apks(&[app()]);
    let signer = P256.sha256().to_string();
    setup.file("bad.txt", "org.example.app\nexample\n");
    setup.file("source.toml", "[[package]]\nid = \"org.example.app\"\n[[package]]\nid = \"org.example.b\"\nsources = [\"nowhere\"]\n");
    setup.file("good.txt", "org.example.app\n");
    for (args, kind, message) in [
        (&[][..], "usage", "with --batch"),
        (&["example"], "usage", "invalid package ID \"example\""),
        (&["org.example.app@"], "usage", "the version is empty"),
        (
            &[APP, "--batch", "good.txt"],
            "usage",
            "cannot be used with",
        ),
        (&["--batch", "missing.txt"], "io", "can't open missing.txt"),
        (
            &["--batch", "bad.txt"],
            "usage",
            "bad.txt: line 2: invalid package ID \"example\"",
        ),
        (
            &["--batch", "source.toml"],
            "invalid_config",
            "unknown store \"nowhere\"",
        ),
        (
            &["--batch", "good.txt", "--csv-package-column", "a"],
            "usage",
            "are for a CSV file",
        ),
        (
            &["--batch", "good.txt", "--csv-version-column", "a"],
            "usage",
            "are for a CSV file",
        ),
        (&[APP, "--batch-format", "csv"], "usage", "need --batch"),
        (&[APP, "--csv-version-column", "a"], "usage", "need --batch"),
        (
            &["--batch", "good.txt", "--expected-signer", &signer],
            "usage",
            "are for a single package",
        ),
        (
            &[APP, "org.example.b", "--match-signer", "good.txt"],
            "usage",
            "are for a single package",
        ),
        (&[APP, "--match-signer", "good.txt"], "parse", "good.txt: "),
        (
            &[APP, "--filename-template", "{app}"],
            "usage",
            "unknown placeholder",
        ),
        (
            &[APP, "--allow-untrusted", "--min-trust", "official_store"],
            "usage",
            "cannot be used with",
        ),
        (&[APP, "--min-trust", "high"], "usage", "verified_official"),
        (
            &[APP, "--ignore-signer-mismatch", "--require-known-signer"],
            "usage",
            "cannot be used with",
        ),
        (
            &[
                APP,
                "--ignore-signer-mismatch",
                "--expected-signer",
                &signer,
            ],
            "usage",
            "cannot be used with",
        ),
        (
            &[
                APP,
                "--ignore-signer-mismatch",
                "--match-signer",
                "good.txt",
            ],
            "usage",
            "cannot be used with",
        ),
        (&[APP, "--abi", "arm"], "usage", "unknown ABI \"arm\""),
        (&[APP, "--region", "Germany"], "usage", "invalid country"),
        (&[APP, "--locale", "german"], "usage", "invalid locale"),
        (
            &[APP, "--sources", "first,nowhere"],
            "invalid_config",
            "unknown store \"nowhere\"",
        ),
        (
            &[APP, "--sources", ""],
            "invalid_config",
            "unknown store \"\"",
        ),
    ] {
        let (run, downloaded) = setup.download(&[args, &["--format", "json"]].concat());

        assert_eq!(run.code, Some(1), "{args:?}: {run:?}");
        let error = &run.json()["error"];
        assert_eq!(error["kind"], kind, "{args:?}: {error}");
        assert!(run.stderr.contains(message), "{args:?}: {run:?}");
        assert!(downloaded.is_empty(), "{args:?}");
    }
    assert!(setup.servers[0].requests().is_empty());
}

#[test]
fn a_repository_vouches_for_the_signer_even_if_google_play_is_not_asked() {
    for lookup in ["true", "false"] {
        let setup = Setup::with_apks(&[app()]);
        let mut command = setup.command(&["download", APP, "--require-known-signer"]);
        command.env("APKHAUL_SIGNERS_GOOGLE_PLAY", lookup);

        let run = common::run(command, "");

        assert_eq!(run.code, Some(0), "{run:?}");
    }
}

#[test]
fn damaged_local_list_of_signers_is_an_error_before_any_request() {
    let setup = Setup::with_apks(&[app()]);
    // On every system, this is where the program keeps its data in a test.
    let dir = setup.home.path().join("apkhaul");
    let list = dir.join("signers.bin");
    std::fs::create_dir(dir).unwrap();
    std::fs::write(&list, [b'a'; 100]).unwrap();

    let (run, downloaded) = setup.download(&[APP, "--format", "json"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(run.json()["error"]["kind"], "signature_mismatch");
    let path = list.to_str().unwrap();
    assert!(run.stderr.contains(path), "{run:?}");
    assert!(run.stderr.contains("apkhaul signers update"), "{run:?}");
    assert!(downloaded.is_empty());
    assert!(setup.servers[0].requests().is_empty());
}

#[test]
fn one_signer_is_enough_for_two_versions_of_a_package() {
    let setup = Setup::with_apks(&[app()]);
    let signer = P256.sha256().to_string();

    let (run, _) = setup.download(&[
        "org.example.app@1.2",
        "org.example.app@1.3",
        "--expected-signer",
        &signer,
    ]);

    assert_eq!(run.code, Some(2), "{run:?}");
}

#[test]
fn details_are_shown_on_request() {
    let setup = Setup::with_apks(&[]);

    let (short, _) = setup.download(&[APP]);
    let (long, _) = setup.download(&[APP, "-v"]);

    assert!(!short.stderr.contains("debug: "), "{short:?}");
    assert!(
        long.stderr
            .contains("debug: a store can't deliver source=\"first\""),
        "{long:?}"
    );
}
