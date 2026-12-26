//! Helpers shared by the integration tests.

#![allow(dead_code, reason = "no test uses all of it")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

#[path = "../../../apkhaul-core/src/tests/apk.rs"]
pub mod apk;
pub mod repo;
#[cfg(unix)]
pub mod terminal;
#[path = "../../../apkhaul-core/src/tests/zip.rs"]
pub mod zip;

/// What the program printed and how it ended.
#[derive(Debug)]
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    /// The document on stdout, which must have nothing else.
    pub fn json(&self) -> Value {
        assert_eq!(self.stdout.matches('\n').count(), 1, "{self:?}");
        serde_json::from_str(&self.stdout).unwrap()
    }
}

/// The program without the environment and the configuration of whoever runs the tests. `home` gets
/// what it stores.
pub fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_apkhaul"));
    command.args(args);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        let is_ours = upper.starts_with("APKHAUL_") || upper.starts_with("GOOGLE_");
        if is_ours || upper.ends_with("_PROXY") {
            command.env_remove(name);
        }
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
    ] {
        command.env(name, home);
    }
    command
}

/// Runs a command that gets this on stdin.
pub fn run(mut command: Command, stdin: impl AsRef<[u8]>) -> Run {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It fails if the program ends without reading it.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_ref());
    let output = child.wait_with_output().unwrap();
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

pub fn apkhaul(args: &[&str]) -> Run {
    let home = tempfile::tempdir().unwrap();
    run(command(home.path(), args), "")
}
