use serde::{Deserialize, Serialize};

/// Effective options for checking who signed a package, from the `[signers]` table.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SignersConfig {
    /// Whether to ask Google Play who signs an app that another store delivers. Google learns then
    /// which app it is.
    pub google_play: bool,
    /// Whether `apkhaul download` looks once a week for a newer local list, if there is one. See
    /// [`ListUpdater::is_due`](crate::signers::ListUpdater::is_due).
    pub auto_update: bool,
}

/// Options of the `[signers]` table, see [`SignersConfig`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
#[expect(missing_docs, reason = "documented in SignersConfig")]
pub struct SignersLayer {
    pub google_play: Option<bool>,
    pub auto_update: Option<bool>,
}

impl SignersLayer {
    pub(super) fn overridden_by(self, upper: Self) -> Self {
        Self {
            google_play: upper.google_play.or(self.google_play),
            auto_update: upper.auto_update.or(self.auto_update),
        }
    }
}

impl From<SignersLayer> for SignersConfig {
    fn from(layer: SignersLayer) -> Self {
        Self {
            google_play: layer.google_play.unwrap_or(true),
            auto_update: layer.auto_update.unwrap_or(true),
        }
    }
}
