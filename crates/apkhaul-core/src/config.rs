//! Layered configuration: command line over environment over configuration file.
//!
//! Every layer is a [`ConfigLayer`] in which any option may be absent, and [`Config`] is the
//! result with defaults filled in.
//!
//! | File | Environment | Default |
//! | --- | --- | --- |
//! | `network.proxy` | `APKHAUL_PROXY` | the system proxy |
//! | `network.connect_timeout_secs` | `APKHAUL_CONNECT_TIMEOUT_SECS` | 10 |
//! | `network.read_timeout_secs` | `APKHAUL_READ_TIMEOUT_SECS` | 30 |
//! | `network.user_agent` | `APKHAUL_USER_AGENT` | `apkhaul/<version>` |
//! | `stores.<id>.proxy` | | `network.proxy` |
//! | `stores.<id>.max_concurrent_requests` | | 4 |
//! | `stores.<id>.min_request_interval_ms` | | no pause |
//!
//! The file is `apkhaul/config.toml` in `%APPDATA%` on Windows and in `$XDG_CONFIG_HOME` or
//! `~/.config` elsewhere, unless `APKHAUL_CONFIG` or the caller names another one. A misspelled
//! key, store, or `APKHAUL_` variable is an error, because ignoring one could mean, for example,
//! connecting without the proxy.
//!
//! The proxy of a store beats the shared one of the same or a lower layer, but not that of a higher
//! layer.

mod layer;
mod proxy;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};

use etcetera::BaseStrategy;
use serde::Serialize;

use crate::{Error, Result};

pub use layer::{ConfigLayer, NetworkLayer, StoreLayer};
pub use proxy::{InvalidProxyUrl, ProxyUrl};

// The compiler evaluates these `unwrap`s, so they can't panic at run time.
const DEFAULT_CONNECT_TIMEOUT_SECS: NonZeroU64 = NonZeroU64::new(10).unwrap();
const DEFAULT_READ_TIMEOUT_SECS: NonZeroU64 = NonZeroU64::new(30).unwrap();
const DEFAULT_MAX_CONCURRENT_REQUESTS: NonZeroU16 = NonZeroU16::new(4).unwrap();
const DEFAULT_USER_AGENT: &str = concat!("apkhaul/", env!("CARGO_PKG_VERSION"));

/// Effective configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Config {
    /// Options shared by all requests.
    pub network: NetworkConfig,
    /// Options of single stores by [`Store::id`](crate::store::Store::id).
    pub stores: BTreeMap<String, StoreConfig>,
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
        let config = Self::from(file.overridden_by(env.layer).overridden_by(cli));
        let mut stores = config.stores.keys();
        match stores.find(|id| !store_ids.contains(&id.as_str())) {
            None => Ok(config),
            Some(id) => Err(Error::InvalidConfig(format!(
                "unknown store {id:?}, expected one of {}",
                store_ids.join(", ")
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
        let ConfigLayer { network, stores } = layer;
        Self {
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
            stores: stores
                .into_iter()
                .map(|(id, store)| (id, store.into()))
                .collect(),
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

/// `None` if the system doesn't say where the home directory is.
fn default_file() -> Option<PathBuf> {
    let directories = etcetera::choose_base_strategy().ok()?;
    Some(directories.config_dir().join("apkhaul").join("config.toml"))
}
