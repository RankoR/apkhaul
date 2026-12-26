//! The arguments of `apkhaul download`.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use apkhaul_core::Error;
use apkhaul_core::batch::{BatchFormat, CsvColumns, PackageSpec, read_batch};
use apkhaul_core::filename::FilenameTemplate;
use apkhaul_core::model::TrustLevel;
use apkhaul_core::resolver::SignerPolicy;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Args, ValueEnum};

use super::{PACKAGE, PACKAGE_HELP, SearchArgs, SignerArgs};
use crate::output::Failure;

/// Column of a CSV file with the package IDs, unless the user names another one.
const PACKAGE_COLUMN: &str = "package";

#[derive(Args)]
pub struct DownloadArgs {
    #[arg(value_name = PACKAGE, help = PACKAGE_HELP)]
    packages: Vec<PackageSpec>,

    /// File with the packages, or - for stdin
    ///
    /// It is a list with a package in each line and # before comments, a CSV file with a header, or a
    /// TOML file with a `[[package]]` table for each package. Such a table has an `id` and optionally
    /// `version` or `version_code`, `sources`, `abis`, and `expected_signer`.
    #[arg(long, value_name = "FILE", conflicts_with = "packages")]
    batch: Option<PathBuf>,

    /// Format of the file with the packages. By default, it follows from the extension .csv or .toml,
    /// and anything else is a plain list
    #[arg(long, value_name = "FORMAT")]
    batch_format: Option<BatchFormatArg>,

    /// Column of the CSV file with the package IDs [default: package]
    #[arg(long, value_name = "NAME")]
    csv_package_column: Option<String>,

    /// Column of the CSV file with the versions [default: version, if there is one]
    #[arg(long, value_name = "NAME")]
    csv_version_column: Option<String>,

    #[command(flatten)]
    pub search: SearchArgs,

    /// Download every build that matches instead of the best one
    #[arg(long)]
    pub all_variants: bool,

    /// Lowest acceptable trust level of a store
    #[arg(
        long,
        value_name = "LEVEL",
        default_value = TrustLevel::DEFAULT_MINIMUM.as_str(),
        value_parser = PossibleValuesParser::new(TrustLevel::ALL.map(TrustLevel::as_str))
            .try_map(|level| level.parse::<TrustLevel>())
    )]
    min_trust: TrustLevel,

    /// Accept files from any store, like `--min-trust third_party_untrusted`
    #[arg(long, conflicts_with = "min_trust")]
    allow_untrusted: bool,

    #[command(flatten)]
    pub signer: SignerArgs,

    /// Refuse a package if nothing shows who has to sign it
    ///
    /// Without this option, a package is accepted if Google Play doesn't have the app or can't be asked.
    /// F-Droid repositories and Google Play itself vouch for the signer.
    #[arg(long)]
    require_known_signer: bool,

    /// Accept a package with another signer than Google Play shows for the app
    ///
    /// A warning says which one Google Play shows. This has no effect on an expected signer.
    #[arg(long, conflicts_with_all = ["require_known_signer", "SignerArgs"])]
    ignore_signer_mismatch: bool,

    /// Directory for the files
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub output_dir: PathBuf,

    /// Path of a package in this directory, without the extension
    ///
    /// {package}, {version_name}, {version_code}, {abi}, and {source} stand for what they are called,
    /// and a / makes a directory. A package of several files becomes a directory with this name.
    #[arg(long, value_name = "TEMPLATE", default_value = FilenameTemplate::DEFAULT)]
    pub filename_template: FilenameTemplate,

    /// Replace existing files
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum BatchFormatArg {
    Plain,
    Csv,
    Toml,
}

impl From<BatchFormatArg> for BatchFormat {
    fn from(format: BatchFormatArg) -> Self {
        match format {
            BatchFormatArg::Plain => Self::Plain,
            BatchFormatArg::Csv => Self::Csv,
            BatchFormatArg::Toml => Self::Toml,
        }
    }
}

impl DownloadArgs {
    /// The packages to download.
    pub fn packages(&self) -> Result<Vec<PackageSpec>, Failure> {
        let packages = match &self.batch {
            Some(file) => self.read(file)?,
            // clap doesn't notice it, because a package on the command line rules out `--batch`.
            None if self.batch_format.is_some() || self.has_columns() => {
                return Err(Failure::usage(
                    "--batch-format, --csv-package-column, and --csv-version-column need --batch",
                ));
            }
            None if self.packages.is_empty() => {
                return Err(Failure::usage(
                    "no package is given; name one, or a file with several of them with --batch",
                ));
            }
            None => self.packages.clone(),
        };
        let is_single =
            self.batch.is_none() && packages.iter().all(|it| it.package == packages[0].package);
        if !is_single && self.signer.is_given() {
            return Err(Failure::usage(
                "--expected-signer and --match-signer are for a single package; in a TOML file, each \
                 package can have an expected_signer",
            ));
        }
        Ok(packages)
    }

    const fn has_columns(&self) -> bool {
        self.csv_package_column.is_some() || self.csv_version_column.is_some()
    }

    fn read(&self, file: &Path) -> Result<Vec<PackageSpec>, Failure> {
        let format = self.batch_format.map(BatchFormat::from);
        let format = format.unwrap_or_else(|| BatchFormat::of_file(file));
        if self.has_columns() && format != BatchFormat::Csv {
            return Err(Failure::usage(
                "--csv-package-column and --csv-version-column are for a CSV file; add --batch-format csv \
                 if it is one",
            ));
        }
        let package = self.csv_package_column.as_deref();
        let columns = CsvColumns {
            package: package.unwrap_or(PACKAGE_COLUMN).to_owned(),
            version: self.csv_version_column.clone(),
        };
        let packages = if file == Path::new("-") {
            read_batch("stdin", io::stdin().lock(), format, &columns)
        } else {
            let name = file.display().to_string();
            let opened = File::open(file).map_err(|source| Error::Io {
                context: format!("can't open {name}"),
                source,
            });
            opened.and_then(|file| read_batch(&name, file, format, &columns))
        };
        packages.map_err(|error| match error {
            Error::Parse(why) => Failure::usage(why),
            error => error.into(),
        })
    }

    /// What to do with a package whose signer isn't the one on Google Play.
    pub const fn signer_policy(&self) -> SignerPolicy {
        if self.require_known_signer {
            SignerPolicy::RequireKnown
        } else if self.ignore_signer_mismatch {
            SignerPolicy::AcceptAny
        } else {
            SignerPolicy::RefuseOther
        }
    }

    pub const fn min_trust(&self) -> TrustLevel {
        if self.allow_untrusted {
            TrustLevel::ThirdPartyUntrusted
        } else {
            self.min_trust
        }
    }
}
