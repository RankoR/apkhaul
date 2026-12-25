use std::fmt;

use serde::{Deserialize, Serialize};

use super::Abi;

/// Which version of a package to look for.
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionQuery {
    /// The newest version the store offers.
    #[default]
    Latest,
    /// The version with this `versionName`.
    VersionName(String),
    /// The version with this `versionCode`.
    VersionCode(i64),
}

impl fmt::Display for VersionQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Latest => f.write_str("latest"),
            Self::VersionName(name) => f.write_str(name),
            Self::VersionCode(code) => write!(f, "code {code}"),
        }
    }
}

/// What to look for in a store.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResolveQuery {
    /// Requested version.
    pub version: VersionQuery,
    /// Acceptable ABIs, the preferred one first. Empty accepts any. A build without native code
    /// runs on all of them, so it always matches.
    pub abis: Vec<Abi>,
    /// API level of the device the package is for.
    pub target_sdk: Option<u32>,
    /// Return every matching variant of the version instead of the best one.
    pub all_variants: bool,
    /// Locale to ask the store for, such as `en-US`.
    pub locale: Option<String>,
    /// Country to ask the store for, such as `US`.
    pub region: Option<String>,
}
