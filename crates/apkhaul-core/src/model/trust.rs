use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// How far a source is trusted to deliver what the developer published.
///
/// The levels are ordered: a greater one is more trusted.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLevel {
    /// A mirror or a store that anyone can upload to. Downloads from it are opt-in.
    ThirdPartyUntrusted,
    /// A third-party store that is known to vet its uploads.
    ThirdPartyTrusted,
    /// A store that developers publish to themselves, with no signed index to check against.
    OfficialStore,
    /// A source whose index signature and file checksums are verified.
    VerifiedOfficial,
}

impl TrustLevel {
    /// Lowest level that is accepted unless somebody asks for another one.
    pub const DEFAULT_MINIMUM: Self = Self::ThirdPartyTrusted;

    /// All levels, the least trusted one first.
    pub const ALL: [Self; 4] = [
        Self::ThirdPartyUntrusted,
        Self::ThirdPartyTrusted,
        Self::OfficialStore,
        Self::VerifiedOfficial,
    ];

    /// Name of the level, as in the JSON form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ThirdPartyUntrusted => "third_party_untrusted",
            Self::ThirdPartyTrusted => "third_party_trusted",
            Self::OfficialStore => "official_store",
            Self::VerifiedOfficial => "verified_official",
        }
    }
}

impl FromStr for TrustLevel {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        let mut levels = Self::ALL.into_iter();
        let level = levels.find(|level| level.as_str() == name);
        level.ok_or_else(|| Error::Parse(format!("unknown trust level {name:?}")))
    }
}

impl fmt::Display for TrustLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
