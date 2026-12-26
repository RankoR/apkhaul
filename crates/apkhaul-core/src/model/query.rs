use std::fmt;

use serde::{Deserialize, Serialize};

use super::Abi;
use crate::{Error, Result};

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

impl ResolveQuery {
    /// Checks the form of the region and the locale without asking a store.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if one is malformed.
    pub fn validate(&self) -> Result<()> {
        self.country()?;
        match &self.locale {
            Some(locale) if normalized_locale(locale).is_none() => {
                Err(Error::Parse(format!("invalid locale {locale:?}")))
            }
            _ => Ok(()),
        }
    }

    /// The region as a country code in capital letters.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if it isn't two ASCII letters.
    pub(crate) fn country(&self) -> Result<Option<String>> {
        let Some(region) = &self.region else {
            return Ok(None);
        };
        if region.len() != 2 || !region.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(Error::Parse(format!("invalid country {region:?}")));
        }
        Ok(Some(region.to_ascii_uppercase()))
    }
}

/// `en_US` for `en-US` or `en_US`, or `None` for something that isn't a locale.
pub(crate) fn normalized_locale(locale: &str) -> Option<String> {
    let parts: Vec<_> = locale.split(['-', '_']).collect();
    let is_part = |part: &&str| {
        matches!(part.len(), 1..=8) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    let is_language =
        matches!(parts[0].len(), 2 | 3) && parts[0].bytes().all(|byte| byte.is_ascii_alphabetic());
    (is_language && parts.len() <= 4 && parts.iter().all(is_part)).then(|| parts.join("_"))
}
