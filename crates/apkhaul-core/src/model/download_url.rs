use std::fmt;

use serde::{Deserialize, Serialize, Serializer};
use url::Url;

use crate::{Error, Result};

/// URL a file is downloaded from.
///
/// Stores sign these URLs, and the signature can be anywhere after the host. `Debug`, `Display`,
/// and `Serialize` therefore show only the origin, and [`expose`](Self::expose) is the one way to
/// get the whole URL.
#[derive(Clone, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct DownloadUrl(Url);

impl DownloadUrl {
    /// Reads an absolute `http` or `https` URL.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if `url` is anything else. The message doesn't repeat the URL.
    pub fn parse(url: &str) -> Result<Self> {
        let url = Url::parse(url)
            .map_err(|error| Error::Parse(format!("malformed download URL: {error}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::Parse("download URL is not http or https".into()));
        }
        Ok(Self(url))
    }

    /// The whole URL. Don't log it or put it into an error.
    #[must_use]
    pub const fn expose(&self) -> &Url {
        &self.0
    }
}

impl TryFrom<String> for DownloadUrl {
    type Error = Error;

    fn try_from(url: String) -> Result<Self> {
        Self::parse(&url)
    }
}

impl fmt::Display for DownloadUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.origin().ascii_serialization())
    }
}

impl fmt::Debug for DownloadUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DownloadUrl({self})")
    }
}

impl Serialize for DownloadUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
