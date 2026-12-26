//! The local list of signers. The format is described in
//! <https://github.com/RankoR/android-app-signers/blob/main/docs/format.md>.

use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use tokio::task::JoinError;

use super::{SignerLookup, SignerSource};
use crate::model::{Checksum, PackageId};
use crate::{Error, Result};

#[cfg(test)]
mod tests;

const FILE_NAME: &str = "signers.bin";

/// The key that signs the releases of android-app-signers, from its `signers.pub.pem`.
pub(super) const PUBLIC_KEY: [u8; 32] = [
    0x7a, 0x2c, 0xc9, 0x0d, 0x7f, 0xc9, 0x03, 0x43, 0x28, 0xda, 0x81, 0x71, 0xe9, 0xe2, 0xb1, 0xd2,
    0xc8, 0xfb, 0xcb, 0x77, 0xf9, 0xdf, 0xa1, 0xac, 0xa6, 0x81, 0xa2, 0xed, 0x65, 0xfe, 0xc4, 0xe2,
];

/// Largest list. All apps on Google Play together need about half of it.
const MAX_LEN: u64 = 256 << 20;

/// Its first second since 1970. The usual formats of a date end there.
const YEAR_10000: u64 = 253_402_300_800;

const MAGIC: &[u8; 8] = b"APPSIGN\0";
const VERSION: u32 = 1;
pub(super) const HEADER_LEN: usize = 32;
const NAME_LEN: usize = 16;
const SIGNER_LEN: usize = 32;
const SIGNATURE_LEN: usize = 64;

/// A copy of the signers that Google Play has shown for its apps, from
/// [android-app-signers](https://github.com/RankoR/android-app-signers).
///
/// Its publisher has signed it, and this is checked before anything else is read.
pub struct SignerList {
    content: Vec<u8>,
    header: Header,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Header {
    /// Number of records.
    count: usize,
    pub(super) built: SystemTime,
}

impl fmt::Debug for SignerList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignerList")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

impl Header {
    pub(super) fn parse(header: &[u8; HEADER_LEN]) -> Result<Self> {
        if !header.starts_with(MAGIC) {
            return Err(malformed("isn't one"));
        }
        let number = |at: usize| {
            let bytes = header[at..].first_chunk();
            bytes.map_or(0, |bytes| u32::from_be_bytes(*bytes))
        };
        if number(8) != VERSION {
            return Err(malformed("has a format that this version can't read"));
        }
        let count = usize::try_from(number(12)).map_err(|_| malformed("is too long"))?;
        let built = u64::from(number(16)) << 32 | u64::from(number(20));
        let built = Some(built).filter(|built| *built < YEAR_10000);
        let built = built.and_then(|built| UNIX_EPOCH.checked_add(Duration::from_secs(built)));
        Ok(Self {
            count,
            built: built.ok_or_else(|| malformed("has an impossible date"))?,
        })
    }

    /// Checks how long the whole file is.
    pub(super) fn check_len(self, len: u64) -> Result<()> {
        let records = self.count.checked_mul(NAME_LEN + SIGNER_LEN);
        let expected = records.and_then(|len| len.checked_add(HEADER_LEN + SIGNATURE_LEN));
        if expected.map(|len| len as u64) != Some(len) {
            return Err(malformed("has another length than it says"));
        }
        if len > MAX_LEN {
            return Err(malformed("is too long"));
        }
        Ok(())
    }
}

impl SignerList {
    /// Where the list is in a directory for data, such as
    /// [`default_data_dir`](crate::config::default_data_dir).
    #[must_use]
    pub fn path_in(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    /// Loads the list in this directory. `None` means that there is none.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] if it can't be read, [`Error::SignatureMismatch`] if it is damaged or from somebody
    /// else, and [`Error::Parse`] if its format is another one. The message has the path.
    pub async fn open(data_dir: &Path) -> Result<Option<Self>> {
        Self::open_signed_with(PUBLIC_KEY, data_dir).await
    }

    pub(super) async fn open_signed_with(key: [u8; 32], data_dir: &Path) -> Result<Option<Self>> {
        let path = Self::path_in(data_dir);
        let loaded = tokio::task::spawn_blocking(move || Self::load(&path, key)).await;
        loaded.map_err(aborted)?
    }

    fn load(path: &Path, key: [u8; 32]) -> Result<Option<Self>> {
        let file = match File::open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            file => file.map_err(unreadable(path))?,
        };
        let list = Self::read(file, path, key).map_err(|error| match error {
            Error::SignatureMismatch(what) => {
                Error::SignatureMismatch(format!("{}: {what}", path.display()))
            }
            Error::Parse(what) => Error::Parse(format!("{}: {what}", path.display())),
            error => error,
        });
        list.map(Some)
    }

    /// Reads an open file from its beginning.
    pub(super) fn read(mut file: File, path: &Path, key: [u8; 32]) -> Result<Self> {
        file.rewind().map_err(unreadable(path))?;
        let len = file.metadata().map_err(unreadable(path))?.len();
        if len > MAX_LEN {
            return Err(malformed("is too long"));
        }
        let mut content = Vec::new();
        let read = file.take(len).read_to_end(&mut content);
        read.map_err(unreadable(path))?;
        Self::parse(content, key)
    }

    pub(super) fn parse(content: Vec<u8>, key: [u8; 32]) -> Result<Self> {
        let signed = content.split_last_chunk::<SIGNATURE_LEN>();
        let (signed, signature) = signed.ok_or_else(|| malformed("is too short"))?;
        let key = UnparsedPublicKey::new(&ED25519, key);
        key.verify(signed, signature).map_err(|_| {
            let what = "the list of signers is damaged or not from its publisher";
            Error::SignatureMismatch(what.into())
        })?;
        let header = signed.first_chunk();
        let header = Header::parse(header.ok_or_else(|| malformed("is too short"))?)?;
        header.check_len(content.len() as u64)?;
        let list = Self { content, header };
        // The search needs it.
        if !list.names().is_sorted() {
            return Err(malformed("isn't sorted"));
        }
        Ok(list)
    }

    /// When it was built.
    #[must_use]
    pub const fn built(&self) -> SystemTime {
        self.header.built
    }

    /// How many apps it has.
    #[must_use]
    pub fn apps(&self) -> usize {
        self.names().chunk_by(|a, b| a == b).count()
    }

    /// The certificates of an app, none if the list doesn't have it.
    fn find(&self, package: &PackageId) -> Vec<Checksum> {
        let hash = digest(&SHA256, package.as_str().as_bytes());
        let name = &hash.as_ref()[..NAME_LEN];
        let names = self.names();
        let start = names.partition_point(|other| other.as_slice() < name);
        let same = names[start..].iter().take_while(|other| *other == name);
        let signers = self.certificates().iter().skip(start).take(same.count());
        signers.copied().map(Checksum::Sha256).collect()
    }

    /// The beginning of SHA-256 of the package name for each record.
    fn names(&self) -> &[[u8; NAME_LEN]] {
        let names = &self.content[HEADER_LEN..];
        names[..self.header.count * NAME_LEN].as_chunks().0
    }

    /// The certificate for each record.
    fn certificates(&self) -> &[[u8; SIGNER_LEN]] {
        let certificates = &self.content[HEADER_LEN + self.header.count * NAME_LEN..];
        certificates[..self.header.count * SIGNER_LEN].as_chunks().0
    }
}

#[async_trait]
impl SignerLookup for SignerList {
    fn source(&self) -> SignerSource {
        SignerSource::LocalList
    }

    async fn signers(&self, package: &PackageId) -> Result<Vec<Checksum>> {
        let signers = self.find(package);
        if signers.is_empty() {
            return Err(Error::NotFound(package.clone()));
        }
        Ok(signers)
    }
}

pub(super) fn aborted(error: JoinError) -> Error {
    Error::Io {
        context: "reading the list of signers was aborted".into(),
        source: error.into(),
    }
}

fn unreadable(path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let context = format!("can't read {}", path.display());
    |source| Error::Io { context, source }
}

pub(super) fn malformed(what: &str) -> Error {
    Error::Parse(format!("the list of signers {what}"))
}
