use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Hash function of a [`Checksum`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksumAlgorithm {
    /// SHA-256.
    Sha256,
    /// SHA-1. Detects damage, but not a deliberate replacement.
    Sha1,
    /// MD5. Detects damage, but not a deliberate replacement.
    Md5,
}

impl ChecksumAlgorithm {
    const ALL: [Self; 3] = [Self::Sha256, Self::Sha1, Self::Md5];

    /// Lowercase name, as in the text form of a [`Checksum`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha1 => "sha1",
            Self::Md5 => "md5",
        }
    }
}

/// Checksum of a file. The text form is `sha256:<hex>`.
#[derive(Clone, Copy, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(into = "String", try_from = "String")]
pub enum Checksum {
    /// SHA-256 digest.
    Sha256([u8; 32]),
    /// SHA-1 digest.
    Sha1([u8; 20]),
    /// MD5 digest.
    Md5([u8; 16]),
}

impl Checksum {
    /// Reads a digest in hexadecimal of either case.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if `hex` isn't a digest of this algorithm.
    pub fn from_hex(algorithm: ChecksumAlgorithm, hex: &str) -> Result<Self> {
        match algorithm {
            ChecksumAlgorithm::Sha256 => decode_hex(hex).map(Self::Sha256),
            ChecksumAlgorithm::Sha1 => decode_hex(hex).map(Self::Sha1),
            ChecksumAlgorithm::Md5 => decode_hex(hex).map(Self::Md5),
        }
        .ok_or_else(|| Error::Parse(format!("not a {} digest: {hex:?}", algorithm.as_str())))
    }

    /// Reads SHA-256 of a certificate the way that tools print it: in hexadecimal, perhaps with spaces or
    /// colons between the digits, or in the text form of a checksum.
    pub(crate) fn from_fingerprint(text: &str) -> Result<Self> {
        let text = text.trim();
        let digits = text.strip_prefix("sha256:").unwrap_or(text);
        Self::from_hex(ChecksumAlgorithm::Sha256, &digits.replace([' ', ':'], ""))
    }

    /// Hash function that produced the digest.
    #[must_use]
    pub const fn algorithm(&self) -> ChecksumAlgorithm {
        match self {
            Self::Sha256(_) => ChecksumAlgorithm::Sha256,
            Self::Sha1(_) => ChecksumAlgorithm::Sha1,
            Self::Md5(_) => ChecksumAlgorithm::Md5,
        }
    }

    /// The digest itself.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Sha256(digest) => digest,
            Self::Sha1(digest) => digest,
            Self::Md5(digest) => digest,
        }
    }
}

fn decode_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if pairs.len() != N || !rest.is_empty() {
        return None;
    }
    let mut digest = [0; N];
    for (byte, [high, low]) in digest.iter_mut().zip(pairs) {
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        *byte = u8::try_from(high << 4 | low).ok()?;
    }
    Some(digest)
}

impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.algorithm().as_str())?;
        self.as_bytes()
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Checksum {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (name, hex) = text
            .split_once(':')
            .ok_or_else(|| Error::Parse(format!("checksum {text:?} doesn't name its algorithm")))?;
        let algorithm = ChecksumAlgorithm::ALL
            .into_iter()
            .find(|algorithm| algorithm.as_str() == name)
            .ok_or_else(|| Error::Parse(format!("unknown checksum algorithm {name:?}")))?;
        Self::from_hex(algorithm, hex)
    }
}

impl TryFrom<String> for Checksum {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Checksum> for String {
    fn from(checksum: Checksum) -> Self {
        checksum.to_string()
    }
}
