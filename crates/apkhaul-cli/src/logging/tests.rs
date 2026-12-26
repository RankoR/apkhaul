use std::sync::{Arc, Mutex};

use super::subscriber;

/// What is shown of a few events.
fn shown(verbose: u8) -> Vec<String> {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let collected = Arc::clone(&lines);
    let subscriber = subscriber(verbose, move |label, message| {
        let mut lines = collected.lock().unwrap();
        lines.push(format!("{label}: {message}"));
    });
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target: "apkhaul_core::stores", count = 2, error = "a b", mirror = %"x", "using {}", 1);
        tracing::error!(target: "apkhaul_core", "broken");
        tracing::debug!(target: "apkhaul_core::http", "retrying");
        tracing::trace!(target: "apkhaul", "detail");
        tracing::error!(target: "reqwest::connect", "Authorization: secret");
        tracing::warn!(target: "rustls", "secret");
        tracing::debug!(target: "hyper_util::client", "secret");
    });
    let lines = lines.lock().unwrap();
    lines.clone()
}

#[test]
fn warnings_of_the_library_are_shown_and_more_on_request() {
    let warnings = [
        "warning: using 1 count=2 error=\"a b\" mirror=x",
        "error: broken",
    ];

    assert_eq!(shown(0), warnings);
    assert_eq!(shown(1), [&warnings[..], &["debug: retrying"]].concat());
    let all = [&warnings[..], &["debug: retrying", "trace: detail"]].concat();
    assert_eq!(shown(2), all);
    assert_eq!(shown(u8::MAX), all);
}
