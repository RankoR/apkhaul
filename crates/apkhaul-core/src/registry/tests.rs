use super::{Exclusion, STORE_IDS, active_ids, all_ids, exclusion, open};
use crate::Error;
use crate::config::Config;
use crate::model::TrustLevel;
use crate::tests::server::{Reply, Server, config};
use reqwest::Method;

const DEFAULT: [&str; 9] = [
    "f-droid",
    "izzyondroid",
    "guardianproject",
    "galaxy-store",
    "aptoide",
    "xiaomi-getapps",
    "apkpure",
    "tencent-myapp",
    "taptap",
];

fn with_repositories(toml: &str) -> Config {
    let repository = |id| {
        let fingerprint = "aa".repeat(32);
        format!(
            "[repositories.{id}]\nurl = 'https://{id}.example/repo'\nfingerprint = '{fingerprint}'\n"
        )
    };
    config(&format!(
        "{toml}\n{}{}",
        repository("two"),
        repository("one")
    ))
}

fn opened(config: &Config, ids: &[&str]) -> Vec<String> {
    let sources = open(config, ids, None).unwrap();
    let ids = sources.iter().map(|source| source.store().id().to_owned());
    ids.collect()
}

#[test]
fn debug_output_of_a_source_has_only_its_id() {
    let config = config("network.proxy = 'http://user:secret@proxy.example'");

    let sources = open(&config, &["f-droid"], None).unwrap();

    assert_eq!(format!("{sources:?}"), "[Source(\"f-droid\")]");
}

/// Whatever is in this list isn't compared with Google Play.
#[test]
fn only_signed_repositories_and_google_play_vouch_for_signers() {
    let config = with_repositories("");
    let sources = open(&config, &all_ids(&config), None).unwrap();

    let mut stores: Vec<_> = sources.iter().map(super::Source::store).collect();
    stores.retain(|store| store.capabilities().vouches_for_signer);
    let ids: Vec<_> = stores.into_iter().map(crate::store::Store::id).collect();

    let expected = [
        "f-droid",
        "izzyondroid",
        "guardianproject",
        "one",
        "two",
        "google-play",
        "microg",
    ];
    assert_eq!(ids, expected);
}

#[test]
fn default_order_has_the_stores_that_need_nothing() {
    assert_eq!(active_ids(&config("")), DEFAULT);
}

#[test]
fn added_repositories_follow_the_built_in_ones() {
    let config = with_repositories("");

    let ids = active_ids(&config);

    assert_eq!(ids[..3], DEFAULT[..3]);
    assert_eq!(ids[3..5], ["one", "two"]);
    assert_eq!(ids[5..], DEFAULT[3..]);
    assert_eq!(all_ids(&config).len(), STORE_IDS.len() + 2);
}

#[test]
fn changed_built_in_repository_keeps_its_place() {
    let config = config("[repositories.f-droid]\nurl = 'https://mirror.example/repo'");

    assert_eq!(active_ids(&config), DEFAULT);
    assert_eq!(all_ids(&config), STORE_IDS);
}

#[test]
fn google_play_is_asked_by_default_if_there_is_a_token() {
    for token in ["aas_token = 'a'", "auth_token = 'a'"] {
        let ids = active_ids(&config(&format!("[stores.google-play]\n{token}")));
        assert_eq!(ids[5], "google-play");
        assert_eq!(ids.len(), DEFAULT.len() + 1);
    }
    let without = config("[stores.google-play]\nemail = 'user@example.org'");
    assert_eq!(active_ids(&without), DEFAULT);
    let reason = exclusion(&without, "google-play");
    assert_eq!(reason, Some(Exclusion::NoAccount));
}

#[test]
fn some_stores_are_asked_only_if_somebody_names_them() {
    let config = config("");
    for (id, reason) in [
        ("uptodown", Exclusion::TermsOfUse),
        ("microg", Exclusion::OtherSigner),
    ] {
        assert_eq!(exclusion(&config, id), Some(reason));
        assert_eq!(opened(&config, &[id]), [id]);
    }
    assert_eq!(exclusion(&config, "f-droid"), None);
}

#[test]
fn configured_order_replaces_the_default_one() {
    let config = config("sources = ['uptodown', 'f-droid']");

    assert_eq!(active_ids(&config), ["uptodown", "f-droid"]);
}

#[test]
fn every_store_can_be_opened_by_its_id() {
    let config = with_repositories("");
    let ids = all_ids(&config);
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();

    assert_eq!(opened(&config, &ids), ids);
}

#[test]
fn stores_below_the_default_trust_level_are_those_in_the_documentation() {
    let sources = open(&config(""), &STORE_IDS, None).unwrap();

    let untrusted = sources.iter().map(|source| source.store());
    let untrusted = untrusted
        .filter(|store| store.capabilities().max_trust_level < TrustLevel::DEFAULT_MINIMUM);
    let ids: Vec<_> = untrusted.map(|store| store.id()).collect();
    assert_eq!(ids, ["apkpure", "tencent-myapp", "taptap", "uptodown"]);
}

#[test]
fn repeated_id_counts_once() {
    let ids = opened(&config(""), &["aptoide", "f-droid", "aptoide"]);

    assert_eq!(ids, ["aptoide", "f-droid"]);
}

#[test]
fn unknown_id_is_an_error_that_names_the_known_ones() {
    let result = open(&with_repositories(""), &["aptoide", "f-driod"], None);

    let Err(Error::InvalidConfig(message)) = result else {
        panic!("{result:?}");
    };
    assert!(message.contains("\"f-driod\""), "{message}");
    for id in STORE_IDS.iter().chain(&["one", "two"]) {
        assert!(message.contains(id), "{message}");
    }
}

#[test]
fn options_of_other_stores_do_not_matter() {
    let config = config("[stores.galaxy-store]\nmcc = 'x'\n[stores.google-play]\nlocale = '?'");

    assert_eq!(opened(&config, &["aptoide"]), ["aptoide"]);
    for id in ["galaxy-store", "google-play"] {
        let result = open(&config, &[id], None);
        assert!(
            matches!(result, Err(Error::InvalidConfig(_))),
            "{id}: {result:?}"
        );
    }
}

#[test]
fn opening_stores_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");

    open(&config(""), &STORE_IDS, Some(&cache)).unwrap();

    assert!(!cache.exists());
}

#[tokio::test]
async fn files_are_requested_with_the_options_of_the_store() {
    let proxy = Server::start(|_, _| Reply::new(200, "file")).await;
    let config = config(&format!("[stores.aptoide]\nproxy = '{}'", proxy.url("")));

    let sources = open(&config, &["aptoide"], None).unwrap();

    let url = "http://store.example/app.apk".parse().unwrap();
    let client = &sources[0].client;
    let request = client.request(Method::GET, url);
    assert_eq!(client.fetch(request, 10).await.unwrap().body, b"file");
    let request = &proxy.requests()[0];
    assert_eq!(request.line, "GET http://store.example/app.apk");
}
