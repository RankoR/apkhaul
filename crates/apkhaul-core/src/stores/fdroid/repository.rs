use serde::Serialize;

use crate::config::{Config, RepositoryLayer};
use crate::model::{Checksum, DownloadUrl};
use crate::{Error, Result};

/// Name, address, and SHA-256 of the certificate.
///
/// Checked on 2026-12-25 against the index of each repository and what its owner publishes:
/// <https://f-droid.org/docs/Release_Channels_and_Signing_Keys/>,
/// <https://apt.izzysoft.de/fdroid/index/info>, <https://guardianproject.info/fdroid/>, and
/// <https://github.com/microg/GmsCore/wiki/Downloads>.
const BUILT_IN: [(&str, &str, &str); 4] = [
    (
        "f-droid",
        "https://f-droid.org/repo",
        "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab",
    ),
    (
        "izzyondroid",
        "https://apt.izzysoft.de/fdroid/repo",
        "3bf0d6abfeae2f401707b6d966be743bf0eee49c2561b9ba39073711f628937a",
    ),
    (
        "guardianproject",
        "https://guardianproject.info/fdroid/repo",
        "b7c2eefd8dac7806af67dfcd92eb18126bc08312a7f2d6f3862e46013c7a6135",
    ),
    (
        "microg",
        "https://microg.org/fdroid/repo",
        "9bd06727e62796c0130eb6dab39b73157451582cbd138e86c468acc395d14165",
    ),
];

/// Where a repository is and which key signs its index.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Repository {
    id: String,
    url: DownloadUrl,
    fingerprint: Checksum,
    mirrors: Vec<DownloadUrl>,
}

impl Repository {
    /// Describes a repository.
    ///
    /// `id` becomes the [`Store::id`](crate::store::Store::id). `fingerprint` is SHA-256 of the
    /// certificate in hexadecimal. There may be spaces or colons between the digits, and `sha256:`
    /// before them.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the ID has other characters than `a` to `z`, digits, and hyphens,
    /// if the address has a query or a fragment, or if the fingerprint is malformed.
    pub fn new(id: &str, url: DownloadUrl, fingerprint: &str) -> Result<Self> {
        let is_valid = |byte: u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-');
        if id.is_empty() || !id.bytes().all(is_valid) {
            return Err(Error::InvalidConfig(format!(
                "the ID of the repository {id:?} may only have the characters a-z, 0-9, and -"
            )));
        }
        let fingerprint = Checksum::from_fingerprint(fingerprint)
            .map_err(|error| invalid(id, &format!("the fingerprint is {error}")))?;
        Ok(Self {
            url: check_address(id, url)?,
            id: id.to_owned(),
            fingerprint,
            mirrors: Vec::new(),
        })
    }

    /// Adds other addresses of the same repository. They are tried in this order if the others fail or
    /// have an older index than the one in the cache.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if one has a query or a fragment.
    pub fn with_mirrors(mut self, mirrors: Vec<DownloadUrl>) -> Result<Self> {
        for mirror in mirrors {
            self.mirrors.push(check_address(&self.id, mirror)?);
        }
        Ok(self)
    }

    /// A repository that this library knows: `f-droid`, `izzyondroid`, `guardianproject`, or
    /// `microg`.
    #[must_use]
    pub fn built_in(id: &str) -> Option<Self> {
        let (id, url, fingerprint) = BUILT_IN.into_iter().find(|(known, ..)| *known == id)?;
        Self::new(id, DownloadUrl::parse(url).ok()?, fingerprint).ok()
    }

    /// The built-in repositories with the changes that the configuration makes, and then those that
    /// it adds.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if an option is missing or malformed, or if the configuration has a
    /// fingerprint for a built-in repository.
    pub fn all(config: &Config) -> Result<Vec<Self>> {
        let is_built_in = |id: &str| BUILT_IN.iter().any(|(known, ..)| *known == id);
        let mut all = Vec::new();
        for (id, ..) in BUILT_IN {
            let layer = config.repositories.get(id).cloned().unwrap_or_default();
            if let Some(repository) = Self::built_in(id) {
                all.push(repository.changed_by(layer)?);
            }
        }
        let added = config.repositories.iter();
        for (id, layer) in added.filter(|(id, _)| !is_built_in(id)) {
            let RepositoryLayer {
                url: Some(url),
                fingerprint: Some(fingerprint),
                mirrors,
            } = layer.clone()
            else {
                return Err(invalid(id, "it needs a url and a fingerprint"));
            };
            let repository = Self::new(id, url, &fingerprint)?;
            all.push(repository.with_mirrors(mirrors.unwrap_or_default())?);
        }
        Ok(all)
    }

    fn changed_by(mut self, layer: RepositoryLayer) -> Result<Self> {
        if layer.fingerprint.is_some() {
            return Err(invalid(
                &self.id,
                "the fingerprint of a built-in repository can't be changed",
            ));
        }
        if let Some(url) = layer.url {
            self.url = check_address(&self.id, url)?;
        }
        self.with_mirrors(layer.mirrors.unwrap_or_default())
    }

    /// Says what an error from this address means. A `401` is about an account only if the address is from
    /// the configuration, because nobody can have one at the others.
    pub(super) fn explain(&self, address: &DownloadUrl, error: Error) -> Error {
        let address = address.expose().as_str();
        let is_built_in = BUILT_IN.iter().any(|(_, url, _)| *url == address);
        match error {
            Error::Http {
                status: Some(401), ..
            } if !is_built_in => Error::AuthRequired(format!(
                "the address of the repository {} needs a user name and a password, or other ones",
                self.id
            )),
            error => error,
        }
    }

    /// ID of the store.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// SHA-256 of the certificate that the index has to be signed with.
    #[must_use]
    pub const fn fingerprint(&self) -> Checksum {
        self.fingerprint
    }

    /// The main address and the mirrors.
    #[must_use]
    pub fn addresses(&self) -> (&DownloadUrl, &[DownloadUrl]) {
        (&self.url, &self.mirrors)
    }
}

fn check_address(id: &str, url: DownloadUrl) -> Result<DownloadUrl> {
    if url.expose().query().is_some() || url.expose().fragment().is_some() {
        return Err(invalid(
            id,
            "the address must not have a query; the fingerprint is an option of its own",
        ));
    }
    Ok(url)
}

fn invalid(id: &str, why: &str) -> Error {
    Error::InvalidConfig(format!("repository {id:?}: {why}"))
}
