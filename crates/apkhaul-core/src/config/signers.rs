use serde::{Deserialize, Serialize};

/// Effective options for checking who signed a package, from the `[signers]` table.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SignersConfig {
    /// Whether to ask Google Play who signs an app that another store delivers. Google learns then
    /// which app it is.
    pub google_play: bool,
}

/// Options of the `[signers]` table, see [`SignersConfig`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
#[expect(missing_docs, reason = "documented in SignersConfig")]
pub struct SignersLayer {
    pub google_play: Option<bool>,
}

impl SignersLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        Self {
            google_play: upper.google_play.or(self.google_play),
        }
    }
}

impl From<SignersLayer> for SignersConfig {
    fn from(layer: SignersLayer) -> Self {
        Self {
            google_play: layer.google_play.unwrap_or(true),
        }
    }
}
