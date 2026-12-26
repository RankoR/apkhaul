//! Layered configuration: command line over environment over configuration file.
//!
//! Every layer is a [`ConfigLayer`] in which any option may be absent, and [`Config`] is the
//! result with defaults filled in.
//!
//! | File | Environment | Default |
//! | --- | --- | --- |
//! | `sources` | `APKHAUL_SOURCES` | the default order |
//! | `network.proxy` | `APKHAUL_PROXY` | the system proxy |
//! | `network.connect_timeout_secs` | `APKHAUL_CONNECT_TIMEOUT_SECS` | 10 |
//! | `network.read_timeout_secs` | `APKHAUL_READ_TIMEOUT_SECS` | 30 |
//! | `network.user_agent` | `APKHAUL_USER_AGENT` | `apkhaul/<version>` |
//! | `signers.google_play` | `APKHAUL_SIGNERS_GOOGLE_PLAY` | `true` |
//! | `signers.auto_update` | `APKHAUL_SIGNERS_AUTO_UPDATE` | `true` |
//! | `stores.<id>.proxy` | | `network.proxy` |
//! | `stores.<id>.max_concurrent_requests` | | 4 |
//! | `stores.<id>.min_request_interval_ms` | | no pause |
//! | `stores.google-play.email` | `GOOGLE_EMAIL` | |
//! | `stores.google-play.aas_token` | `GOOGLE_AAS_TOKEN` | |
//! | `stores.google-play.auth_token` | `GOOGLE_AUTH_TOKEN` | |
//! | `stores.google-play.accept_tos` | | `false` |
//! | `stores.google-play.device` | | chosen by the ABIs |
//! | `stores.google-play.device_properties_file` | | built-in devices |
//! | `stores.google-play.locale` | | `en_US` |
//! | `stores.google-play.timezone` | | `UTC` |
//! | `stores.google-play.split_apk` | | `true` |
//! | `stores.google-play.include_dex_metadata` | | `false` |
//! | `stores.google-play.include_additional_files` | | `true` |
//! | `stores.galaxy-store.device` | | chosen by the API level |
//! | `stores.galaxy-store.sdk` | | 37 |
//! | `stores.galaxy-store.mcc` | | `262` |
//! | `stores.galaxy-store.mnc` | | `01` |
//! | `stores.galaxy-store.csc` | | `DBT` |
//! | `stores.galaxy-store.arch` | | `arm64-v8a` |
//! | `stores.taptap.region` | | `global` |
//! | `stores.xiaomi-getapps.region` | | `cn` |
//! | `repositories.<id>.url` | | |
//! | `repositories.<id>.fingerprint` | | |
//! | `repositories.<id>.mirrors` | | none |
//!
//! The file is `apkhaul/config.toml` in `%APPDATA%` on Windows and in `$XDG_CONFIG_HOME` or
//! `~/.config` elsewhere, unless `APKHAUL_CONFIG` or the caller names another one. A misspelled
//! key, store, or `APKHAUL_` variable is an error, because ignoring one could mean, for example,
//! connecting without the proxy.
//!
//! `sources` is the list of the stores to ask, in this order. [`registry`](crate::registry) has the
//! default order. The variable has their IDs with commas between them. A higher layer replaces the
//! whole list.
//!
//! A table `repositories.<id>` adds an F-Droid repository as a store with this ID, which can then have
//! a table in `stores` too. It needs the address and the fingerprint of the signing key. For a
//! built-in repository, only the address and the mirrors can be changed.
//!
//! The proxy of a store beats the shared one of the same or a lower layer, but not that of a higher
//! layer.
//!
//! The Google tokens come from the highest layer that has one, and there the AAS token beats the
//! auth token. An email of another layer is used with them only if neither layer names another
//! account: a token without an email takes the one from a lower layer that has no token, and an
//! email without a token discards the tokens that a lower layer has for another email.

mod galaxy_store;
mod google_play;
mod layer;
mod proxy;
mod secret;
mod signers;
mod taptap;
mod xiaomi_getapps;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};

use etcetera::BaseStrategy;
use serde::Serialize;

use crate::stores::fdroid::Repository;
use crate::{Error, Result};

pub(crate) use galaxy_store::{GALAXY_STORE, GALAXY_STORE_SDK};
pub use galaxy_store::{GalaxyStoreConfig, GalaxyStoreLayer};
pub(crate) use google_play::GOOGLE_PLAY;
pub use google_play::{GooglePlayConfig, GooglePlayLayer};
pub use layer::{ConfigLayer, NetworkLayer, RepositoryLayer, StoreLayer};
pub use proxy::{InvalidProxyUrl, ProxyUrl};
pub use secret::{InvalidSecret, Secret};
pub use signers::{SignersConfig, SignersLayer};
pub(crate) use taptap::TAPTAP;
pub use taptap::{TapTapConfig, TapTapLayer, TapTapRegion};
pub(crate) use xiaomi_getapps::XIAOMI_GETAPPS;
pub use xiaomi_getapps::{GetAppsRegion, XiaomiGetAppsConfig, XiaomiGetAppsLayer};

// The compiler evaluates these `unwrap`s, so they can't panic at run time.
const DEFAULT_CONNECT_TIMEOUT_SECS: NonZeroU64 = NonZeroU64::new(10).unwrap();
const DEFAULT_READ_TIMEOUT_SECS: NonZeroU64 = NonZeroU64::new(30).unwrap();
const DEFAULT_MAX_CONCURRENT_REQUESTS: NonZeroU16 = NonZeroU16::new(4).unwrap();
const DEFAULT_USER_AGENT: &str = concat!("apkhaul/", env!("CARGO_PKG_VERSION"));

/// Effective configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Config {
    /// IDs of the stores to ask, in this order. Without it, the
    /// [`registry`](crate::registry) decides.
    pub sources: Option<Vec<String>>,
    /// Options shared by all requests.
    pub network: NetworkConfig,
    /// Options for checking who signed a package.
    pub signers: SignersConfig,
    /// Options of single stores by [`Store::id`](crate::store::Store::id).
    pub stores: BTreeMap<String, StoreConfig>,
    /// F-Droid repositories that were added or changed, by the ID of the store. The complete list is
    /// [`Repository::all`](crate::stores::fdroid::Repository::all).
    pub repositories: BTreeMap<String, RepositoryLayer>,
    /// Options that only Google Play has, from its `[stores.google-play]` table.
    pub google_play: GooglePlayConfig,
    /// Options that only the Galaxy Store has, from its `[stores.galaxy-store]` table.
    pub galaxy_store: GalaxyStoreConfig,
    /// Options that only TapTap has, from its `[stores.taptap]` table.
    pub taptap: TapTapConfig,
    /// Options that only Xiaomi GetApps has, from its `[stores.xiaomi-getapps]` table.
    pub xiaomi_getapps: XiaomiGetAppsConfig,
}

/// Effective options shared by all requests.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NetworkConfig {
    /// Proxy for all requests. Without one, the proxy settings of the system apply.
    pub proxy: Option<ProxyUrl>,
    /// Time limit for a connection to be established.
    pub connect_timeout_secs: NonZeroU64,
    /// Longest pause between two reads of a response.
    pub read_timeout_secs: NonZeroU64,
    /// `User-Agent` header.
    pub user_agent: String,
}

/// Effective options of one store.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StoreConfig {
    /// Proxy for the requests of this store instead of the shared one.
    pub proxy: Option<ProxyUrl>,
    /// How many requests and downloads may run at the same time.
    pub max_concurrent_requests: NonZeroU16,
    /// Shortest pause between the starts of two requests.
    pub min_request_interval_ms: Option<NonZeroU32>,
}

impl Config {
    /// Reads the configuration file and the environment and puts `cli` on top. `store_ids` are the
    /// stores that may have options.
    ///
    /// The file is `file`, else the one named by `APKHAUL_CONFIG`, else the default one. Only the
    /// default one may be missing.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] if the file can't be read, and [`Error::InvalidConfig`] if it or the
    /// environment has an unknown or malformed option.
    pub fn load(file: Option<&Path>, cli: ConfigLayer, store_ids: &[&str]) -> Result<Self> {
        Self::load_from(file, default_file(), std::env::vars_os(), cli, store_ids)
    }

    fn load_from(
        file: Option<&Path>,
        default_file: Option<PathBuf>,
        env: impl IntoIterator<Item = (OsString, OsString)>,
        cli: ConfigLayer,
        store_ids: &[&str],
    ) -> Result<Self> {
        let env = layer::Environment::parse(env)?;
        let file = match (file.or(env.config_file.as_deref()), default_file) {
            (Some(path), _) => ConfigLayer::from_file(path)?,
            (None, Some(path)) => match ConfigLayer::from_file(&path) {
                Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                    ConfigLayer::default()
                }
                result => result?,
            },
            (None, None) => ConfigLayer::default(),
        };
        // The upper two first: once the lower two are merged, nothing shows anymore which of them an
        // email is from, and so whether it can belong to a token of the third.
        let config = Self::from(file.overridden_by(env.layer.overridden_by(cli)));
        let repositories = Repository::all(&config)?;
        let mut known: BTreeSet<_> = store_ids.iter().copied().collect();
        known.extend(repositories.iter().map(Repository::id));
        let mut named = config.stores.keys().chain(config.sources.iter().flatten());
        if let Some(id) = named.find(|id| !known.contains(id.as_str())) {
            return Err(unknown_store(id, known));
        }
        if config.sources.as_ref().is_some_and(Vec::is_empty) {
            return Err(Error::InvalidConfig("the list of sources is empty".into()));
        }
        let is_store = |id: &str| store_ids.contains(&id);
        let mut added = config.repositories.keys();
        match added.find(|id| is_store(id) && Repository::built_in(id).is_none()) {
            None => Ok(config),
            Some(id) => Err(Error::InvalidConfig(format!(
                "the store {id:?} isn't an F-Droid repository"
            ))),
        }
    }

    /// Options of a store, with the shared proxy if it has no own one.
    #[must_use]
    pub fn store(&self, id: &str) -> StoreConfig {
        let store = self.stores.get(id).cloned().unwrap_or_default();
        StoreConfig {
            proxy: store.proxy.or_else(|| self.network.proxy.clone()),
            ..store
        }
    }
}

impl From<ConfigLayer> for Config {
    fn from(layer: ConfigLayer) -> Self {
        let ConfigLayer {
            sources,
            network,
            signers,
            stores,
            repositories,
            google_play,
            galaxy_store,
            taptap,
            xiaomi_getapps,
        } = layer;
        Self {
            sources,
            network: NetworkConfig {
                proxy: network.proxy,
                connect_timeout_secs: network
                    .connect_timeout_secs
                    .unwrap_or(DEFAULT_CONNECT_TIMEOUT_SECS),
                read_timeout_secs: network
                    .read_timeout_secs
                    .unwrap_or(DEFAULT_READ_TIMEOUT_SECS),
                user_agent: network
                    .user_agent
                    .unwrap_or_else(|| DEFAULT_USER_AGENT.to_owned()),
            },
            signers: signers.into(),
            stores: stores
                .into_iter()
                .map(|(id, store)| (id, store.into()))
                .collect(),
            repositories,
            google_play: google_play.into(),
            galaxy_store: galaxy_store.into(),
            taptap: taptap.into(),
            xiaomi_getapps: xiaomi_getapps.into(),
        }
    }
}

impl From<StoreLayer> for StoreConfig {
    fn from(layer: StoreLayer) -> Self {
        Self {
            proxy: layer.proxy,
            max_concurrent_requests: layer
                .max_concurrent_requests
                .unwrap_or(DEFAULT_MAX_CONCURRENT_REQUESTS),
            min_request_interval_ms: layer.min_request_interval_ms,
        }
    }
}

impl Default for StoreConfig {
    fn default() -> Self {
        StoreLayer::default().into()
    }
}

impl Default for Config {
    fn default() -> Self {
        ConfigLayer::default().into()
    }
}

pub(crate) fn unknown_store<'a>(id: &str, known: impl IntoIterator<Item = &'a str>) -> Error {
    let known: Vec<_> = known.into_iter().collect();
    Error::InvalidConfig(format!(
        "unknown store {id:?}, expected one of {}",
        known.join(", ")
    ))
}

/// Directory for data that can be downloaded again: `apkhaul` in `%LOCALAPPDATA%` on Windows and in
/// `$XDG_CACHE_HOME` or `~/.cache` elsewhere. `None` if the system doesn't say where the home
/// directory is.
#[must_use]
pub fn default_cache_dir() -> Option<PathBuf> {
    let directories = etcetera::choose_base_strategy().ok()?;
    Some(directories.cache_dir().join("apkhaul"))
}

/// Directory for data that nothing but the user may remove: `apkhaul` in `%APPDATA%` on Windows and in
/// `$XDG_DATA_HOME` or `~/.local/share` elsewhere. `None` if the system doesn't say where the home
/// directory is.
#[must_use]
pub fn default_data_dir() -> Option<PathBuf> {
    let directories = etcetera::choose_base_strategy().ok()?;
    Some(directories.data_dir().join("apkhaul"))
}

/// `None` if the system doesn't say where the home directory is.
fn default_file() -> Option<PathBuf> {
    let directories = etcetera::choose_base_strategy().ok()?;
    Some(directories.config_dir().join("apkhaul").join("config.toml"))
}
