use serde::{Deserialize, Serialize};

use super::StoreLayer;
use crate::model::Abi;

/// Name of the table with these options, and the ID of the store.
pub(crate) const GALAXY_STORE: &str = "galaxy-store";

/// Newest API level that the store knew on 2026-12-25.
pub(crate) const GALAXY_STORE_SDK: u32 = 37;

/// Effective options that only the Galaxy Store has.
///
/// They describe the phone that the store chooses a build for. The defaults are those of a German
/// phone from Samsung with the newest Android version that the store knows.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GalaxyStoreConfig {
    /// Model of the phone, such as `SM-S948B`. Without one, it depends on the API level, because the
    /// store has no builds for a phone that never had that Android version.
    pub device: Option<String>,
    /// API level of the phone if the query doesn't name one.
    pub sdk: u32,
    /// Mobile country code of the network, such as `262` for Germany.
    pub mcc: String,
    /// Mobile network code, such as `01`.
    pub mnc: String,
    /// Code of the country or carrier that the firmware is for, such as `DBT` for Germany.
    pub csc: String,
    /// ABI of the builds to look for first if the query doesn't name one: `arm64-v8a` or
    /// `armeabi-v7a`.
    pub arch: Abi,
}

/// Options that only the Galaxy Store has, see [`GalaxyStoreConfig`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(missing_docs, reason = "documented in GalaxyStoreConfig")]
pub struct GalaxyStoreLayer {
    pub device: Option<String>,
    pub sdk: Option<u32>,
    pub mcc: Option<String>,
    pub mnc: Option<String>,
    pub csc: Option<String>,
    pub arch: Option<Abi>,
}

impl GalaxyStoreLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        Self {
            device: upper.device.or(self.device),
            sdk: upper.sdk.or(self.sdk),
            mcc: upper.mcc.or(self.mcc),
            mnc: upper.mnc.or(self.mnc),
            csc: upper.csc.or(self.csc),
            arch: upper.arch.or(self.arch),
        }
    }
}

impl From<GalaxyStoreLayer> for GalaxyStoreConfig {
    fn from(layer: GalaxyStoreLayer) -> Self {
        Self {
            device: layer.device,
            sdk: layer.sdk.unwrap_or(GALAXY_STORE_SDK),
            mcc: layer.mcc.unwrap_or_else(|| "262".to_owned()),
            mnc: layer.mnc.unwrap_or_else(|| "01".to_owned()),
            csc: layer.csc.unwrap_or_else(|| "DBT".to_owned()),
            arch: layer.arch.unwrap_or(Abi::Arm64V8a),
        }
    }
}

/// The `[stores.galaxy-store]` table, which also has the options that every store has.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
pub(super) struct GalaxyStoreTable {
    proxy: Option<super::ProxyUrl>,
    max_concurrent_requests: Option<std::num::NonZeroU16>,
    min_request_interval_ms: Option<std::num::NonZeroU32>,
    device: Option<String>,
    sdk: Option<u32>,
    mcc: Option<String>,
    mnc: Option<String>,
    csc: Option<String>,
    arch: Option<Abi>,
}

impl From<GalaxyStoreTable> for (StoreLayer, GalaxyStoreLayer) {
    fn from(table: GalaxyStoreTable) -> Self {
        let common = StoreLayer {
            proxy: table.proxy,
            max_concurrent_requests: table.max_concurrent_requests,
            min_request_interval_ms: table.min_request_interval_ms,
        };
        let own = GalaxyStoreLayer {
            device: table.device,
            sdk: table.sdk,
            mcc: table.mcc,
            mnc: table.mnc,
            csc: table.csc,
            arch: table.arch,
        };
        (common, own)
    }
}
