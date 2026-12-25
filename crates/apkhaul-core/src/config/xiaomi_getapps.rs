use serde::{Deserialize, Serialize};

use super::StoreLayer;

/// Name of the table with these options, and the ID of the store.
pub(crate) const XIAOMI_GETAPPS: &str = "xiaomi-getapps";

/// Effective options that only Xiaomi GetApps has.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct XiaomiGetAppsConfig {
    /// Which store to ask if the query names no country.
    pub region: GetAppsRegion,
}

/// One of the two stores that Xiaomi runs. They have different apps.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GetAppsRegion {
    /// The store for mainland China.
    #[default]
    Cn,
    /// The store for other countries.
    Global,
}

/// Options that only Xiaomi GetApps has, see [`XiaomiGetAppsConfig`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(missing_docs, reason = "documented in XiaomiGetAppsConfig")]
pub struct XiaomiGetAppsLayer {
    pub region: Option<GetAppsRegion>,
}

impl XiaomiGetAppsLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        Self {
            region: upper.region.or(self.region),
        }
    }
}

impl From<XiaomiGetAppsLayer> for XiaomiGetAppsConfig {
    fn from(layer: XiaomiGetAppsLayer) -> Self {
        Self {
            region: layer.region.unwrap_or_default(),
        }
    }
}

/// The `[stores.xiaomi-getapps]` table, which also has the options that every store has.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
pub(super) struct XiaomiGetAppsTable {
    proxy: Option<super::ProxyUrl>,
    max_concurrent_requests: Option<std::num::NonZeroU16>,
    min_request_interval_ms: Option<std::num::NonZeroU32>,
    region: Option<GetAppsRegion>,
}

impl From<XiaomiGetAppsTable> for (StoreLayer, XiaomiGetAppsLayer) {
    fn from(table: XiaomiGetAppsTable) -> Self {
        let common = StoreLayer {
            proxy: table.proxy,
            max_concurrent_requests: table.max_concurrent_requests,
            min_request_interval_ms: table.min_request_interval_ms,
        };
        let own = XiaomiGetAppsLayer {
            region: table.region,
        };
        (common, own)
    }
}
