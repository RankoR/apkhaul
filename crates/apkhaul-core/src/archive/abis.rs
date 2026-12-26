use std::collections::BTreeSet;

use serde::Serialize;

use super::zip::Entry;
use crate::model::Abi;
use crate::{Error, Result};

/// ABIs that a package has native code for.
///
/// The set is empty if there is no native code, so that the package runs on every ABI. The JSON form
/// is then `["universal"]`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(into = "Vec<Abi>")]
pub struct Abis(BTreeSet<Abi>);

impl Abis {
    /// Whether the package has no native code.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the package runs on this ABI.
    #[must_use]
    pub fn supports(&self, abi: Abi) -> bool {
        self.is_empty() || self.0.contains(&abi)
    }

    /// The ABIs in a fixed order.
    pub fn iter(&self) -> impl Iterator<Item = Abi> + '_ {
        self.0.iter().copied()
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    /// ABIs of the libraries in an APK, found the way the package installer does it.
    pub(super) fn of_libraries(entries: &[Entry]) -> Result<Self> {
        let mut known = BTreeSet::new();
        let mut unknown = None;
        for name in entries
            .iter()
            .filter_map(|entry| directory_of_library(&entry.name))
        {
            match native(name) {
                Some(abi) => {
                    known.insert(abi);
                }
                None => unknown = Some(name),
            }
        }
        match unknown {
            // An empty set would mean that the APK runs everywhere.
            Some(name) if known.is_empty() => Err(Error::Unsupported(format!(
                "native code only for the unknown ABI {name:?}"
            ))),
            _ => Ok(Self(known)),
        }
    }

    /// ABIs that the names of split APKs stand for.
    pub(super) fn of_splits<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        Self(
            names
                .filter_map(split_for_abi)
                .map(|(_, abi)| abi)
                .collect(),
        )
    }
}

/// The ABIs in the form of [`VersionInfo::abis`](crate::model::VersionInfo::abis), where an empty
/// list would mean that they are unknown.
impl From<Abis> for Vec<Abi> {
    fn from(abis: Abis) -> Self {
        if abis.is_empty() {
            vec![Abi::Universal]
        } else {
            abis.0.into_iter().collect()
        }
    }
}

/// `arm64-v8a` for `lib/arm64-v8a/libfoo.so`. The installer ignores other names.
fn directory_of_library(entry: &str) -> Option<&str> {
    let (directory, file) = entry.strip_prefix("lib/")?.split_once('/')?;
    let is_library = file.starts_with("lib") && file.ends_with(".so") && !file.contains('/');
    is_library.then_some(directory)
}

/// The module and the ABI of a split APK that is only for one ABI: `feature.` and `arm64-v8a` for
/// `feature.config.arm64_v8a`. For `config.arm64_v8a`, which belongs to the base APK, the module is
/// empty, and for `split_config.arm64_v8a` it is `split_`.
pub(crate) fn split_for_abi(name: &str) -> Option<(&str, Abi)> {
    let (module, config) = name.rsplit_once("config.")?;
    let is_split = module.is_empty() || module.ends_with(['.', '_']);
    is_split.then_some((module, abi_of_config(config)?))
}

/// Whether an APK is only for one language or screen density, so that it has no native code:
/// `config.en` or `split_config.xxhdpi`. The name of a feature module (`feature.config.en`) can't be
/// told from a package name, so those don't count.
pub(super) fn is_resource_split(name: &str) -> bool {
    let config = name.strip_prefix("split_").unwrap_or(name);
    let config = config.strip_prefix("config.").unwrap_or_default();
    let is_language =
        matches!(config.len(), 2 | 3) && config.bytes().all(|byte| byte.is_ascii_lowercase());
    is_language || config.ends_with("dpi")
}

fn abi_of_config(config: &str) -> Option<Abi> {
    // Only x86_64 has an underscore of its own.
    native(config).or_else(|| native(&config.replace('_', "-")))
}

fn native(name: &str) -> Option<Abi> {
    name.parse().ok().filter(|abi| *abi != Abi::Universal)
}
