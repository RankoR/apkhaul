//! `apkhaul sources`

// `common::apk` is a file of the library and finds this there as `crate::model`.
use apkhaul_core::model;
use serde_json::{Value, json};

#[cfg(test)]
mod common;

use common::repo::{Server, Setup, files, repository};
use common::{apkhaul, command, run};

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn ids(document: &Value, is_active: bool) -> Vec<&str> {
    let sources = document["sources"].as_array().unwrap().iter();
    sources
        .filter(|source| source["active"] == is_active)
        .map(|source| source["id"].as_str().unwrap())
        .collect()
}

#[expect(
    clippy::unwrap_used,
    reason = "clippy doesn't see that a helper of an integration test is test code"
)]
fn source<'a>(document: &'a Value, id: &str) -> &'a Value {
    let mut sources = document["sources"].as_array().unwrap().iter();
    sources.find(|source| source["id"] == id).unwrap()
}

#[test]
fn the_default_order_is_shown() {
    let run = apkhaul(&["sources", "--format", "json"]);

    assert_eq!(run.code, Some(0), "{run:?}");
    let document = run.json();
    let active = ids(&document, true);
    assert_eq!(active[..3], ["f-droid", "izzyondroid", "guardianproject"]);
    assert_eq!(ids(&document, false), ["google-play", "microg", "uptodown"]);
    assert_eq!(source(&document, "google-play")["exclusion"], "no_account");
    assert_eq!(source(&document, "microg")["exclusion"], "other_signer");
    assert_eq!(source(&document, "uptodown")["exclusion"], "terms_of_use");
    // Not official, but trusted.
    let aptoide = source(&document, "aptoide");
    assert_eq!(aptoide["trusted_by_default"], true);
    assert_eq!(aptoide["capabilities"]["vouches_for_signer"], false);
    let apkpure = source(&document, "apkpure");
    assert_eq!(apkpure["trusted_by_default"], false);
    assert_eq!(apkpure["repository"], json!(null));
    assert_eq!(
        source(&document, "f-droid"),
        &json!({
            "id": "f-droid",
            "active": true,
            "trusted_by_default": true,
            "capabilities": {
                "max_trust_level": "verified_official",
                "list_versions": true,
                "version_name": true,
                "version_code": true,
                "vouches_for_signer": true,
            },
            "exclusion": null,
            "repository": {
                "server": "https://f-droid.org",
                "mirrors": [],
                "fingerprint": "sha256:43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab",
            },
        })
    );
}

#[test]
fn people_see_why_a_store_is_not_asked() {
    let text = apkhaul(&["sources"]).stdout;
    let line = |id: &str| text.lines().find(|line| line.starts_with(id)).unwrap();

    assert!(line("f-droid").contains("  yes "), "{text}");
    assert!(line("f-droid").ends_with("  https://f-droid.org"), "{text}");
    assert!(line("apkpure").contains("  only with --allow-untrusted "));
    assert!(line("google-play").contains("  no: needs an account"));
    assert!(line("uptodown").contains("  only if named with --allow-untrusted: its terms "));
    assert!(line("microg").contains("  only if named: signs "));
}

#[test]
fn the_configured_stores_are_shown_without_asking_them() {
    let servers: Vec<Server> = vec![repository(files(&[])), repository(files(&[]))];
    let setup = Setup::new(servers);

    let run = setup.run(&["sources", "--format", "json"]);
    let text = setup.run(&["sources"]).stdout;

    let document = run.json();
    assert_eq!(ids(&document, true), ["first", "second"]);
    assert_eq!(source(&document, "izzyondroid")["exclusion"], json!(null));
    assert!(
        text.contains("  no: not in the configured sources "),
        "{text}"
    );
    for server in &setup.servers {
        assert!(server.requests().is_empty());
    }
}

/// A download would end there, even if the configuration names it.
#[test]
fn a_configured_store_without_its_account_is_not_ready() {
    let home = tempfile::tempdir().unwrap();
    for (account, state) in [
        (&[][..], "no: needs an account"),
        (
            &[("GOOGLE_AAS_TOKEN", "aas_et/hunter2")],
            "no: its AAS token needs an email",
        ),
        (
            &[
                ("GOOGLE_AAS_TOKEN", "aas_et/hunter2"),
                ("GOOGLE_EMAIL", "me@example.org"),
            ],
            "yes",
        ),
        (&[("GOOGLE_AUTH_TOKEN", "hunter2")], "yes"),
    ] {
        let mut command = command(home.path(), &["sources"]);
        command.env("APKHAUL_SOURCES", "google-play");
        command.envs(account.iter().copied());

        let run = run(command, "");

        let line = run.stdout.lines().nth(1).unwrap();
        assert!(line.starts_with("google-play "), "{line}");
        assert!(line.contains(&format!("  {state}")), "{line}");
    }
}

/// The address can have a password or a token in it.
#[test]
fn no_credentials_are_shown() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    let fingerprint = "ab".repeat(32);
    std::fs::write(
        &config,
        format!(
            "[repositories.mine]\n\
             url = \"https://me:hunter2@example.org/hunter2/repo\"\n\
             mirrors = [\"https://me:hunter2@example.com/repo\"]\n\
             fingerprint = \"{fingerprint}\"\n\
             [stores.google-play]\nemail = \"me@example.org\"\naas_token = \"aas_et/hunter2\"\n"
        ),
    )
    .unwrap();
    for format in ["text", "json"] {
        let args = ["sources", "-vv", "--format", format];
        let mut command = command(home.path(), &args);
        command.env("APKHAUL_CONFIG", &config);

        let run = run(command, "");

        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stdout.contains("https://example.org"), "{run:?}");
        for secret in ["hunter2", "me@example.org"] {
            assert!(!run.stdout.contains(secret), "{run:?}");
            assert!(!run.stderr.contains(secret), "{run:?}");
        }
        if format == "json" {
            let document = run.json();
            assert!(ids(&document, true).contains(&"google-play"));
            let mine = &source(&document, "mine")["repository"];
            assert_eq!(mine["server"], "https://example.org");
            assert_eq!(mine["mirrors"], json!(["https://example.com"]));
        }
    }
}
