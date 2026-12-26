//! The error type of the library.

use std::path::PathBuf;
use std::time::Duration;

use serde::ser::{Serialize, SerializeStruct, Serializer};

use crate::model::{Abi, Checksum, PackageId, TrustLevel, VersionQuery};

#[cfg(test)]
mod tests;

/// Result of a library call.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why an operation failed.
///
/// The variant decides whether the resolver tries the next store and which exit code the user
/// gets, so an adapter must not report a block, an auth failure, or a response it can't parse as
/// one of the "not found" variants. Neither the messages nor the sources may contain credentials or
/// download URLs.
///
/// The JSON form has the [`kind`](Self::kind) and the message together with those of the sources.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The store doesn't have the package.
    #[error("package {0} not found")]
    NotFound(PackageId),

    /// The store has the package, but not the requested version.
    #[error("version {version} of {package} not found")]
    VersionNotFound {
        /// Requested package.
        package: PackageId,
        /// Requested version.
        version: VersionQuery,
    },

    /// The version exists, but not for any of the requested ABIs.
    #[error("{package} has no build for {}", join(requested))]
    ArchNotAvailable {
        /// Requested package.
        package: PackageId,
        /// Requested ABIs in order of preference.
        requested: Vec<Abi>,
    },

    /// The store has the package, but doesn't offer it in the country that the request is for.
    #[error("{package} isn't available in {}", region.as_deref().unwrap_or("the country of the account or the connection"))]
    RegionNotAvailable {
        /// Requested package.
        package: PackageId,
        /// Requested country, or `None` if the store chose it by the account or the IP address.
        region: Option<String>,
    },

    /// The store or its release is less trusted than requested.
    #[error("the trust level is {level}, but at least {minimum} is required")]
    Untrusted {
        /// Level of the release, or the highest one that the store can have.
        level: TrustLevel,
        /// Requested level.
        minimum: TrustLevel,
    },

    /// The store or the proxy needs credentials that the user can configure, or it rejected those.
    ///
    /// A store that rejects what apkhaul itself signs in with isn't this, but an [`Http`](Self::Http).
    #[error("authentication required: {0}")]
    AuthRequired(String),

    /// The store answers, but refuses more requests for now.
    #[error("rate limited{}", retry_hint(*retry_after))]
    RateLimited {
        /// How long the store asked to wait, if it said so.
        retry_after: Option<Duration>,
    },

    /// The store served a CAPTCHA or another anti-bot page instead of an answer.
    #[error("blocked by the anti-bot protection of the store")]
    BlockedByAntiBot,

    /// A file doesn't have the checksum it must have.
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// Checksum the store or the user named.
        expected: Checksum,
        /// Checksum of the file.
        actual: Checksum,
    },

    /// A file doesn't have the size it must have.
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        /// Size the store named.
        expected: u64,
        /// Size of the file, or as much of it as was received before it became too large.
        actual: u64,
    },

    /// A signature is invalid, or the file is signed by someone else.
    #[error("signature mismatch: {0}")]
    SignatureMismatch(String),

    /// It was requested that Google Play shows who signs the package, but it doesn't.
    #[error("it isn't known who signs {package}: {}", reason.as_deref().unwrap_or("Google Play doesn't have it"))]
    SignerUnknown {
        /// Requested package.
        package: PackageId,
        /// Why Google Play wasn't asked or gave no answer, or `None` if it doesn't have the package.
        reason: Option<String>,
    },

    /// A file is another package, version, or build than the store said.
    #[error("not the requested package: {0}")]
    PackageMismatch(String),

    /// The store or the file format can't do what was asked.
    #[error("not supported: {0}")]
    Unsupported(String),

    /// The configuration is malformed or contradictory.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// A request failed, or the server answered with an unexpected status.
    #[error("{message}")]
    Http {
        /// Status of the response, or `None` if there was no response.
        status: Option<u16>,
        /// What failed.
        message: String,
        /// Underlying error. It must not contain the URL of the request.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// The destination exists, and overwriting it wasn't requested.
    #[error("{} already exists", .0.display())]
    AlreadyExists(PathBuf),

    /// A local file operation failed.
    #[error("{context}")]
    Io {
        /// What failed, with the path.
        context: String,
        /// Underlying error.
        source: std::io::Error,
    },

    /// Data doesn't have the format it must have.
    #[error("{0}")]
    Parse(String),
}

impl Error {
    /// Stable name of the variant for machine-readable output.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::VersionNotFound { .. } => "version_not_found",
            Self::ArchNotAvailable { .. } => "arch_not_available",
            Self::RegionNotAvailable { .. } => "region_not_available",
            Self::Untrusted { .. } => "untrusted",
            Self::AuthRequired(_) => "auth_required",
            Self::RateLimited { .. } => "rate_limited",
            Self::BlockedByAntiBot => "blocked_by_anti_bot",
            Self::ChecksumMismatch { .. } => "checksum_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::SignatureMismatch(_) => "signature_mismatch",
            Self::SignerUnknown { .. } => "signer_unknown",
            Self::PackageMismatch(_) => "package_mismatch",
            Self::Unsupported(_) => "unsupported",
            Self::InvalidConfig(_) => "invalid_config",
            Self::Http { .. } => "http",
            Self::AlreadyExists(_) => "already_exists",
            Self::Io { .. } => "io",
            Self::Parse(_) => "parse",
        }
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct("Error", 2)?;
        fields.serialize_field("kind", self.kind())?;
        fields.serialize_field("message", &describe(self))?;
        fields.end()
    }
}

/// Message of an error together with those of its sources.
#[must_use]
pub fn describe(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        message = format!("{message}: {error}");
        source = error.source();
    }
    message
}

/// Shortens serde's `invalid type: string "…", expected a map` to `expected a map`, because the value
/// may be secret.
pub(crate) fn without_value(message: &str) -> &str {
    const WITH_VALUE: [&str; 3] = ["invalid type: ", "invalid value: ", "unknown variant `"];
    if !WITH_VALUE.iter().any(|start| message.starts_with(start)) {
        return message;
    }
    // What follows the last match is ours: a value can only come before it.
    message
        .rfind(", expected ")
        .map_or("invalid value", |at| &message[at + ", ".len()..])
}

fn join(abis: &[Abi]) -> String {
    abis.iter()
        .map(|abi| abi.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn retry_hint(retry_after: Option<Duration>) -> String {
    retry_after.map_or_else(String::new, |wait| {
        format!(", retry after {} s", wait.as_millis().div_ceil(1000))
    })
}
