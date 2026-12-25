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

    /// The same URL with `https`, for a store that names an unencrypted one although its server
    /// supports both.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if an unencrypted URL has another port than 80, because nothing says that this
    /// port speaks TLS. The message doesn't repeat the URL.
    pub(crate) fn encrypted(mut self) -> Result<Self> {
        let is_plain = self.0.scheme() == "http";
        // The default port of a scheme is never named, so it changes together with the scheme.
        if is_plain && (self.0.port().is_some() || self.0.set_scheme("https").is_err()) {
            return Err(Error::Parse(
                "download URL is unencrypted and can't be changed to https".into(),
            ));
        }
        Ok(self)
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
