//! The stores that this library has, and the order in which they are asked.
//!
//! Unless the configuration has another list, the order is `f-droid`, `izzyondroid`,
//! `guardianproject`, the repositories that the configuration adds, `galaxy-store`, `aptoide`,
//! `google-play` if a token is configured, `xiaomi-getapps`, `apkpure`, `tencent-myapp`, and `taptap`.
//!
//! Two stores are asked only if somebody names them:
//!
//! - `uptodown`, because its terms forbid downloads by programs like this one, and because it needs
//!   made-up devices that are registered there;
//! - `microg`, because it has `com.google.android.gms` and `com.android.vending` from microG, signed with
//!   its own key. Whoever requests these packages normally expects those from Google.
//!
//! Naming a store doesn't make it more trusted. Everything from `apkpure`, `tencent-myapp`, `taptap`, and
//! `uptodown` is below [`TrustLevel::DEFAULT_MINIMUM`], so a download skips them unless it accepts a lower
//! level.
//!
//! [`TrustLevel::DEFAULT_MINIMUM`]: crate::model::TrustLevel::DEFAULT_MINIMUM

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::Serialize;

use crate::Result;
use crate::config::{Config, unknown_store};
use crate::http::{HttpClient, RetryPolicy};
use crate::store::Store;
use crate::stores::apkpure::ApkPure;
use crate::stores::aptoide::Aptoide;
use crate::stores::fdroid::{FDroid, Repository};
use crate::stores::galaxy_store::GalaxyStore;
use crate::stores::google_play::GooglePlay;
use crate::stores::taptap::TapTap;
use crate::stores::tencent_myapp::TencentMyApp;
use crate::stores::uptodown::Uptodown;
use crate::stores::xiaomi_getapps::XiaomiGetApps;

const MICROG: &str = "microg";

/// How many of [`STORE_IDS`] come before the repositories that the configuration adds.
const FIRST_REPOSITORIES: usize = 3;

/// IDs of the built-in stores, for [`Config::load`].
pub const STORE_IDS: [&str; 12] = [
    "f-droid",
    "izzyondroid",
    "guardianproject",
    GalaxyStore::ID,
    Aptoide::ID,
    GooglePlay::ID,
    XiaomiGetApps::ID,
    ApkPure::ID,
    TencentMyApp::ID,
    TapTap::ID,
    MICROG,
    Uptodown::ID,
];

/// A store together with the client for its files.
///
/// Clones share both, and with them the limits for requests and the index of an F-Droid repository.
/// Several downloads should therefore use clones instead of opening the store again.
#[derive(Clone)]
pub struct Source {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) client: HttpClient,
}

impl Source {
    /// Combines a store with the client that downloads its files.
    #[must_use]
    pub fn new(store: Arc<dyn Store>, client: HttpClient) -> Self {
        Self { store, client }
    }

    /// The store.
    #[must_use]
    pub fn store(&self) -> &dyn Store {
        &*self.store
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Source").field(&self.store.id()).finish()
    }
}

/// Why a store isn't in the default order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Exclusion {
    /// It needs an account, and no token for one is configured.
    NoAccount,
    /// Its terms forbid downloads by programs like this one.
    TermsOfUse,
    /// It has packages of somebody else that are signed with another key than the original ones.
    OtherSigner,
}

/// Why a store isn't asked unless somebody names it, or `None` if it is in the default order.
#[must_use]
pub fn exclusion(config: &Config, id: &str) -> Option<Exclusion> {
    match id {
        GooglePlay::ID if !config.google_play.has_token() => Some(Exclusion::NoAccount),
        Uptodown::ID => Some(Exclusion::TermsOfUse),
        MICROG => Some(Exclusion::OtherSigner),
        _ => None,
    }
}

/// IDs of all stores: the built-in ones and the repositories that the configuration adds. Those of
/// the default order come first and in this order.
#[must_use]
pub fn all_ids(config: &Config) -> Vec<String> {
    let is_built_in = |id: &String| STORE_IDS.contains(&id.as_str());
    let added = config.repositories.keys().filter(|id| !is_built_in(id));
    let built_in = STORE_IDS.map(str::to_owned);
    let (repositories, others) = built_in.split_at(FIRST_REPOSITORIES);
    repositories
        .iter()
        .chain(added)
        .chain(others)
        .cloned()
        .collect()
}

/// IDs of the stores to ask if the caller doesn't name any: those in [`Config::sources`], or else the
/// default order.
#[must_use]
pub fn active_ids(config: &Config) -> Vec<String> {
    config.sources.clone().unwrap_or_else(|| {
        let mut ids = all_ids(config);
        ids.retain(|id| exclusion(config, id).is_none());
        ids
    })
}

/// Sets up the stores with these IDs, in this order and without a request. An ID that is repeated
/// counts only the first time.
///
/// Other stores aren't set up, so a malformed option of one doesn't matter. Some stores keep data in
/// `cache_dir`, for example in [`default_cache_dir`](crate::config::default_cache_dir).
///
/// # Errors
///
/// [`Error::InvalidConfig`](crate::Error::InvalidConfig) if there is no store with an ID or if an option
/// of one is malformed, and [`Error::Io`](crate::Error::Io) if a file that an option names can't be read.
pub fn open(
    config: &Config,
    ids: &[impl AsRef<str>],
    cache_dir: Option<&Path>,
) -> Result<Vec<Source>> {
    let mut seen = HashSet::new();
    ids.iter()
        .map(AsRef::as_ref)
        .filter(|id| seen.insert(*id))
        .map(|id| open_one(config, id, cache_dir))
        .collect()
}

fn open_one(config: &Config, id: &str, cache_dir: Option<&Path>) -> Result<Source> {
    let client = HttpClient::for_store(config, id, RetryPolicy::default())?;
    let files = client.clone();
    let cache_dir = cache_dir.map(Path::to_owned);
    let store: Arc<dyn Store> = match id {
        GalaxyStore::ID => Arc::new(GalaxyStore::new(config, client)?),
        Aptoide::ID => Arc::new(Aptoide::new(client)),
        GooglePlay::ID => Arc::new(GooglePlay::new(config, client)?),
        XiaomiGetApps::ID => Arc::new(XiaomiGetApps::new(config, client)),
        ApkPure::ID => Arc::new(ApkPure::new(client)),
        TencentMyApp::ID => Arc::new(TencentMyApp::new(client)),
        TapTap::ID => Arc::new(TapTap::new(config, client)),
        Uptodown::ID => Arc::new(Uptodown::new(config, &client, cache_dir)?),
        _ => {
            let mut repositories = Repository::all(config)?.into_iter();
            let repository = repositories.find(|repository| repository.id() == id);
            let repository = repository
                .ok_or_else(|| unknown_store(id, all_ids(config).iter().map(String::as_str)))?;
            Arc::new(FDroid::new(repository, client, cache_dir))
        }
    };
    Ok(Source::new(store, files))
}
