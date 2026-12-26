use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;

use super::{Store, StoreCapabilities};
use crate::model::{PackageId, ResolveQuery, ResolvedRelease, TrustLevel, VersionInfo};
use crate::{Error, Result};

struct Stub;

#[async_trait]
impl Store for Stub {
    fn id(&self) -> &'static str {
        "stub"
    }

    fn capabilities(&self) -> StoreCapabilities {
        StoreCapabilities {
            max_trust_level: TrustLevel::OfficialStore,
            list_versions: false,
            version_name: true,
            version_code: true,
            vouches_for_signer: false,
        }
    }

    async fn list_versions(&self, _: &PackageId, _: &ResolveQuery) -> Result<Vec<VersionInfo>> {
        Err(Error::Unsupported("listing versions".into()))
    }

    async fn resolve(&self, app_id: &PackageId, _: &ResolveQuery) -> Result<ResolvedRelease> {
        Ok(ResolvedRelease {
            source: self.id().into(),
            package_id: app_id.clone(),
            version_name: None,
            trust_level: self.capabilities().max_trust_level,
            variants: Vec::new(),
        })
    }
}

/// Runs a future that never waits.
fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the stub never waits"),
    }
}

#[test]
fn stores_are_used_through_a_shared_trait_object() {
    let store: Arc<dyn Store> = Arc::new(Stub);
    let package: PackageId = "org.example.app".parse().unwrap();
    let query = ResolveQuery::default();

    let release = ready(store.resolve(&package, &query)).unwrap();
    assert_eq!(release.source, store.id());
    assert_eq!(release.package_id, package);

    let versions = ready(store.list_versions(&package, &query));
    assert!(!store.capabilities().list_versions);
    assert!(matches!(versions, Err(Error::Unsupported(_))));
}
