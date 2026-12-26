//! Finds out who signs an app, to compare that with what a store delivers.
//!
//! A valid signature shows only that nobody has changed a package since it was signed. Google Play
//! shows the certificates of every app that it has, and most stores have the same packages.

mod google_play;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

use crate::Result;
use crate::config::Config;
use crate::model::{Checksum, PackageId};

pub use google_play::GooglePlaySigners;

/// Knows which signers Google Play shows for an app.
#[async_trait]
pub trait SignerLookup: fmt::Debug + Send + Sync {
    /// SHA-256 of each certificate that Google Play shows, at least one.
    ///
    /// If there are several, a package needs only one of them. If the developer has changed the key,
    /// it is the old one, and packages prove with it that they may have the new one.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`](crate::Error::NotFound) if Google Play doesn't have the app. Any other error
    /// means that nobody knows whether it does.
    async fn signers(&self, package: &PackageId) -> Result<Vec<Checksum>>;
}

/// Sets up the lookup without a request, or returns `None` if the configuration turns it off.
///
/// # Errors
///
/// [`Error::InvalidConfig`](crate::Error::InvalidConfig) if the options for the network can't be applied.
pub fn open(config: &Config) -> Result<Option<Arc<dyn SignerLookup>>> {
    if !config.signers.google_play {
        return Ok(None);
    }
    Ok(Some(Arc::new(GooglePlaySigners::new(config)?)))
}
