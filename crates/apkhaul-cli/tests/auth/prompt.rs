//! The question for the token, on a pseudo terminal.

use std::net::TcpListener;
use std::process::Stdio;

use rustix::process::{Pid, Signal, kill_process};

use super::{EMAIL, TOKEN};
use crate::common::command;
use crate::common::terminal::{Terminal, wait_until};

#[test]
fn ctrl_c_ends_the_program_and_leaves_a_usable_terminal() {
    let terminal = Terminal::open();
    let home = tempfile::tempdir().unwrap();
    let mut child = command(home.path(), &["auth", "google-play", EMAIL])
        .stdin(terminal.program.try_clone().unwrap())
        .stderr(terminal.program.try_clone().unwrap())
        .spawn()
        .unwrap();
    terminal.wait_for_question();

    // The terminal of the program is not the one that controls it, so the signal has to be sent.
    kill_process(Pid::from_child(&child), Signal::INT).unwrap();

    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(terminal.has_echo(), "the terminal stays silent");
}

/// The question replaces what Ctrl-C does, also for what comes after it.
#[test]
fn ctrl_c_ends_the_request_too() {
    let mut terminal = Terminal::open();
    let home = tempfile::tempdir().unwrap();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    silent.set_nonblocking(true).unwrap();
    let proxy = format!("http://{}", silent.local_addr().unwrap());
    let args = ["auth", "google-play", EMAIL, "--proxy", &proxy];
    let mut child = command(home.path(), &args)
        .stdin(terminal.program.try_clone().unwrap())
        .stderr(terminal.program.try_clone().unwrap())
        .spawn()
        .unwrap();
    terminal.wait_for_question();
    terminal.write(&format!("{TOKEN}\n"));
    let mut connection = None;
    wait_until("it connects", || {
        connection = silent.accept().ok();
        connection.is_some()
    });

    kill_process(Pid::from_child(&child), Signal::INT).unwrap();

    // If it goes on, it waits for the answer much longer than this does.
    let mut status = None;
    wait_until("it ends", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(130));
}

#[test]
fn the_terminal_does_not_show_the_token() {
    let mut terminal = Terminal::open();
    let home = tempfile::tempdir().unwrap();
    // Nothing listens there anymore.
    let unused = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let proxy = format!("http://{}", unused.unwrap());
    let mut child = command(
        home.path(),
        &["auth", "google-play", EMAIL, "--proxy", &proxy],
    )
    .stdin(terminal.program.try_clone().unwrap())
    .stderr(terminal.program.try_clone().unwrap())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();

    terminal.wait_for_question();
    terminal.write(&format!("{TOKEN}\n"));
    let status = child.wait().unwrap();

    assert!(terminal.has_echo(), "the terminal stays silent");
    let shown = terminal.close();
    // The token was accepted, because the next step is the request.
    assert!(
        shown.starts_with("OAuth token: \r\nerror: the request to "),
        "{shown:?}"
    );
    assert!(!shown.contains(TOKEN), "{shown:?}");
    assert_eq!(status.code(), Some(1));
}

#[test]
fn a_question_that_nobody_would_see_is_an_error() {
    let terminal = Terminal::open();
    let home = tempfile::tempdir().unwrap();

    let output = command(home.path(), &["auth", "google-play", EMAIL])
        .stdin(terminal.program)
        .output()
        .unwrap();

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("error: can't ask for the OAuth token"),
        "{stderr}"
    );
    assert_eq!(output.status.code(), Some(1));
}
