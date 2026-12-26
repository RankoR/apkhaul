//! `apkhaul auth`

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;

#[cfg(test)]
mod common;
#[cfg(test)]
#[cfg(unix)]
#[path = "auth/prompt.rs"]
mod prompt;

use common::{Run, apkhaul, command, run};

const EMAIL: &str = "someone@example.org";
const TOKEN: &str = "oauth2_4/secret-token";

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn auth(options: &[&str], stdin: impl AsRef<[u8]>) -> Run {
    let home = tempfile::tempdir().unwrap();
    let args = [&["auth", "google-play", EMAIL], options].concat();
    run(command(home.path(), &args), stdin)
}

fn assert_secret(run: &Run, secret: &str) {
    assert!(!run.stdout.contains(secret), "{run:?}");
    assert!(!run.stderr.contains(secret), "{run:?}");
}

/// The store has a fixed address, so a proxy that refuses to connect stands in for the network.
#[test]
fn the_token_goes_from_stdin_to_google_through_the_proxy() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let proxy = format!("http://{address}");
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
        let request = lines.next().unwrap();
        // The rest of the headers
        lines.find(String::is_empty).unwrap();
        let answer = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
        (&stream).write_all(answer).unwrap();
        request
    });

    let options = ["--proxy", &proxy, "--format", "json", "-vv"];
    let run = auth(&options, format!("{TOKEN}\r\n"));
    // Without this, the server would wait forever if the program didn't connect.
    let _ = TcpStream::connect(address);

    let request = server.join().unwrap();
    assert_eq!(request, "CONNECT android.clients.google.com:443 HTTP/1.1");
    assert_eq!(run.code, Some(1));
    assert_eq!(run.json()["error"]["kind"], "http");
    assert_secret(&run, TOKEN);
}

#[test]
fn a_malformed_token_is_not_repeated() {
    let too_long = "secret".repeat(20_000);
    for (stdin, message) in [
        ("", "the OAuth token is malformed: "),
        ("\n", "the OAuth token is malformed: "),
        ("secret token\n", "the OAuth token is malformed: "),
        (&too_long, "the OAuth token is too long"),
    ] {
        let run = auth(&["--format", "json"], stdin);
        assert_eq!(run.code, Some(1), "{message}");
        let error = &run.json()["error"];
        assert_eq!(error["kind"], "usage", "{message}");
        let actual = error["message"].as_str().unwrap();
        assert!(actual.starts_with(message), "{actual}");
        assert_secret(&run, "secret");
    }
}

#[test]
fn a_token_that_can_not_be_read_is_an_error() {
    let run = auth(&["--format", "json"], b"\xff\n");

    assert_eq!(run.code, Some(1));
    let error = &run.json()["error"];
    assert_eq!(error["kind"], "io");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.starts_with("can't read the OAuth token: "),
        "{message}"
    );
}

#[test]
fn the_token_is_no_argument() {
    for args in [
        &["google-play", EMAIL, TOKEN][..],
        &["google-play", EMAIL, "--", TOKEN],
        &["google-play", EMAIL, "--token", TOKEN],
        &["google-play", EMAIL, &format!("--token={TOKEN}")],
        &[TOKEN],
    ] {
        let run = apkhaul(&[&["auth", "--format", "json"], args].concat());

        assert_eq!(run.code, Some(1));
        assert_eq!(run.json()["error"]["kind"], "usage");
        assert!(
            run.stderr.contains("the OAuth token is read from"),
            "{run:?}"
        );
        // Whatever repeats an argument would also get it into the log of a script.
        assert_secret(&run, TOKEN);
    }

    // Other commands say what is wrong, even if an argument looks like this command.
    let run = apkhaul(&["verify", "auth", "--bad"]);
    assert!(run.stderr.contains("'--bad'"), "{run:?}");
}

/// On Windows it is `apkhaul.exe`, for example.
#[cfg(unix)]
#[test]
fn the_token_is_no_argument_whatever_the_program_is_called() {
    use std::os::unix::process::CommandExt;

    let home = tempfile::tempdir().unwrap();
    let mut command = command(home.path(), &["auth", "google-play", EMAIL, TOKEN]);
    command.arg0("apkhaul.exe");

    let run = run(command, "");

    assert!(
        run.stderr.contains("the OAuth token is read from"),
        "{run:?}"
    );
    assert_secret(&run, TOKEN);
}

#[test]
fn a_malformed_proxy_is_not_repeated() {
    let run = auth(&["--proxy", "ftp://me:hunter2@proxy.example.org"], TOKEN);

    assert_eq!(run.code, Some(1));
    assert!(
        run.stderr.starts_with("error: --proxy: a proxy must be"),
        "{run:?}"
    );
    assert_secret(&run, "hunter2");
}

#[test]
fn a_broken_configuration_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[network]\nprxy = \"http://localhost\"\n").unwrap();

    let options = ["--format", "json", "--config", file.to_str().unwrap()];
    let run = auth(&options, TOKEN);

    assert_eq!(run.code, Some(1));
    let error = &run.json()["error"];
    assert_eq!(error["kind"], "invalid_config");
    assert!(
        error["message"].as_str().unwrap().contains("prxy"),
        "{run:?}"
    );
}
