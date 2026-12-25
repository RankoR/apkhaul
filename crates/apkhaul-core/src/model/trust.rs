use serde::{Deserialize, Serialize};

/// How far a source is trusted to deliver what the developer published.
///
/// The levels are ordered: a greater one is more trusted.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLevel {
    /// A mirror or a store that anyone can upload to. Downloads from it are opt-in.
    ThirdPartyUntrusted,
    /// A third-party store that is known to vet its uploads.
    ThirdPartyTrusted,
    /// A store that developers publish to themselves, with no signed index to check against.
    OfficialStore,
    /// A source whose index signature and file checksums are verified.
    VerifiedOfficial,
}
