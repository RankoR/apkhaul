//! Lists of packages to download, from the command line and from files.

use std::fmt::{self, Display};
use std::io::Read;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Deserializer};
use toml::Spanned;

use crate::model::{Abi, PackageId, VersionQuery};
use crate::resolver::SignerPin;
use crate::text::{line_at, line_breaks};
use crate::{Error, Result};

#[cfg(test)]
mod tests;

/// Longest file that is accepted. It has room for more packages than any store has requests for.
const MAX_FILE: usize = 16 << 20;

/// A package to download.
///
/// The text form is `<package>`, `<package>@<versionName>`, or `<package>@code:<versionCode>`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PackageSpec {
    /// Which package.
    pub package: PackageId,
    /// Which version of it.
    pub version: VersionQuery,
    /// Stores to ask for this package, instead of those for the whole batch.
    pub sources: Option<Vec<String>>,
    /// Acceptable ABIs for this package, instead of those for the whole batch.
    pub abis: Option<Vec<Abi>>,
    /// Who must have signed this package, or `None` for anyone.
    pub signers: Option<SignerPin>,
}

impl PackageSpec {
    const fn new(package: PackageId, version: VersionQuery) -> Self {
        Self {
            package,
            version,
            sources: None,
            abis: None,
            signers: None,
        }
    }
}

impl FromStr for PackageSpec {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (package, version) = match text.split_once('@') {
            Some((package, version)) => (package, parse_version(version)?),
            None => (text, VersionQuery::Latest),
        };
        Ok(Self::new(package.parse()?, version))
    }
}

impl fmt::Display for PackageSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.package.fmt(f)?;
        match &self.version {
            VersionQuery::Latest => Ok(()),
            VersionQuery::VersionName(name) => write!(f, "@{name}"),
            VersionQuery::VersionCode(code) => write!(f, "@code:{code}"),
        }
    }
}

/// Reads what follows the `@`.
fn parse_version(text: &str) -> Result<VersionQuery> {
    let Some(code) = text.strip_prefix("code:") else {
        if text.is_empty() {
            return Err(Error::Parse("the version is empty".into()));
        }
        return Ok(VersionQuery::VersionName(text.to_owned()));
    };
    // `parse` would also take a sign.
    let is_number = code.bytes().all(|byte| byte.is_ascii_digit());
    let code = code.parse().ok().filter(|_| is_number);
    code.map(VersionQuery::VersionCode)
        .ok_or_else(|| Error::Parse(format!("invalid versionCode in {text:?}")))
}

/// Format of a file with packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchFormat {
    /// The text form of a [`PackageSpec`] on each line. Empty lines are skipped, and so is
    /// everything from a `#` at the start of a line or after a space.
    Plain,
    /// Comma-separated values as in RFC 4180, with a header.
    Csv,
    /// A `[[package]]` table for each package. It has an `id` and optionally `version` (as after the
    /// `@` of a [`PackageSpec`]) or `version_code`, `sources`, `abis`, and `expected_signer` (one
    /// certificate as in [`SignerPin::new`] or a list).
    Toml,
}

impl BatchFormat {
    /// The format that the extension of a file stands for: `.csv`, `.toml`, or else a plain list.
    #[must_use]
    pub fn of_file(path: &Path) -> Self {
        let extension = path.extension().unwrap_or_default();
        if extension.eq_ignore_ascii_case("csv") {
            Self::Csv
        } else if extension.eq_ignore_ascii_case("toml") {
            Self::Toml
        } else {
            Self::Plain
        }
    }
}

/// Which columns of a CSV file matter. The case of their names doesn't.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CsvColumns {
    /// Column with the package IDs.
    pub package: String,
    /// Column with the versions, written as after the `@` of a [`PackageSpec`]. An empty field
    /// stands for the latest version. `None` is a column `version`, which may be missing.
    pub version: Option<String>,
}

/// Reads a file with packages. `name` is what the errors call it.
///
/// # Errors
///
/// - [`Error::Parse`] if the file is malformed, too long, or has no packages. The message has the
///   line.
/// - [`Error::Io`] if it can't be read
pub fn read_batch(
    name: &str,
    file: impl Read,
    format: BatchFormat,
    columns: &CsvColumns,
) -> Result<Vec<PackageSpec>> {
    let invalid = |why: &str| Error::Parse(format!("{name}: {why}"));
    let mut text = Vec::new();
    let limit = MAX_FILE as u64 + 1;
    file.take(limit)
        .read_to_end(&mut text)
        .map_err(|source| Error::Io {
            context: format!("can't read {name}"),
            source,
        })?;
    if text.len() > MAX_FILE {
        return Err(invalid(&format!("it is longer than {MAX_FILE} bytes")));
    }
    let text = String::from_utf8(text).map_err(|_| invalid("it isn't valid UTF-8"))?;
    // Programs on Windows put it at the start.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let packages = match format {
        BatchFormat::Plain => read_plain(text),
        BatchFormat::Csv => read_csv(text, columns),
        BatchFormat::Toml => read_toml(text),
    };
    let packages = packages.map_err(|why| invalid(&why))?;
    if packages.is_empty() {
        return Err(invalid("there are no packages in it"));
    }
    Ok(packages)
}

/// What is wrong with a file, and where.
fn at(line: u64, why: impl Display) -> String {
    format!("line {line}: {why}")
}

fn read_plain(text: &str) -> Result<Vec<PackageSpec>, String> {
    let mut packages = Vec::new();
    for (number, line) in (1..).zip(text.lines()) {
        let comment = line.char_indices().find(|(at, char)| {
            *char == '#' && line[..*at].chars().last().is_none_or(char::is_whitespace)
        });
        let line = comment.map_or(line, |(at, _)| &line[..at]).trim();
        if !line.is_empty() {
            packages.push(line.parse().map_err(|error| at(number, error))?);
        }
    }
    Ok(packages)
}

fn read_csv(text: &str, columns: &CsvColumns) -> Result<Vec<PackageSpec>, String> {
    let mut records = csv_records(text)?.into_iter();
    let Some(header) = records.next() else {
        return Ok(Vec::new());
    };
    let required = |name: &str| {
        let column = find_column(&header, name)?;
        column.ok_or_else(|| at(header.line, format!("no column is called {name:?}")))
    };
    let package = required(&columns.package)?;
    let version = match &columns.version {
        Some(name) => Some(required(name)?),
        None => find_column(&header, "version")?,
    };
    let packages = records.map(|record| {
        let (count, expected) = (record.fields.len(), header.fields.len());
        if count != expected {
            return Err(at(
                record.line,
                format!("the number of fields is {count}, but {expected} in the header"),
            ));
        }
        let field = |column: usize| record.fields[column].trim();
        let malformed = |error: Error| at(record.line, error);
        let id = field(package).parse().map_err(malformed)?;
        let version = match version.map(field) {
            None | Some("") => VersionQuery::Latest,
            Some(version) => parse_version(version).map_err(malformed)?,
        };
        Ok(PackageSpec::new(id, version))
    });
    packages.collect()
}

/// A line of a CSV file, or several if there are line breaks between quotes.
struct CsvRecord {
    /// Number of the first line.
    line: u64,
    fields: Vec<String>,
}

/// Splits a file as RFC 4180 says, and refuses what it doesn't allow: a quote in the wrong place could
/// otherwise turn the packages after it into a part of a field. Empty lines are skipped.
fn csv_records(text: &str) -> Result<Vec<CsvRecord>, String> {
    let mut records = Vec::new();
    let mut fields = Vec::new();
    let (mut rest, mut line, mut first_line) = (text, 1, 1);
    loop {
        let (field, after) = if let Some(quoted) = rest.strip_prefix('"') {
            let (field, after) =
                unquote(quoted).ok_or_else(|| at(line, "the quote is never closed"))?;
            line += line_breaks(&field);
            if !after.is_empty() && !after.starts_with([',', '\r', '\n']) {
                return Err(at(line, "there is text after a closing quote"));
            }
            (field, after)
        } else {
            let end = rest.find([',', '\r', '\n']).unwrap_or(rest.len());
            let (field, after) = rest.split_at(end);
            if field.contains('"') {
                return Err(at(
                    line,
                    "there is a quote in a field that doesn't start with one",
                ));
            }
            (field.to_owned(), after)
        };
        fields.push(field);
        if let Some(after) = after.strip_prefix(',') {
            rest = after;
            continue;
        }
        let fields = std::mem::take(&mut fields);
        let is_empty_line = fields.len() == 1 && fields[0].trim().is_empty();
        if !is_empty_line {
            let line = first_line;
            records.push(CsvRecord { line, fields });
        }
        let next = after
            .strip_prefix("\r\n")
            .or_else(|| after.strip_prefix(['\r', '\n']));
        let Some(next) = next else { return Ok(records) };
        line += 1;
        (rest, first_line) = (next, line);
    }
}

/// Splits after the closing quote. Two quotes stand for one.
fn unquote(text: &str) -> Option<(String, &str)> {
    let mut field = String::new();
    let mut rest = text;
    loop {
        let (before, after) = rest.split_once('"')?;
        field.push_str(before);
        let Some(after_two) = after.strip_prefix('"') else {
            return Some((field, after));
        };
        field.push('"');
        rest = after_two;
    }
}

fn find_column(header: &CsvRecord, name: &str) -> Result<Option<usize>, String> {
    let mut columns = (0..)
        .zip(&header.fields)
        .filter(|(_, it)| it.trim().eq_ignore_ascii_case(name));
    match (columns.next(), columns.next()) {
        (Some(_), Some(_)) => Err(at(header.line, format!("two columns are called {name:?}"))),
        (column, _) => Ok(column.map(|(index, _)| index)),
    }
}

/// A TOML file with packages.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, expecting = "a table")]
struct Manifest {
    #[serde(default)]
    package: Vec<Spanned<PackageTable>>,
}

/// One `[[package]]` table.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, expecting = "a table")]
struct PackageTable {
    id: PackageId,
    #[serde(default, deserialize_with = "version")]
    version: Option<VersionQuery>,
    version_code: Option<i64>,
    sources: Option<Vec<String>>,
    abis: Option<Vec<Abi>>,
    #[serde(default, deserialize_with = "signers")]
    expected_signer: Option<SignerPin>,
}

fn version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<VersionQuery>, D::Error> {
    let version = String::deserialize(deserializer)?;
    let version = parse_version(&version).map_err(serde::de::Error::custom)?;
    Ok(Some(version))
}

fn signers<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<SignerPin>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, expecting = "expected a string or a list of strings")]
    enum Signers {
        One(String),
        All(Vec<String>),
    }

    let signers = match Signers::deserialize(deserializer)? {
        Signers::One(signer) => vec![signer],
        Signers::All(signers) => signers,
    };
    let signers = SignerPin::new(&signers).map_err(|error| match error {
        // The prefix of this error would blame the configuration file.
        Error::InvalidConfig(why) => why,
        error => error.to_string(),
    });
    signers.map(Some).map_err(serde::de::Error::custom)
}

fn read_toml(text: &str) -> Result<Vec<PackageSpec>, String> {
    let manifest: Manifest =
        toml::from_str(text).map_err(|error| at(line_at(text, error.span()), error.message()))?;
    let packages = manifest.package.into_iter().map(|table| {
        let span = table.span();
        let package = table.into_inner().try_into();
        package.map_err(|why: &str| at(line_at(text, Some(span)), why))
    });
    packages.collect()
}

impl TryFrom<PackageTable> for PackageSpec {
    type Error = &'static str;

    fn try_from(table: PackageTable) -> Result<Self, Self::Error> {
        let version = match (table.version, table.version_code) {
            (Some(_), Some(_)) => return Err("the package has both a version and a version_code"),
            (version, None) => version.unwrap_or_default(),
            (None, Some(code)) if code < 0 => return Err("the version_code is negative"),
            (None, Some(code)) => VersionQuery::VersionCode(code),
        };
        if table.sources.as_ref().is_some_and(Vec::is_empty) {
            return Err("the package has an empty list of sources");
        }
        Ok(Self {
            package: table.id,
            version,
            sources: table.sources,
            abis: table.abis,
            signers: table.expected_signer,
        })
    }
}
