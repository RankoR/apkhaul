//! The progress, on a pseudo terminal.

use super::{APP, app};
use crate::common::repo::{Reply, Setup, files, repository};
use crate::common::terminal::{Terminal, screen};

fn show(setup: &Setup, options: &[&str]) -> String {
    let args = [&["download", APP, "--overwrite"], options].concat();
    let (status, shown) = Terminal::open().run(setup.command(&args));
    assert_eq!(status.code(), Some(0), "{shown:?}");
    shown
}

fn setup() -> Setup {
    let broken = super::broken(Reply::challenge());
    Setup::new(vec![broken, repository(files(&[app()]))])
}

#[test]
fn the_progress_leaves_nothing_between_the_lines() {
    let shown = show(&setup(), &[]);

    for step in [
        "org.example.app: asking first",
        "org.example.app: asking second",
        "org.example.app from second",
    ] {
        assert!(shown.contains(step), "{step}: {shown:?}");
    }
    // The default style of the library.
    assert!(!shown.contains('░'), "{shown:?}");
    let starts = [
        "warning: a store failed ",
        "note: org.example.app: passed over ",
        "org.example.app: from second ",
        "  version code 7, ",
        "  ./org.example.app-1.2-7-universal-second.apk",
        "",
    ];
    let lines = screen(&shown);
    assert_eq!(lines.len(), starts.len(), "{lines:#?}");
    for (line, start) in lines.iter().zip(starts) {
        assert!(line.starts_with(start), "{lines:#?}");
    }
    assert_eq!(lines[5], "");
}

#[test]
fn there_is_no_progress_if_nobody_wants_it() {
    let setup = setup();
    for options in [&["--quiet"][..], &["--format", "json"]] {
        let shown = show(&setup, options);

        assert!(!shown.contains("asking"), "{shown:?}");
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(shown.contains("warning: a store failed "), "{shown:?}");
    }
}
