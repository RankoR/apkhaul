use serde::{Deserialize, Serialize};

use super::StoreLayer;

/// Name of the table with these options, and the ID of the store.
pub(crate) const TAPTAP: &str = "taptap";

/// Effective options that only TapTap has.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TapTapConfig {
    /// Which of the two stores to ask if the query doesn't name a country.
    pub region: TapTapRegion,
}

/// One of the two stores with the name TapTap. They have different games, and different builds of
/// the same game.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TapTapRegion {
    /// The store for all countries except China, [taptap.io](https://www.taptap.io).
    #[default]
    Global,
    /// The store for China, [taptap.cn](https://www.taptap.cn).
    Cn,
}

/// Options that only TapTap has, see [`TapTapConfig`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(missing_docs, reason = "documented in TapTapConfig")]
pub struct TapTapLayer {
    pub region: Option<TapTapRegion>,
}

impl TapTapLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        Self {
            region: upper.region.or(self.region),
        }
    }
}

impl From<TapTapLayer> for TapTapConfig {
    fn from(layer: TapTapLayer) -> Self {
        Self {
            region: layer.region.unwrap_or_default(),
        }
    }
}

/// The `[stores.taptap]` table, which also has the options that every store has.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
pub(super) struct TapTapTable {
    proxy: Option<super::ProxyUrl>,
    max_concurrent_requests: Option<std::num::NonZeroU16>,
    min_request_interval_ms: Option<std::num::NonZeroU32>,
    region: Option<TapTapRegion>,
}

impl From<TapTapTable> for (StoreLayer, TapTapLayer) {
    fn from(table: TapTapTable) -> Self {
        let common = StoreLayer {
            proxy: table.proxy,
            max_concurrent_requests: table.max_concurrent_requests,
            min_request_interval_ms: table.min_request_interval_ms,
        };
        let own = TapTapLayer {
            region: table.region,
        };
        (common, own)
    }
}
