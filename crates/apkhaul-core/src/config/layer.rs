use std::collections::BTreeMap;
use std::ffi::OsString;
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

use super::galaxy_store::{GALAXY_STORE, GalaxyStoreTable};
use super::google_play::{GOOGLE_PLAY, GooglePlayTable};
use super::taptap::{TAPTAP, TapTapTable};
use super::xiaomi_getapps::{XIAOMI_GETAPPS, XiaomiGetAppsTable};
use super::{
    GalaxyStoreLayer, GooglePlayLayer, ProxyUrl, SignersLayer, TapTapLayer, XiaomiGetAppsLayer,
};
use crate::error::without_value;
use crate::model::DownloadUrl;
use crate::text::line_at;
use crate::{Error, Result};

const ENV_PREFIX: &str = "APKHAUL_";
/// Variables without the prefix. Other tools use the same names.
const GOOGLE_VARIABLES: [&str; 3] = ["GOOGLE_EMAIL", "GOOGLE_AAS_TOKEN", "GOOGLE_AUTH_TOKEN"];

/// Options from one place. An absent option leaves the decision to the layers below.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(from = "File")]
pub struct ConfigLayer {
    /// The `sources` list.
    pub sources: Option<Vec<String>>,
    /// The `[network]` table.
    pub network: NetworkLayer,
    /// The `[signers]` table.
    pub signers: SignersLayer,
    /// The `[stores.<id>]` tables.
    pub stores: BTreeMap<String, StoreLayer>,
    /// The `[repositories.<id>]` tables.
    pub repositories: BTreeMap<String, RepositoryLayer>,
    /// The options in `[stores.google-play]` that other stores don't have.
    pub google_play: GooglePlayLayer,
    /// The options in `[stores.galaxy-store]` that other stores don't have.
    pub galaxy_store: GalaxyStoreLayer,
    /// The options in `[stores.taptap]` that other stores don't have.
    pub taptap: TapTapLayer,
    /// The options in `[stores.xiaomi-getapps]` that other stores don't have.
    pub xiaomi_getapps: XiaomiGetAppsLayer,
}

/// The configuration file.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
struct File {
    sources: Option<Vec<String>>,
    network: NetworkLayer,
    signers: SignersLayer,
    stores: Stores,
    repositories: BTreeMap<String, RepositoryLayer>,
}

impl From<File> for ConfigLayer {
    fn from(file: File) -> Self {
        Self {
            sources: file.sources,
            network: file.network,
            signers: file.signers,
            stores: file.stores.common,
            repositories: file.repositories,
            google_play: file.stores.google_play,
            galaxy_store: file.stores.galaxy_store,
            taptap: file.stores.taptap,
            xiaomi_getapps: file.stores.xiaomi_getapps,
        }
    }
}

/// The `[stores.<id>]` tables. The ID decides which options a table may have.
#[derive(Default)]
struct Stores {
    common: BTreeMap<String, StoreLayer>,
    google_play: GooglePlayLayer,
    galaxy_store: GalaxyStoreLayer,
    taptap: TapTapLayer,
    xiaomi_getapps: XiaomiGetAppsLayer,
}

impl<'de> Deserialize<'de> for Stores {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Tables;

        impl<'de> Visitor<'de> for Tables {
            type Value = Stores;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a table")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut tables: A) -> Result<Stores, A::Error> {
                let mut stores = Stores::default();
                while let Some(id) = tables.next_key::<String>()? {
                    let common = match id.as_str() {
                        GOOGLE_PLAY => {
                            let (common, own) = tables.next_value::<GooglePlayTable>()?.into();
                            stores.google_play = own;
                            common
                        }
                        GALAXY_STORE => {
                            let (common, own) = tables.next_value::<GalaxyStoreTable>()?.into();
                            stores.galaxy_store = own;
                            common
                        }
                        TAPTAP => {
                            let (common, own) = tables.next_value::<TapTapTable>()?.into();
                            stores.taptap = own;
                            common
                        }
                        XIAOMI_GETAPPS => {
                            let (common, own) = tables.next_value::<XiaomiGetAppsTable>()?.into();
                            stores.xiaomi_getapps = own;
                            common
                        }
                        _ => tables.next_value()?,
                    };
                    stores.common.insert(id, common);
                }
                Ok(stores)
            }
        }

        deserializer.deserialize_map(Tables)
    }
}

/// Options of the `[network]` table, see [`NetworkConfig`](super::NetworkConfig).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
#[expect(missing_docs, reason = "documented in NetworkConfig")]
pub struct NetworkLayer {
    pub proxy: Option<ProxyUrl>,
    pub connect_timeout_secs: Option<NonZeroU64>,
    pub read_timeout_secs: Option<NonZeroU64>,
    pub user_agent: Option<String>,
}

/// Options of a `[stores.<id>]` table, see [`StoreConfig`](super::StoreConfig).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
#[expect(missing_docs, reason = "documented in StoreConfig")]
pub struct StoreLayer {
    pub proxy: Option<ProxyUrl>,
    pub max_concurrent_requests: Option<NonZeroU16>,
    pub min_request_interval_ms: Option<NonZeroU32>,
}

/// Options of a `[repositories.<id>]` table: an F-Droid repository to add, or changes to a built-in
/// one, see [`Repository`](crate::stores::fdroid::Repository).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
pub struct RepositoryLayer {
    /// Address of the repository. It ends with `/repo` in most cases.
    pub url: Option<DownloadUrl>,
    /// SHA-256 of the certificate that the index is signed with, in hexadecimal.
    pub fingerprint: Option<String>,
    /// Other addresses of the same repository, which are tried in this order if `url` fails.
    pub mirrors: Option<Vec<DownloadUrl>>,
}

impl ConfigLayer {
    /// Reads a layer from the text of a configuration file.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the text isn't TOML or has an unknown or malformed option.
    pub fn from_toml(text: &str) -> Result<Self> {
        parse_toml(text).map_err(Error::InvalidConfig)
    }

    pub(super) fn from_file(path: &Path) -> Result<Self> {
        let text = std::fs::read(path).map_err(|source| Error::Io {
            context: format!("can't read the configuration file {}", path.display()),
            source,
        })?;
        String::from_utf8(text)
            .map_err(|_| "the file isn't valid UTF-8".to_owned())
            .and_then(|text| parse_toml(&text))
            .map_err(|message| Error::InvalidConfig(format!("{}: {message}", path.display())))
    }

    /// Puts another layer on top of this one.
    ///
    /// A shared proxy in `upper` also replaces the proxies that this layer has for single stores.
    /// Whoever passes a proxy on the command line expects all requests to go through it.
    #[must_use]
    pub fn overridden_by(mut self, upper: Self) -> Self {
        if upper.network.proxy.is_some() {
            for store in self.stores.values_mut() {
                store.proxy = None;
            }
        }
        self.sources = upper.sources.or(self.sources);
        self.network = NetworkLayer {
            proxy: upper.network.proxy.or(self.network.proxy),
            connect_timeout_secs: upper
                .network
                .connect_timeout_secs
                .or(self.network.connect_timeout_secs),
            read_timeout_secs: upper
                .network
                .read_timeout_secs
                .or(self.network.read_timeout_secs),
            user_agent: upper.network.user_agent.or(self.network.user_agent),
        };
        self.signers = self.signers.overridden_by(upper.signers);
        self.google_play = self.google_play.overridden_by(upper.google_play);
        self.galaxy_store = self.galaxy_store.overridden_by(upper.galaxy_store);
        self.taptap = self.taptap.overridden_by(upper.taptap);
        self.xiaomi_getapps = self.xiaomi_getapps.overridden_by(upper.xiaomi_getapps);
        for (id, store) in upper.stores {
            let lower = self.stores.entry(id).or_default();
            *lower = StoreLayer {
                proxy: store.proxy.or(lower.proxy.take()),
                max_concurrent_requests: store
                    .max_concurrent_requests
                    .or(lower.max_concurrent_requests),
                min_request_interval_ms: store
                    .min_request_interval_ms
                    .or(lower.min_request_interval_ms),
            };
        }
        for (id, repository) in upper.repositories {
            let lower = self.repositories.entry(id).or_default();
            *lower = RepositoryLayer {
                url: repository.url.or(lower.url.take()),
                fingerprint: repository.fingerprint.or(lower.fingerprint.take()),
                mirrors: repository.mirrors.or(lower.mirrors.take()),
            };
        }
        self
    }
}

/// Reads the text. The message repeats no value that may hold a credential, only an unknown ABI.
fn parse_toml(text: &str) -> Result<ConfigLayer, String> {
    toml::from_str(text).map_err(|error: toml::de::Error| {
        // Unlike `message`, the `Display` form also quotes the whole line.
        let line = line_at(text, error.span());
        format!("line {line}: {}", without_value(error.message()))
    })
}

/// Whether a variable is meant for this program. Windows doesn't distinguish the case of names.
fn is_known(name: &str) -> bool {
    let has_prefix = name
        .get(..ENV_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ENV_PREFIX));
    has_prefix
        || GOOGLE_VARIABLES
            .iter()
            .any(|it| *it == name || cfg!(windows) && it.eq_ignore_ascii_case(name))
}

/// What the variables say.
#[derive(Debug, Default)]
pub(super) struct Environment {
    pub(super) config_file: Option<PathBuf>,
    pub(super) layer: ConfigLayer,
}

impl Environment {
    /// Skips empty variables, the usual way to unset one in a container or a CI job.
    pub(super) fn parse(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Result<Self> {
        let mut env = Self::default();
        for (name, value) in vars {
            let Some(mut name) = name.into_string().ok().filter(|name| is_known(name)) else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            // Elsewhere a name in the wrong case is an unknown one.
            if cfg!(windows) {
                name.make_ascii_uppercase();
            }
            if name == "APKHAUL_CONFIG" {
                env.config_file = Some(value.into());
                continue;
            }
            let value = value
                .to_str()
                .ok_or_else(|| Error::InvalidConfig(format!("{name} is not valid Unicode")))?;
            let list = |value: &str| value.split(',').map(|it| it.trim().to_owned()).collect();
            let network = &mut env.layer.network;
            let google_play = &mut env.layer.google_play;
            match name.as_str() {
                "APKHAUL_SOURCES" => env.layer.sources = Some(list(value)),
                "APKHAUL_PROXY" => network.proxy = Some(parse(&name, value)?),
                "APKHAUL_CONNECT_TIMEOUT_SECS" => {
                    network.connect_timeout_secs = Some(parse(&name, value)?);
                }
                "APKHAUL_READ_TIMEOUT_SECS" => {
                    network.read_timeout_secs = Some(parse(&name, value)?);
                }
                "APKHAUL_USER_AGENT" => network.user_agent = Some(value.to_owned()),
                "APKHAUL_SIGNERS_GOOGLE_PLAY" => {
                    env.layer.signers.google_play = Some(parse(&name, value)?);
                }
                "APKHAUL_SIGNERS_AUTO_UPDATE" => {
                    env.layer.signers.auto_update = Some(parse(&name, value)?);
                }
                "GOOGLE_EMAIL" => google_play.email = Some(value.to_owned()),
                "GOOGLE_AAS_TOKEN" => google_play.aas_token = Some(parse(&name, value)?),
                "GOOGLE_AUTH_TOKEN" => google_play.auth_token = Some(parse(&name, value)?),
                _ => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown environment variable {name}"
                    )));
                }
            }
        }
        Ok(env)
    }
}

fn parse<T: std::str::FromStr<Err: std::fmt::Display>>(name: &str, value: &str) -> Result<T> {
    value
        .parse()
        .map_err(|error| Error::InvalidConfig(format!("{name}: {error}")))
}
