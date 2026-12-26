//! `apkhaul search`

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;

#[cfg(test)]
mod common;

use common::repo::{Reply, Server, Setup};

/// Runs a search that gets to Google Play only through a proxy, which refuses to connect. Returns what
/// the proxy was asked for too.
fn search(args: &[&str]) -> (common::Run, Vec<String>) {
    let setup = Setup::new(vec![Server::start(|_| Reply::error("502 Bad Gateway"))]);
    let proxy = setup.servers[0].address();
    let run = setup.run(&[&["search", "--proxy", &proxy], args].concat());
    (run, setup.servers[0].requests())
}

#[test]
fn a_failed_search_is_not_an_empty_list() {
    let (run, requests) = search(&["two", "words", "--format", "json"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    let document = run.json();
    assert_eq!(document["error"]["kind"], "http", "{document}");
    assert!(document.get("results").is_none(), "{document}");
    assert!(
        run.stderr
            .starts_with("error: the request to Google Play failed"),
        "{run:?}"
    );
    assert!(!requests.is_empty());
    assert!(
        requests.iter().all(|it| it == "play.google.com:443"),
        "{requests:?}"
    );
}

#[test]
fn a_mistake_is_found_before_a_request() {
    for (args, message) in [
        (&[][..], "required arguments were not provided"),
        (&["  "], "the name of the app is empty"),
        (&["app", "--limit", "0"], "0 is not in 1..=250"),
        (&["app", "--limit", "251"], "251 is not in 1..=250"),
        (&["app", "--locale", "german"], "invalid locale \"german\""),
        (
            &["app", "--region", "Germany"],
            "invalid country \"Germany\"",
        ),
    ] {
        let (run, requests) = search(&[args, &["--format", "json"]].concat());

        assert_eq!(run.code, Some(1), "{args:?}: {run:?}");
        assert_eq!(run.json()["error"]["kind"], "usage", "{args:?}");
        assert!(run.stderr.contains(message), "{args:?}: {run:?}");
        assert!(requests.is_empty(), "{args:?}: {requests:?}");
    }
}
