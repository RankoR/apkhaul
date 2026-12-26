//! The comparison of the signer with the one that Google Play shows.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::Notify;

use super::{Setup, Stub, http_error, not_found, package, release, request, variant};
use crate::model::{ArtifactKind, Checksum, PackageId, TrustLevel};
use crate::resolver::{
    Cause, Outcome, PackageRequest, ResolverError, SignerCheck, SignerPin, SignerPolicy,
};
use crate::signers::{SignerLookup, SignerSource};
use crate::tests::apk::{
    Apk, Key, P256, P384, PROOF_OF_ROTATION, RSA, SchemeSigner, V2, V3, proof_of_rotation,
};
use crate::tests::server::Reply;
use crate::{Error, Result};

type Answer = Box<dyn Fn() -> Result<Vec<Checksum>> + Send + Sync>;

/// Google Play, or the local list, with an answer from a test.
struct Play {
    source: SignerSource,
    answer: Answer,
    lookups: AtomicUsize,
    /// An answer waits for it, if there is one.
    gate: Option<Arc<Notify>>,
}

impl std::fmt::Debug for Play {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Play")
    }
}

#[async_trait]
impl SignerLookup for Play {
    fn source(&self) -> SignerSource {
        self.source
    }

    async fn signers(&self, app: &PackageId) -> Result<Vec<Checksum>> {
        assert_eq!(*app, package());
        self.lookups.fetch_add(1, Ordering::Relaxed);
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        (self.answer)()
    }
}

impl Play {
    fn new(answer: impl Fn() -> Result<Vec<Checksum>> + Send + Sync + 'static) -> Self {
        Self {
            source: SignerSource::GooglePlay,
            answer: Box::new(answer),
            lookups: AtomicUsize::new(0),
            gate: None,
        }
    }

    fn lookups(&self) -> usize {
        self.lookups.load(Ordering::Relaxed)
    }
}

/// Lets the resolver ask Google Play, which shows these keys.
fn shows(setup: &mut Setup, keys: &[&Key]) -> Arc<Play> {
    let known: Vec<_> = keys.iter().map(|key| key.sha256()).collect();
    answers(setup, move || Ok(known.clone()))
}

fn answers(
    setup: &mut Setup,
    answer: impl Fn() -> Result<Vec<Checksum>> + Send + Sync + 'static,
) -> Arc<Play> {
    let play = Arc::new(Play::new(answer));
    setup.signers = vec![play.clone()];
    play
}

/// Puts a local list before the other lookups. It has these keys for the app, or doesn't have the app if
/// there are none.
fn lists(setup: &mut Setup, keys: &[&Key]) {
    let known: Vec<_> = keys.iter().map(|key| key.sha256()).collect();
    let answer = move || {
        let is_known = !known.is_empty();
        is_known.then(|| known.clone()).ok_or_else(not_found)
    };
    let list = Play {
        source: SignerSource::LocalList,
        ..Play::new(answer)
    };
    setup.signers.insert(0, Arc::new(list));
}

/// Whether the signer is the one from there.
fn is_match(check: &SignerCheck, expected: SignerSource) -> bool {
    matches!(check, SignerCheck::Match { source } if *source == expected)
}

fn with_policy(signer_policy: SignerPolicy) -> PackageRequest {
    PackageRequest {
        signer_policy,
        ..request()
    }
}

/// The app, signed with this key.
fn signed_with(key: &'static Key, algorithm: u32) -> Apk {
    Apk {
        signatures: vec![(V2, vec![SchemeSigner::v2(key, algorithm)])],
        ..Apk::default()
    }
}

/// The app after the developer has replaced RSA with P-256.
fn rotated() -> Apk {
    let proof = proof_of_rotation(&[(&RSA, 0x0103), (&P256, 0x0201)]);
    let signer = SchemeSigner::v3(&P256, 0x0201).with_attribute(PROOF_OF_ROTATION, proof);
    Apk {
        signatures: vec![(V3, vec![signer])],
        ..Apk::default()
    }
}

fn offer(setup: &mut Setup, id: &'static str, apk: &Apk) {
    let file = setup.base(&format!("{id}.apk"), apk);
    setup.offer(id, vec![file]);
}

/// Adds a store that vouches for its signers.
fn offer_vouched(setup: &mut Setup, id: &'static str, apk: &Apk) {
    let file = setup.base(&format!("{id}.apk"), apk);
    let release = release(id, vec![variant(vec![file])]);
    setup.add(Stub {
        id,
        max_trust_level: TrustLevel::OfficialStore,
        vouches_for_signer: true,
        release: Box::new(move |_| Ok(release.clone())),
        asked: Arc::clone(&setup.asked),
    });
}

fn outcomes(error: &ResolverError) -> Vec<(&str, Outcome, &str)> {
    let passed_over = error.passed_over.iter();
    passed_over
        .map(|it| (it.source.as_str(), it.outcome, it.error.kind()))
        .collect()
}

#[tokio::test]
async fn one_of_the_shown_signers_is_enough() {
    for (apk, keys) in [
        (Apk::default(), &[&*P256][..]),
        (Apk::default(), &[&*P384, &*P256]),
        // Google Play shows the oldest key, but the newest one would be right too.
        (rotated(), &[&*RSA]),
        (rotated(), &[&*P256]),
    ] {
        let mut setup = Setup::new().await;
        offer(&mut setup, "first", &apk);
        shows(&mut setup, keys);

        let report = setup.download(&request()).await.unwrap();

        assert!(
            is_match(&report.signer_check, SignerSource::GooglePlay),
            "{:?}",
            report.signer_check
        );
        assert_eq!(setup.tree(), ["first/first.apk"]);
    }
}

#[tokio::test]
async fn package_with_another_signer_is_removed_and_the_next_store_is_asked() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &signed_with(&RSA, 0x0103));
    offer(&mut setup, "second", &Apk::default());
    let play = shows(&mut setup, &[&P256]);

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    assert!(is_match(&report.signer_check, SignerSource::GooglePlay));
    let [first] = &report.passed_over[..] else {
        panic!("{:?}", report.passed_over);
    };
    assert_eq!(first.outcome, Outcome::Rejected);
    let message = first.error.to_string();
    assert_eq!(first.error.kind(), "signature_mismatch");
    for key in [&RSA, &P256] {
        assert!(message.contains(&key.sha256().to_string()), "{message}");
    }
    assert_eq!(setup.tree(), ["second/second.apk"]);
    assert_eq!(play.lookups(), 1, "all stores share the answer");
}

#[tokio::test]
async fn download_is_rejected_if_every_store_has_another_signer() {
    for policy in [SignerPolicy::RefuseOther, SignerPolicy::RequireKnown] {
        let mut setup = Setup::new().await;
        offer(&mut setup, "first", &Apk::default());
        offer(&mut setup, "second", &Apk::default());
        shows(&mut setup, &[&RSA, &P384]);

        let error = setup.download(&with_policy(policy)).await.unwrap_err();

        assert!(matches!(error.cause, Cause::Rejected), "{error:?}");
        assert_eq!(
            outcomes(&error),
            [
                ("first", Outcome::Rejected, "signature_mismatch"),
                ("second", Outcome::Rejected, "signature_mismatch")
            ]
        );
        assert!(setup.tree().is_empty(), "{:?}", setup.tree());
    }
}

#[tokio::test]
async fn one_build_with_another_signer_is_enough_to_refuse_the_release() {
    let mut setup = Setup::new().await;
    let right = setup.base("right.apk", &Apk::default());
    let wrong = setup.base("wrong.apk", &signed_with(&RSA, 0x0103));
    let variants = vec![variant(vec![right]), variant(vec![wrong])];
    setup.offer_release(release("first", variants));
    shows(&mut setup, &[&P256]);

    let error = setup.download(&request()).await.unwrap_err();

    assert!(matches!(error.cause, Cause::Rejected), "{error:?}");
    assert!(setup.tree().is_empty(), "{:?}", setup.tree());
}

#[tokio::test]
async fn another_signer_can_be_accepted() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    shows(&mut setup, &[&RSA]);

    let request = with_policy(SignerPolicy::AcceptAny);
    let report = setup.download(&request).await.unwrap();

    let json = serde_json::to_value(&report.signer_check).unwrap();
    let known = RSA.sha256().to_string();
    assert_eq!(
        json,
        json!({ "status": "mismatch", "source": "google_play", "known": [known], "error": null })
    );
    assert_eq!(setup.tree(), ["first/first.apk"]);
}

#[tokio::test]
async fn unknown_signer_is_accepted_and_reported() {
    for policy in [SignerPolicy::RefuseOther, SignerPolicy::AcceptAny] {
        for (answer, expected) in [
            (
                Box::new(|| Err(not_found())) as Answer,
                json!({ "status": "not_listed", "source": "google_play" }),
            ),
            (
                Box::new(|| Err(Error::Parse("no signer".into()))),
                json!({
                    "status": "lookup_failed",
                    "error": { "kind": "parse", "message": "no signer" }
                }),
            ),
            (
                Box::new(|| Err(http_error())),
                json!({
                    "status": "lookup_failed",
                    "error": { "kind": "http", "message": http_error().to_string() }
                }),
            ),
        ] {
            let mut setup = Setup::new().await;
            offer(&mut setup, "first", &Apk::default());
            answers(&mut setup, answer);

            let report = setup.download(&with_policy(policy)).await.unwrap();

            let json = serde_json::to_value(&report.signer_check).unwrap();
            assert_eq!(json, expected);
            assert_eq!(setup.tree(), ["first/first.apk"]);
        }
    }
}

#[tokio::test]
async fn required_signer_that_is_unknown_prevents_the_download() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    offer(&mut setup, "second", &Apk::default());
    let request = with_policy(SignerPolicy::RequireKnown);

    let play = answers(&mut setup, || Err(not_found()));
    let error = setup.download(&request).await.unwrap_err();
    assert!(matches!(error.cause, Cause::NotFound), "{error:?}");
    assert_eq!(
        outcomes(&error),
        [
            ("first", Outcome::Untrusted, "signer_unknown"),
            ("second", Outcome::Untrusted, "signer_unknown")
        ]
    );
    assert_eq!(play.lookups(), 1);

    answers(&mut setup, || Err(Error::BlockedByAntiBot));
    let error = setup.download(&request).await.unwrap_err();
    assert!(matches!(error.cause, Cause::Failed), "{error:?}");
    let first = &error.passed_over[0];
    assert_eq!(first.outcome, Outcome::Failed);
    // It must not sound as if the store that has the package was the one that blocks.
    assert_eq!(
        first.error.to_string(),
        "it isn't known who signs org.example.app: the lookup on Google Play failed: \
         blocked by the anti-bot protection of the store"
    );

    assert!(setup.server.requests().is_empty(), "nothing is downloaded");
    assert!(setup.tree().is_empty(), "{:?}", setup.tree());
}

#[tokio::test]
async fn required_signer_that_is_known_is_accepted() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    let play = shows(&mut setup, &[&P256]);

    let request = with_policy(SignerPolicy::RequireKnown);
    let report = setup.download(&request).await.unwrap();

    assert!(is_match(&report.signer_check, SignerSource::GooglePlay));
    assert_eq!(play.lookups(), 1);
}

#[tokio::test]
async fn required_signer_without_a_lookup_leaves_the_stores_that_vouch_for_it() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    let request = with_policy(SignerPolicy::RequireKnown);

    let error = setup.download(&request).await.unwrap_err();
    assert_eq!(
        outcomes(&error),
        [("first", Outcome::Failed, "signer_unknown")]
    );
    let message = error.passed_over[0].error.to_string();
    assert!(message.contains("turned off"), "{message}");
    assert!(setup.server.requests().is_empty(), "nothing is downloaded");

    offer_vouched(&mut setup, "second", &Apk::default());
    let report = setup.download(&request).await.unwrap();
    assert!(matches!(report.signer_check, SignerCheck::Vouched));

    let request = PackageRequest {
        signers: Some(SignerPin::new([P256.sha256().to_string()]).unwrap()),
        ..request
    };
    let report = setup.download(&request).await.unwrap();
    assert_eq!(report.source, "first");
    assert!(matches!(report.signer_check, SignerCheck::Expected));
}

#[tokio::test]
async fn expected_signer_replaces_the_lookup() {
    let pin = |key: &Key| Some(SignerPin::new([key.sha256().to_string()]).unwrap());
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    let play = shows(&mut setup, &[&RSA]);

    let report = setup
        .download(&PackageRequest {
            signers: pin(&P256),
            ..request()
        })
        .await
        .unwrap();
    assert!(matches!(report.signer_check, SignerCheck::Expected));

    // What Google Play shows doesn't help, and neither does the policy for that.
    let error = setup
        .download(&PackageRequest {
            signers: pin(&RSA),
            overwrite: true,
            ..with_policy(SignerPolicy::AcceptAny)
        })
        .await
        .unwrap_err();
    assert!(matches!(error.cause, Cause::Rejected), "{error:?}");
    assert_eq!(play.lookups(), 0);
}

#[tokio::test]
async fn store_that_vouches_for_the_signer_needs_no_lookup() {
    for policy in [SignerPolicy::RefuseOther, SignerPolicy::RequireKnown] {
        let mut setup = Setup::new().await;
        offer_vouched(&mut setup, "first", &Apk::default());
        let play = shows(&mut setup, &[&RSA]);

        let report = setup.download(&with_policy(policy)).await.unwrap();

        assert!(matches!(report.signer_check, SignerCheck::Vouched));
        assert_eq!(play.lookups(), 0);
    }
}

#[tokio::test]
async fn store_after_one_with_an_unknown_signer_can_vouch_for_it() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    offer_vouched(&mut setup, "second", &Apk::default());
    answers(&mut setup, || Err(not_found()));

    let request = with_policy(SignerPolicy::RequireKnown);
    let report = setup.download(&request).await.unwrap();

    assert_eq!(report.source, "second");
    assert_eq!(report.passed_over[0].outcome, Outcome::Untrusted);
}

#[tokio::test]
async fn nothing_is_looked_up_for_a_package_that_no_store_has() {
    let mut setup = Setup::new().await;
    setup.store("first", |_| Err(not_found()));
    let play = shows(&mut setup, &[&P256]);

    setup.download(&request()).await.unwrap_err();

    assert_eq!(play.lookups(), 0);
}

#[tokio::test]
async fn without_a_lookup_the_report_says_so() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());

    let report = setup.download(&request()).await.unwrap();

    let json = serde_json::to_value(&report.signer_check).unwrap();
    assert_eq!(json, json!({ "status": "off" }));
}

#[tokio::test]
async fn files_are_downloaded_during_the_lookup() {
    let mut setup = Setup::new().await;
    let content = Apk::default().build();
    let file = setup.file(ArtifactKind::Apk, "first.apk", content.clone());
    setup.offer("first", vec![file]);
    let gate = Arc::new(Notify::new());
    // Google Play answers only after the store was asked for the file.
    setup.reply("/first.apk", {
        let gate = Arc::clone(&gate);
        move |_| {
            gate.notify_one();
            Reply::new(200, content.clone())
        }
    });
    setup.signers = vec![Arc::new(Play {
        gate: Some(gate),
        ..Play::new(|| Ok(vec![P256.sha256()]))
    })];

    let request = request();
    let download = tokio::time::timeout(Duration::from_secs(30), setup.download(&request));
    let report = download.await.expect("the download waits for the lookup");

    assert!(is_match(
        &report.unwrap().signer_check,
        SignerSource::GooglePlay
    ));
}

#[tokio::test]
async fn panic_in_the_lookup_is_a_failed_lookup() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    answers(&mut setup, || panic!("secret"));

    let report = setup.download(&request()).await.unwrap();
    let SignerCheck::LookupFailed { error } = report.signer_check else {
        panic!("{:?}", report.signer_check);
    };
    assert!(!error.to_string().contains("secret"), "{error}");
}

#[tokio::test]
async fn google_play_is_not_asked_if_the_local_list_has_the_signer() {
    for policy in [
        SignerPolicy::RefuseOther,
        SignerPolicy::RequireKnown,
        SignerPolicy::AcceptAny,
    ] {
        let mut setup = Setup::new().await;
        offer(&mut setup, "first", &Apk::default());
        let play = shows(&mut setup, &[&RSA]);
        lists(&mut setup, &[&P384, &P256]);

        let report = setup.download(&with_policy(policy)).await.unwrap();

        assert!(is_match(&report.signer_check, SignerSource::LocalList));
        assert_eq!(play.lookups(), 0);
    }
}

#[tokio::test]
async fn google_play_is_asked_for_an_app_that_the_local_list_does_not_have() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    let play = shows(&mut setup, &[&P256]);
    lists(&mut setup, &[]);

    let request = with_policy(SignerPolicy::RequireKnown);
    let report = setup.download(&request).await.unwrap();

    assert!(is_match(&report.signer_check, SignerSource::GooglePlay));
    assert_eq!(play.lookups(), 1);

    answers(&mut setup, || Err(not_found()));
    lists(&mut setup, &[]);
    let request = PackageRequest {
        overwrite: true,
        ..PackageRequest::new(package())
    };
    let report = setup.download(&request).await.unwrap();
    let json = serde_json::to_value(&report.signer_check).unwrap();
    assert_eq!(
        json,
        json!({ "status": "not_listed", "source": "google_play" })
    );
}

#[tokio::test]
async fn google_play_can_correct_the_local_list() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &signed_with(&RSA, 0x0103));
    offer(&mut setup, "second", &Apk::default());
    let play = shows(&mut setup, &[&P256]);
    lists(&mut setup, &[&P384]);

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    assert!(is_match(&report.signer_check, SignerSource::GooglePlay));
    let message = report.passed_over[0].error.to_string();
    let shown = format!("Google Play shows {}", P256.sha256());
    assert!(message.ends_with(&shown), "{message}");
    assert_eq!(play.lookups(), 1, "all stores share the answer");
}

#[tokio::test]
async fn signer_that_only_contradicts_the_local_list_is_refused() {
    let listed = format!("the local list of signers has {}", P384.sha256());
    let error = |kind, message: String| json!({ "kind": kind, "message": message });
    for (answer, reason, shown) in [
        (
            Some(Box::new(|| Err(not_found())) as Answer),
            ", and Google Play doesn't have it now",
            error("not_found", not_found().to_string()),
        ),
        (
            Some(Box::new(|| Err(Error::RateLimited { retry_after: None }))),
            ", and asking Google Play failed: rate limited",
            error("rate_limited", "rate limited".to_owned()),
        ),
        (None, "", json!(null)),
    ] {
        let mut setup = Setup::new().await;
        offer(&mut setup, "first", &Apk::default());
        if let Some(answer) = answer {
            answers(&mut setup, answer);
        }
        lists(&mut setup, &[&P384]);

        for policy in [SignerPolicy::RefuseOther, SignerPolicy::RequireKnown] {
            let error = setup.download(&with_policy(policy)).await.unwrap_err();

            assert!(matches!(error.cause, Cause::Rejected), "{error:?}");
            let message = error.passed_over[0].error.to_string();
            let expected = format!("{listed}{reason}");
            assert!(message.ends_with(&expected), "{message}: {expected}");
            assert!(setup.tree().is_empty(), "{:?}", setup.tree());
        }

        let request = with_policy(SignerPolicy::AcceptAny);
        let report = setup.download(&request).await.unwrap();
        let json = serde_json::to_value(&report.signer_check).unwrap();
        let known = P384.sha256().to_string();
        let expected = json!({
            "status": "mismatch",
            "source": "local_list",
            "known": [known],
            "error": shown,
        });
        assert_eq!(json, expected);
    }
}

#[tokio::test]
async fn local_list_still_counts_for_the_next_store_if_google_play_fails() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &signed_with(&RSA, 0x0103));
    offer(&mut setup, "second", &Apk::default());
    let play = answers(&mut setup, || Err(http_error()));
    lists(&mut setup, &[&P256]);

    let report = setup.download(&request()).await.unwrap();

    assert_eq!(report.source, "second");
    assert!(is_match(&report.signer_check, SignerSource::LocalList));
    assert_eq!(play.lookups(), 1);
}

#[tokio::test]
async fn local_list_is_enough_without_google_play() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    lists(&mut setup, &[]);

    let report = setup.download(&request()).await.unwrap();
    let json = serde_json::to_value(&report.signer_check).unwrap();
    assert_eq!(
        json,
        json!({ "status": "not_listed", "source": "local_list" })
    );

    let request = with_policy(SignerPolicy::RequireKnown);
    let error = setup.download(&request).await.unwrap_err();
    assert_eq!(
        outcomes(&error),
        [("first", Outcome::Failed, "signer_unknown")]
    );
    let message = error.passed_over[0].error.to_string();
    assert!(message.contains("local list doesn't have it"), "{message}");
}

#[tokio::test]
async fn unreadable_answer_is_not_a_missing_app() {
    let mut setup = Setup::new().await;
    offer(&mut setup, "first", &Apk::default());
    let play = shows(&mut setup, &[&P256]);
    let unreadable = Play::new(|| Err(Error::Parse("damaged".into())));
    setup.signers.insert(0, Arc::new(unreadable));

    let report = setup.download(&request()).await.unwrap();

    let check = &report.signer_check;
    assert!(
        matches!(check, SignerCheck::LookupFailed { .. }),
        "{check:?}"
    );
    assert_eq!(play.lookups(), 0);
}
