use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};
use url::{Host, Url};

/// URL of an HTTP, HTTPS, or SOCKS5 proxy.
///
/// It may contain a password, so `Debug`, `Display`, and `Serialize` leave out the user
/// information, and [`expose`](Self::expose) is the one way to get the whole URL.
#[derive(Clone, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct ProxyUrl(Url);

/// The text isn't a proxy URL. The message doesn't repeat it, because it may contain a password.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("a proxy must be an http, https, socks5, or socks5h URL with a host and without a path")]
pub struct InvalidProxyUrl;

impl ProxyUrl {
    /// The whole URL. Don't log it or put it into an error.
    #[must_use]
    pub const fn expose(&self) -> &Url {
        &self.0
    }
}

impl FromStr for ProxyUrl {
    type Err = InvalidProxyUrl;

    fn from_str(url: &str) -> Result<Self, InvalidProxyUrl> {
        Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h"))
            // An unescaped `/`, `?`, or `#` in the password turns the rest of it into one of these
            // and the user name into the host.
            .filter(|url| {
                matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none()
            })
            // `Url` checks the host only for http and https.
            .filter(|url| url.host_str().is_some_and(|host| Host::parse(host).is_ok()))
            .map(Self)
            .ok_or(InvalidProxyUrl)
    }
}

impl TryFrom<String> for ProxyUrl {
    type Error = InvalidProxyUrl;

    fn try_from(url: String) -> Result<Self, InvalidProxyUrl> {
        url.parse()
    }
}

impl fmt::Display for ProxyUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}://{}",
            self.0.scheme(),
            self.0.host_str().unwrap_or_default()
        )?;
        self.0.port().map_or(Ok(()), |port| write!(f, ":{port}"))
    }
}

impl fmt::Debug for ProxyUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ProxyUrl({self})")
    }
}

impl Serialize for ProxyUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
