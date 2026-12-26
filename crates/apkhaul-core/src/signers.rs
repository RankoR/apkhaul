//! Finds out who signs an app, to compare that with what a store delivers.
//!
//! A valid signature shows only that nobody has changed a package since it was signed. Google Play
//! shows the certificates of every app that it has, and most stores have the same packages. A local copy
//! of what it has shown saves most of the requests.

mod google_play;
mod list;
mod update;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;

use crate::Result;
use crate::config::Config;
use crate::model::{Checksum, PackageId};

pub use google_play::GooglePlaySigners;
pub use list::SignerList;
pub use update::{ListUpdate, ListUpdater};

/// Where it is from which signers Google Play shows for an app.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignerSource {
    /// The [`SignerList`] on this computer. It can be outdated.
    LocalList,
    /// Google Play itself.
    GooglePlay,
}

/// Knows which signers Google Play shows for an app.
#[async_trait]
pub trait SignerLookup: fmt::Debug + Send + Sync {
    /// Where its answers are from.
    fn source(&self) -> SignerSource;

    /// SHA-256 of each certificate that Google Play shows, at least one.
    ///
    /// If there are several, a package needs only one of them. If the developer has changed the key,
    /// it is the old one, and packages prove with it that they may have the new one.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`](crate::Error::NotFound) if the [source](Self::source) doesn't have the app. Any
    /// other error means that nobody knows whether it does.
    async fn signers(&self, package: &PackageId) -> Result<Vec<Checksum>>;
}

/// Sets up the lookups without a request, in the order in which they should be asked. There is none if
/// `list` is `None` and the configuration turns off that Google Play is asked.
///
/// # Errors
///
/// [`Error::InvalidConfig`](crate::Error::InvalidConfig) if the options for the network can't be applied.
pub fn open(config: &Config, list: Option<SignerList>) -> Result<Vec<Arc<dyn SignerLookup>>> {
    let mut lookups: Vec<Arc<dyn SignerLookup>> = Vec::new();
    if let Some(list) = list {
        lookups.push(Arc::new(list));
    }
    if config.signers.google_play {
        lookups.push(Arc::new(GooglePlaySigners::new(config)?));
    }
    Ok(lookups)
}
