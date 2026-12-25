use std::process::{Command, Output};

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn apkhaul(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_apkhaul"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn version_names_the_command() {
    let output = apkhaul(&["--version"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        concat!("apkhaul ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn bare_command_prints_help_and_fails() {
    let output = apkhaul(&[]);

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
}

#[test]
fn unknown_argument_fails_without_touching_stdout() {
    let output = apkhaul(&["--no-such-flag"]);

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("--no-such-flag")
    );
}
