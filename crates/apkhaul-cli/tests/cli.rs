//! What all commands have in common.

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;

#[cfg(test)]
mod common;

use common::apkhaul;
#[cfg(test)]
#[cfg(target_os = "linux")]
use common::command;

#[test]
fn help_and_version_succeed() {
    let version = apkhaul(&["--version"]);
    assert_eq!(version.code, Some(0));
    assert_eq!(
        version.stdout.trim_end(),
        concat!("apkhaul ", env!("CARGO_PKG_VERSION"))
    );

    for args in [&["--help"][..], &["verify", "--help"], &["help", "auth"]] {
        let help = apkhaul(args);
        assert_eq!(help.code, Some(0), "{args:?}");
        assert!(help.stdout.contains("Usage: apkhaul"), "{args:?}");
        assert_eq!(help.stderr, "", "{args:?}");
    }
}

#[test]
fn the_help_has_the_exit_codes() {
    assert!(
        apkhaul(&["--help"])
            .stdout
            .contains("Exit codes:\n  0  success\n")
    );
}

#[test]
fn bare_command_prints_help_and_fails() {
    let run = apkhaul(&[]);

    assert_eq!(run.code, Some(1));
    assert_eq!(run.stdout, "");
    assert!(run.stderr.contains("Usage:"), "{run:?}");
}

#[test]
fn a_usage_error_does_not_touch_stdout() {
    for args in [
        &["--no-such-flag"][..],
        &["verify"],
        &["no-such-command"],
        &["--format", "xml", "verify", "a.apk"],
        &["verify", "a.apk", "b.apk", "--", "--format=json"],
    ] {
        let run = apkhaul(args);
        assert_eq!(run.code, Some(1), "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert!(run.stderr.starts_with("error: "), "{args:?}: {run:?}");
    }
}

#[test]
fn a_usage_error_is_a_document_if_json_is_wanted() {
    for args in [
        &["--format", "json", "verify", "a.apk", "--no-such-flag"][..],
        &["--no-such-flag", "verify", "a.apk", "--format=json"],
        &["verify", "--no-such-flag", "--format", "json"],
        &[
            "verify",
            "a.apk",
            "--no-such-flag",
            "--format",
            "json",
            "--",
            "b",
        ],
    ] {
        let run = apkhaul(args);
        assert_eq!(run.code, Some(1), "{args:?}");
        let error = &run.json()["error"];
        assert_eq!(error["kind"], "usage", "{args:?}");
        assert_eq!(
            error["message"], "unexpected argument '--no-such-flag' found",
            "{args:?}"
        );
        assert!(run.stderr.contains("--no-such-flag"), "{args:?}: {run:?}");
    }
}

#[test]
fn a_missing_command_is_an_error_with_a_reason() {
    for (args, reason) in [
        (&["--format", "json", "auth"][..], "no command is given"),
        (&["--format=json"], "requires a subcommand"),
    ] {
        let run = apkhaul(args);
        assert_eq!(run.code, Some(1), "{args:?}");
        let message = &run.json()["error"]["message"];
        assert!(message.as_str().unwrap().contains(reason), "{message}");
    }
}

#[test]
fn a_mistake_in_the_configuration_is_an_error_of_every_command() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.toml");
    for option in [
        ["--config", missing.to_str().unwrap()],
        ["--proxy", "ftp://proxy.example.org"],
    ] {
        let run = apkhaul(&[&["verify", "missing.apk"], &option[..]].concat());

        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(!run.stderr.contains("missing.apk"), "{run:?}");
    }
}

#[test]
fn an_error_can_not_drive_the_terminal() {
    let run = apkhaul(&["verify", "\u{1b}[2J\u{9b}\nerror.apk"]);

    assert!(
        run.stderr.contains("\u{fffd}[2J\u{fffd}\u{fffd}error.apk"),
        "{run:?}"
    );
    assert_eq!(run.stderr.matches(char::is_control).count(), 1, "{run:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_help_that_can_not_be_written_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    for args in ["--help", "--version"] {
        let output = command(home.path(), &[args])
            .stdout(std::fs::File::create("/dev/full").unwrap())
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(1), "{args}");
    }
}
