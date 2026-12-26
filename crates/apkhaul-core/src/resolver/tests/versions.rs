//! Lists from several stores.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::Barrier;

use super::{http_error, not_found, package};
use crate::model::{
    Abi, PackageId, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo, VersionQuery,
};
use crate::registry::Source;
use crate::resolver::{Cause, Outcome, Resolver, ResolverError, VersionReport};
use crate::store::{Store, StoreCapabilities};
use crate::tests::server::{client, config};
use crate::{Error, Result};

type Versions = fn(&ResolveQuery) -> Result<Vec<VersionInfo>>;

/// A store with a list of versions.
struct Lister {
    id: &'static str,
    versions: Versions,
    /// Answers only when as many stores as this one expects are being asked.
    meeting: Arc<Barrier>,
    /// Pause before the answer.
    pause: Duration,
}

#[async_trait]
impl Store for Lister {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TrustLevel::ThirdPartyUntrusted,
            list_versions: true,
            version_name: false,
            version_code: false,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(&self, _: &PackageId, query: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        self.meeting.wait().await;
        tokio::time::sleep(self.pause).await;
        (self.versions)(query)
    }

    async fn resolve(&self, _: &PackageId, _: &ResolveQuery) -> Result<ResolvedRelease> {
        Err(Error::Unsupported("resolving".into()))
    }
}

fn version(code: i64) -> VersionInfo {
    VersionInfo {
        version_name: Some(format!("1.{code}")),
        version_code: Some(code),
        abis: vec![Abi::Universal],
        trust_level: TrustLevel::ThirdPartyUntrusted,
    }
}

/// Asks these stores. The first one is the last to answer.
async fn list(
    stores: &[(&'static str, Versions)],
    query: &ResolveQuery,
) -> Result<VersionReport, ResolverError> {
    let client = client(&config(""));
    let meeting = Arc::new(Barrier::new(stores.len()));
    let stores = stores
        .iter()
        .enumerate()
        .map(|(place, (id, versions))| Lister {
            id,
            versions: *versions,
            meeting: Arc::clone(&meeting),
            pause: Duration::from_millis(if place == 0 { 30 } else { 0 }),
        });
    let sources = stores.map(|store| Source::new(Arc::new(store), client.clone()));
    let resolver = Resolver::new(sources.collect()).unwrap();
    let app_id = package();
    let answer = resolver.list_versions(&app_id, query);
    let answer = tokio::time::timeout(Duration::from_secs(10), answer).await;
    answer.expect("the stores are asked one after another")
}

#[tokio::test]
async fn versions_keep_the_order_of_the_stores() {
    let query = ResolveQuery::default();

    let report = list(
        &[
            ("slow", |_| Ok(vec![version(3), version(1)])),
            ("fast", |_| Ok(vec![version(4), version(2)])),
        ],
        &query,
    );

    let report = report.await.unwrap();
    let found = report.versions.iter();
    let found: Vec<_> = found
        .map(|it| (it.source.as_str(), it.version.version_code.unwrap()))
        .collect();
    assert_eq!(found, [("slow", 3), ("slow", 1), ("fast", 4), ("fast", 2)]);
    assert!(report.passed_over.is_empty());
}

#[tokio::test]
async fn error_of_a_store_does_not_hide_the_versions_of_others() {
    let query = ResolveQuery {
        version: VersionQuery::VersionCode(4),
        ..ResolveQuery::default()
    };

    let report = list(
        &[
            ("no-account", |_| Err(Error::AuthRequired("no".into()))),
            ("broken", |_| Err(http_error())),
            ("good", |query| {
                assert_eq!(query.version, VersionQuery::VersionCode(4));
                Ok(vec![version(4)])
            }),
            ("other", |_| Err(not_found())),
            ("unable", |_| Err(Error::Unsupported("lists".into()))),
        ],
        &query,
    );

    let report = serde_json::to_value(report.await.unwrap()).unwrap();
    let expected = json!([{
        "source": "good",
        "version_name": "1.4",
        "version_code": 4,
        "abis": ["universal"],
        "trust_level": "third_party_untrusted",
    }]);
    assert_eq!(report["versions"], expected);
    let passed_over = report["passed_over"].as_array().unwrap().iter();
    let passed_over: Vec<_> = passed_over
        .map(|it| json!([it["source"], it["outcome"], it["error"]["kind"]]))
        .collect();
    let expected = json!([
        ["no-account", "failed", "auth_required"],
        ["broken", "failed", "http"],
        ["other", "unavailable", "not_found"],
        ["unable", "unsupported", "unsupported"],
    ]);
    assert_eq!(json!(passed_over), expected);
}

#[tokio::test]
async fn empty_list_means_that_nothing_matches() {
    let empty: (_, Versions) = ("empty", |_| Ok(Vec::new()));
    let good: (_, Versions) = ("good", |_| Ok(vec![version(1)]));
    let broken: (_, Versions) = ("broken", |_| Err(http_error()));
    let version = ResolveQuery {
        version: VersionQuery::VersionCode(9),
        abis: vec![Abi::X86],
        ..ResolveQuery::default()
    };
    let abi = ResolveQuery {
        version: VersionQuery::Latest,
        ..version.clone()
    };

    let report = list(&[empty, good], &version).await.unwrap();
    assert_eq!(report.versions.len(), 1);
    assert_eq!(report.passed_over[0].source, "empty");
    for (query, kind) in [
        (&version, "version_not_found"),
        (&abi, "arch_not_available"),
        (&ResolveQuery::default(), "version_not_found"),
    ] {
        let failure = list(&[empty, empty], query).await.unwrap_err();
        assert!(matches!(failure.cause, Cause::NotFound), "{failure:?}");
        let [first, _] = &failure.passed_over[..] else {
            panic!("{failure:?}");
        };
        assert_eq!(first.outcome, Outcome::Unavailable);
        assert_eq!(first.error.kind(), kind);
    }
    let failure = list(&[empty, broken], &version).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::Failed), "{failure:?}");
}

#[tokio::test]
async fn no_answer_at_all_is_an_error() {
    let query = ResolveQuery::default();
    let missing: (_, Versions) = ("missing", |_| Err(not_found()));
    let unable: (_, Versions) = ("unable", |_| Err(Error::Unsupported("lists".into())));
    let no_account: (_, Versions) = ("no-account", |_| Err(Error::AuthRequired("no".into())));

    let failure = list(&[missing, unable], &query).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::NotFound), "{failure:?}");
    let failure = list(&[unable], &query).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::Unsupported), "{failure:?}");
    let failure = list(&[missing, no_account], &query).await.unwrap_err();
    assert!(matches!(failure.cause, Cause::Failed), "{failure:?}");
    assert_eq!(failure.passed_over[1].outcome, Outcome::Failed);
}

#[tokio::test]
async fn panic_of_a_store_does_not_reach_the_caller() {
    let stores: [(_, Versions); 3] = [
        ("first", |_| Ok(vec![version(1)])),
        ("broken", |_| panic!("token=secret")),
        ("last", |_| Ok(vec![version(2)])),
    ];

    let report = list(&stores, &ResolveQuery::default()).await.unwrap();

    let sources = report.versions.iter().map(|it| it.source.as_str());
    assert_eq!(sources.collect::<Vec<_>>(), ["first", "last"]);
    let [broken] = &report.passed_over[..] else {
        panic!("{report:?}");
    };
    assert_eq!(
        (broken.source.as_str(), broken.outcome),
        ("broken", Outcome::Failed)
    );
    assert!(!format!("{report:?}").contains("secret"), "{report:?}");
}

#[tokio::test]
async fn malformed_query_is_an_error_of_its_own() {
    let query = ResolveQuery {
        locale: Some("german".into()),
        ..ResolveQuery::default()
    };

    let failure = list(&[("store", |_| panic!("it was asked"))], &query).await;

    let cause = failure.unwrap_err().cause;
    assert!(
        matches!(cause, Cause::Stopped { source: None, .. }),
        "{cause:?}"
    );
}
