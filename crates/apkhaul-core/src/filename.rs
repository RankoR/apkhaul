//! Names for downloaded files.
//!
//! A [`FilenameTemplate`] turns what a store says about a release into a path. The template is the
//! user's, but the values are the store's, so they can't add a directory, leave the one they are in,
//! or make a name that a system doesn't accept.

use std::fmt::Write;
use std::path::PathBuf;
use std::str::FromStr;

use aws_lc_rs::digest::{SHA256, digest};

use crate::model::{Abi, ArtifactKind, DownloadArtifact, ReleaseVariant, ResolvedRelease};
use crate::text::is_printable;
use crate::{Error, Result};

#[cfg(test)]
mod tests;

/// Longest name in bytes. Most file systems accept 255, and an extension and that of the partial
/// file are still to come.
const MAX_NAME: usize = 200;
/// Stands for what the store doesn't say.
const UNKNOWN: &str = "unknown";
/// Comes before the hash in a name that had to be changed. A value never has it in a name.
const HASH_MARK: char = '~';

/// Where to put the files of a build, relative to the output directory.
///
/// The text form is a path with `/` between directories and with these placeholders:
///
/// | Placeholder | Value |
/// | --- | --- |
/// | `{package}` | package ID |
/// | `{version_name}` | `versionName` |
/// | `{version_code}` | `versionCode` |
/// | `{abi}` | ABIs with `+` between them, or `universal` |
/// | `{source}` | ID of the store |
///
/// `unknown` stands for what the store doesn't say. The path has no extension: a build that is a
/// single file gets `.apk` or `.xapk`, and one of several files becomes a directory. The names in it
/// are those that Android uses: `base.apk`, `split_<name>.apk`, `base.dm`, and
/// `main.<versionCode>.<package>.obb`.
///
/// A name that isn't possible on every system, is too long, or could be read as that of something else
/// is changed and gets `~` and a hash of the original, so that it stays different from others. Builds
/// of a release that have the same path get a hash of what the store says about their files. The same
/// answers of a store always lead to the same paths. Two names can still differ only in their case or
/// in how an accent is encoded, and some file systems take them for the same one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilenameTemplate {
    directories: Vec<Vec<Part>>,
    name: Vec<Part>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Part {
    Text(String),
    Value(Placeholder),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Placeholder {
    Package,
    VersionName,
    VersionCode,
    Abi,
    Source,
}

impl Placeholder {
    const ALL: [(&str, Self); 5] = [
        ("package", Self::Package),
        ("version_name", Self::VersionName),
        ("version_code", Self::VersionCode),
        ("abi", Self::Abi),
        ("source", Self::Source),
    ];

    /// `None` if the store doesn't say it.
    fn value(self, release: &ResolvedRelease, variant: &ReleaseVariant) -> Option<String> {
        let value = match self {
            Self::Package => Some(release.package_id.to_string()),
            Self::VersionName => release.version_name.clone(),
            Self::VersionCode => variant.version_code.map(|code| code.to_string()),
            Self::Abi => Some(abis(&variant.abis)),
            Self::Source => Some(release.source.clone()),
        };
        value.filter(|value| !value.is_empty())
    }
}

/// Extension of the file if the build has only one.
fn single_extension(variant: &ReleaseVariant) -> Option<&'static str> {
    match variant.artifacts.as_slice() {
        [artifact] => Some(extension(artifact.kind)),
        _ => None,
    }
}

/// The order of the store means nothing.
fn abis(abis: &[Abi]) -> String {
    let mut abis = abis.to_vec();
    abis.sort_unstable();
    abis.dedup();
    let names: Vec<_> = abis.into_iter().map(Abi::as_str).collect();
    names.join("+")
}

impl FilenameTemplate {
    /// The template to use unless the user has another one. It has every placeholder, so that another
    /// version, build, or store has another path.
    pub const DEFAULT: &str = "{package}-{version_name}-{version_code}-{abi}-{source}";

    /// Path of a file, which has to be from `variant`, and that from `release`.
    #[must_use]
    pub fn path(
        &self,
        release: &ResolvedRelease,
        variant: &ReleaseVariant,
        artifact: &DownloadArtifact,
    ) -> PathBuf {
        let render = |parts: &[Part]| Name::render(parts, release, variant);
        let mut path: PathBuf = self
            .directories
            .iter()
            .map(|parts| render(parts).finish())
            .collect();
        let mut name = render(&self.name);
        let has_same_path = |other: &&ReleaseVariant| {
            single_extension(other) == single_extension(variant)
                && self.parts().all(|part| match part {
                    Part::Text(_) => true,
                    Part::Value(it) => it.value(release, other) == it.value(release, variant),
                })
        };
        if release.variants.iter().filter(has_same_path).count() > 1 {
            name.distinguish(&variant.artifacts);
        }
        if let Some(extension) = single_extension(variant) {
            path.push(format!("{}.{extension}", name.finish()));
        } else {
            // A file of another package could have this name.
            name.needs_hash |= is_name_of_file(&name.safe);
            path.push(name.finish());
            path.push(name_in_directory(release, variant, artifact));
        }
        path
    }

    fn parts(&self) -> impl Iterator<Item = &Part> {
        self.directories.iter().chain([&self.name]).flatten()
    }
}

impl FromStr for FilenameTemplate {
    type Err = Error;

    fn from_str(template: &str) -> Result<Self> {
        let mut directories = template
            .split('/')
            .map(parse_name)
            .collect::<Result<Vec<_>>>()?;
        // `split` returns at least one part.
        let name = directories.pop().unwrap_or_default();
        let last = template.to_ascii_lowercase();
        if [".apk", ".xapk"].iter().any(|it| last.ends_with(it)) {
            return Err(invalid("the extension is added to it, so leave it out"));
        }
        Ok(Self { directories, name })
    }
}

fn parse_name(text: &str) -> Result<Vec<Part>> {
    if text.is_empty() {
        return Err(invalid(
            "it must be a relative path with a name between all slashes",
        ));
    }
    // This includes `.` and `..`. Windows removes such an end.
    if text.ends_with(['.', ' ']) {
        return Err(invalid("a name in it ends with a dot or a space"));
    }
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (before, after) = match rest.split_once('{') {
            Some((before, after)) => (before, Some(after)),
            None => (rest, None),
        };
        if let Some(char) = before
            .chars()
            .find(|char| *char == '}' || !is_allowed(*char))
        {
            return Err(invalid(&format!("{char:?} isn't possible in a name")));
        }
        if !before.is_empty() {
            parts.push(Part::Text(before.to_owned()));
        }
        let Some(after) = after else { break };
        let (name, after) = after
            .split_once('}')
            .ok_or_else(|| invalid("a placeholder has no closing brace"))?;
        let known = Placeholder::ALL.iter().find(|(known, _)| *known == name);
        let Some((_, placeholder)) = known else {
            let known = Placeholder::ALL.map(|(name, _)| format!("{{{name}}}"));
            return Err(invalid(&format!(
                "unknown placeholder {:?}, expected one of {}",
                format!("{{{name}}}"),
                known.join(", ")
            )));
        };
        parts.push(Part::Value(*placeholder));
        rest = after;
    }
    Ok(parts)
}

fn invalid(why: &str) -> Error {
    Error::Parse(format!("invalid file name template: {why}"))
}

/// Whether a character is possible in a name on every system and doesn't change how the rest looks.
fn is_allowed(char: char) -> bool {
    !matches!(
        char,
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | HASH_MARK
    ) && is_printable(char)
}

/// One name of a path while it is put together.
#[derive(Default)]
struct Name {
    /// What it is made of, in a form that no other parts have. The hash is that of this text.
    original: String,
    safe: String,
    needs_hash: bool,
}

impl Name {
    fn render(parts: &[Part], release: &ResolvedRelease, variant: &ReleaseVariant) -> Self {
        let mut name = Self::default();
        for part in parts {
            match part {
                Part::Text(text) => name.push_text(text),
                Part::Value(placeholder) => match placeholder.value(release, variant) {
                    Some(value) => {
                        name.push_value(&value);
                        // It would look like a missing one, or like a part of the version before it.
                        name.needs_hash |= value == UNKNOWN
                            || (*placeholder == Placeholder::VersionCode && value.starts_with('-'));
                    }
                    None => name.push_text(UNKNOWN),
                },
            }
        }
        name
    }

    fn push_text(&mut self, text: &str) {
        self.original.push_str(text);
        self.safe.push_str(text);
    }

    fn push_value(&mut self, mut value: &str) {
        self.describe(value);
        // A dot at the start would hide the file.
        if self.safe.is_empty()
            && let Some(rest) = value.strip_prefix('.')
        {
            self.safe.push('_');
            self.needs_hash = true;
            value = rest;
        }
        for char in value.chars() {
            let is_allowed = is_allowed(char);
            self.needs_hash |= !is_allowed;
            self.safe.push(if is_allowed { char } else { '_' });
        }
    }

    /// Adds a text to the original. The length shows where it ends.
    fn describe(&mut self, text: &str) {
        // Writing to a string can't fail.
        let _ = write!(self.original, "{}:{text}", text.len());
    }

    /// Adds what the store says about the files to the text that is hashed.
    fn distinguish(&mut self, artifacts: &[DownloadArtifact]) {
        for DownloadArtifact {
            kind,
            name,
            size,
            checksums,
            // It can be another one each time.
            url: _,
        } in artifacts
        {
            self.describe(extension(*kind));
            self.describe(name.as_deref().unwrap_or_default());
            self.describe(&size.map(|size| size.to_string()).unwrap_or_default());
            for checksum in checksums {
                self.describe(&checksum.to_string());
            }
        }
        self.needs_hash = true;
    }

    fn finish(mut self) -> String {
        let kept = self.safe.trim_end_matches(['.', ' ']).len();
        let removed = self.safe.split_off(kept);
        self.safe.extend(removed.chars().map(|_| '_'));
        let is_reserved = is_reserved(&self.safe);
        if is_reserved {
            self.safe.insert(0, '_');
        }
        let is_changed = self.needs_hash || !removed.is_empty() || is_reserved;
        if !is_changed && self.safe.len() <= MAX_NAME {
            return self.safe;
        }
        let digest = digest(&SHA256, self.original.as_bytes());
        let mut end = String::from(HASH_MARK);
        for byte in &digest.as_ref()[..4] {
            let _ = write!(end, "{byte:02x}");
        }
        while self.safe.len() > MAX_NAME - end.len() {
            self.safe.pop();
        }
        self.safe + &end
    }
}

/// Whether Windows takes the name for a device. The extension doesn't matter there.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let is_port = port.is_some_and(|number| {
        let mut chars = number.chars();
        let is_number = matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³'));
        is_number && chars.next().is_none()
    });
    is_port || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
}

/// Whether a file of a build could have the name, or a part of it that is still being downloaded.
fn is_name_of_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let partial = name.strip_suffix(".info").unwrap_or(&name);
    let complete = partial.strip_suffix(".part").unwrap_or(&name);
    [".apk", ".xapk"].iter().any(|it| complete.ends_with(it))
}

const fn extension(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Apk | ArtifactKind::SplitApk => "apk",
        ArtifactKind::Xapk => "xapk",
        ArtifactKind::Obb => "obb",
        ArtifactKind::DexMetadata => "dm",
    }
}

/// Name of one of several files of a build, as Android calls it.
fn name_in_directory(
    release: &ResolvedRelease,
    variant: &ReleaseVariant,
    artifact: &DownloadArtifact,
) -> String {
    let given = artifact.name.as_deref().filter(|name| !name.is_empty());
    let unknown = || {
        let place = variant.artifacts.iter().position(|it| it == artifact);
        format!("{UNKNOWN}_{}", place.unwrap_or_default())
    };
    let mut name = Name::default();
    match (artifact.kind, given) {
        (ArtifactKind::Obb, Some(given)) => {
            if let Some(name) = expansion_file(given, release.package_id.as_str()) {
                return name;
            }
            name.push_value(given.strip_suffix(".obb").unwrap_or(given));
        }
        (ArtifactKind::Obb, None) => name.push_text(&unknown()),
        (ArtifactKind::SplitApk, None) => name.push_text(&format!("split_{}", unknown())),
        (ArtifactKind::SplitApk | ArtifactKind::DexMetadata, Some(given)) => {
            let given = given.strip_suffix(".apk").unwrap_or(given);
            name.push_text("split_");
            name.push_value(given.strip_prefix("split_").unwrap_or(given));
        }
        (ArtifactKind::Apk | ArtifactKind::Xapk | ArtifactKind::DexMetadata, _) => {
            name.push_text("base");
        }
    }
    format!("{}.{}", name.finish(), extension(artifact.kind))
}

/// Puts the name of an expansion file together again. An app finds it only by this name.
fn expansion_file(name: &str, package: &str) -> Option<String> {
    let (kind, rest) = name.split_once('.')?;
    let (code, rest) = rest.split_once('.')?;
    let kind = ["main", "patch"].into_iter().find(|it| *it == kind)?;
    let code: u32 = code.parse().ok()?;
    let is_package = rest.strip_suffix(".obb") == Some(package);
    is_package.then(|| format!("{kind}.{code}.{package}.obb"))
}
