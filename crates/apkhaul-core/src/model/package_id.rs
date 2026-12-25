use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Longest package name the Android package manager accepts.
const MAX_LEN: usize = 223;

/// Android application ID, such as `org.example.app`.
///
/// It has at least two segments separated by dots. Each one starts with an ASCII letter and goes
/// on with ASCII letters, digits, and underscores.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(into = "String", try_from = "String")]
pub struct PackageId(String);

impl PackageId {
    /// Checks and wraps an application ID.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if `id` isn't a valid application ID.
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        if id.len() > MAX_LEN {
            return Err(Error::Parse(format!(
                "package ID is longer than {MAX_LEN} characters"
            )));
        }
        if !id.contains('.') || !id.split('.').all(is_segment) {
            return Err(Error::Parse(format!("invalid package ID {id:?}")));
        }
        Ok(Self(id))
    }

    /// The ID as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_segment(segment: &str) -> bool {
    segment.starts_with(|first: char| first.is_ascii_alphabetic())
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PackageId {
    type Err = Error;

    fn from_str(id: &str) -> Result<Self> {
        Self::new(id)
    }
}

impl TryFrom<String> for PackageId {
    type Error = Error;

    fn try_from(id: String) -> Result<Self> {
        Self::new(id)
    }
}

impl From<PackageId> for String {
    fn from(id: PackageId) -> Self {
        id.0
    }
}
