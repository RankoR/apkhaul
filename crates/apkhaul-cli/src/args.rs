//! What the command line can say.

use std::path::PathBuf;

use apkhaul_core::Error;
use apkhaul_core::batch::PackageSpec;
use apkhaul_core::config::{Config, ConfigLayer, InvalidProxyUrl, NetworkLayer};
use apkhaul_core::error::describe;
use apkhaul_core::model::{Abi, ResolveQuery};
use apkhaul_core::registry::STORE_IDS;
use apkhaul_core::resolver::SignerPin;
use clap::error::ErrorKind;
use clap::{ArgAction, Args, Parser, Subcommand};

use crate::output::{Exit, Failure, Format, Output, unless_closed};

mod download;
mod find;
#[cfg(test)]
mod tests;

pub use download::DownloadArgs;
pub use find::FindArgs;

/// Name and help of arguments that name packages.
const PACKAGE: &str = "PACKAGE[@VERSION]";
const PACKAGE_HELP: &str = "\
Packages, such as org.example.app, or with a version: org.example.app@1.2 (versionName) or \
org.example.app@code:12 (versionCode)";

const EXIT_CODES: &str = "\
Exit codes:
  0  success
  1  fatal, usage, or configuration error, or everything failed and 3 doesn't fit
  2  some packages succeeded, and others failed
  3  nothing succeeded, because no store is known to have it or because a check refused it,
     or nothing was found";

/// Download free Android packages from multiple stores.
#[derive(Parser)]
#[command(
    name = "apkhaul",
    // Otherwise, clap takes the name of the file, and `report` doesn't recognize the usage of `auth`.
    bin_name = "apkhaul",
    version,
    arg_required_else_help = true,
    after_help = EXIT_CODES
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
#[command(next_help_heading = "Global options")]
pub struct GlobalArgs {
    /// Configuration file instead of the default one
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Format of the result on stdout; everything else goes to stderr
    #[arg(long, global = true, value_enum, default_value_t)]
    pub format: Format,

    /// Show what happens in detail; twice for even more
    #[arg(long, short, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Show no progress and no hints, but still all warnings and errors
    #[arg(long, short, global = true)]
    pub quiet: bool,

    // Not a `ProxyUrl`, because clap repeats a value that it can't parse, and this one can have a
    // password.
    /// Proxy for all requests (http, https, socks5, or socks5h)
    ///
    /// Other users of this computer can see a password in it. APKHAUL_PROXY and `proxy` in the table
    /// `[network]` of the configuration file keep it from them.
    #[arg(long, global = true, value_name = "URL")]
    proxy: Option<String>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Download packages from the first store that has them
    ///
    /// The stores are asked in the order that `apkhaul sources` shows. If one fails or delivers
    /// something that a check refuses, the next one is asked. The files of a package get to their places
    /// only after all of them have passed the checks: the size and the checksum that the store names,
    /// and the signature, package ID, version, and ABIs of each APK.
    ///
    /// F-Droid repositories vouch for the signer of a package. For other stores, it has to be the one that
    /// Google Play shows for the app, if it has the app. `apkhaul signers update` downloads a list that
    /// saves most of the requests for that.
    ///
    /// An interrupted download is continued by the next one.
    Download(Box<DownloadArgs>),

    /// List the versions of packages in all stores that can tell
    Versions {
        #[arg(value_name = PACKAGE, required = true, help = PACKAGE_HELP)]
        packages: Vec<PackageSpec>,

        #[command(flatten)]
        search: SearchArgs,
    },

    /// Find the package ID of an app by its name
    ///
    /// Google Play is asked, without an account, and the results are in its order. The first one is often
    /// another app than the one that was meant, so compare the title and the developer before a download.
    /// The developer has chosen both texts. INSTALLS is a lower limit.
    ///
    /// Only free apps are shown. If the app that was meant isn't free, the results are only others, even
    /// with a similar name.
    ///
    /// The exit code is 3 if Google Play has no result, and 1 if it couldn't be asked or refused to answer.
    Search(FindArgs),

    /// Show the stores, how far they are trusted, and which of them are asked
    ///
    /// CAN says what a store supports: `versions` that it can list them, @NAME and @code:N that a version
    /// can be requested by its name or its code. A store that can't list its versions often has only the
    /// current one, and then a request for another one doesn't find it.
    ///
    /// Of the address of an F-Droid repository, only the server is shown.
    Sources,

    /// Get credentials for a store
    #[command(subcommand)]
    Auth(AuthCommand),

    /// Manage the local list of signers
    #[command(subcommand)]
    Signers(SignersCommand),

    /// Verify the signature of an APK or XAPK file and show what it is
    ///
    /// The signature covers the APKs. Nothing vouches for other files in an XAPK, such as OBB files.
    ///
    /// Past signers are certificates that the current one has replaced, except those from which Android no
    /// longer accepts an update.
    Verify {
        /// The file
        file: PathBuf,

        #[command(flatten)]
        signer: SignerArgs,
    },
}

#[derive(Args)]
#[group(multiple = false)]
pub struct SignerArgs {
    /// SHA-256 of the certificate that the package has to be signed with
    ///
    /// It is hexadecimal, also with colons or spaces between the digits. If several certificates
    /// have signed the package, repeat the option for each one. A certificate that was replaced counts
    /// too if the package proves that it may update apps that are signed with it.
    #[arg(long, value_name = "SHA256")]
    expected_signer: Vec<String>,

    /// APK or XAPK file that the package has to have the same signer as
    #[arg(long, value_name = "FILE")]
    match_signer: Option<PathBuf>,
}

impl SignerArgs {
    pub const fn is_given(&self) -> bool {
        self.match_signer.is_some() || !self.expected_signer.is_empty()
    }

    /// The required signer, if there is one.
    pub async fn pin(&self) -> Result<Option<SignerPin>, Failure> {
        if let Some(file) = &self.match_signer {
            let pin = SignerPin::of_file(file).await;
            return pin.map(Some).map_err(|error| {
                Failure::from(error).in_context(&format!("--match-signer {}", file.display()))
            });
        }
        if self.expected_signer.is_empty() {
            return Ok(None);
        }
        let pin = SignerPin::new(&self.expected_signer);
        pin.map(Some)
            .map_err(|error| Failure::usage(format!("--expected-signer: {}", reason(&error))))
    }
}

/// What is wrong with an argument, without the words for a configuration file or a response.
pub fn reason(error: &Error) -> String {
    match error {
        Error::InvalidConfig(why) | Error::Parse(why) => why.clone(),
        error => describe(error),
    }
}

impl Command {
    /// The stores that the command names.
    pub fn sources(&self) -> &[String] {
        match self {
            Self::Download(args) => &args.search.sources,
            Self::Versions { search, .. } => &search.sources,
            Self::Search(_)
            | Self::Sources
            | Self::Auth(_)
            | Self::Signers(_)
            | Self::Verify { .. } => &[],
        }
    }
}

/// Which stores to ask, and for what device.
#[derive(Args)]
pub struct SearchArgs {
    /// Stores to ask, in this order, with commas between them
    #[arg(long, value_name = "ID", value_delimiter = ',')]
    sources: Vec<String>,

    /// Acceptable ABIs with commas between them, the preferred one first
    ///
    /// They have the names of Android: arm64-v8a, armeabi-v7a, armeabi, x86, x86_64, riscv64, mips, or
    /// mips64. A build without native code always fits. Without this option, each store decides.
    #[arg(long, value_name = "ABI", value_delimiter = ',')]
    abi: Vec<Abi>,

    /// API level of the device
    #[arg(long, value_name = "LEVEL")]
    target_sdk: Option<u32>,

    /// Locale to ask the stores for, such as en-US
    #[arg(long)]
    locale: Option<String>,

    /// Country to ask the stores for, such as US
    #[arg(long)]
    region: Option<String>,
}

impl SearchArgs {
    /// What to look for if it is this package.
    pub fn query(&self, package: &PackageSpec) -> ResolveQuery {
        ResolveQuery {
            version: package.version.clone(),
            abis: package.abis.clone().unwrap_or_else(|| self.abi.clone()),
            target_sdk: self.target_sdk,
            all_variants: false,
            locale: self.locale.clone(),
            region: self.region.clone(),
        }
    }

    /// Checks the options that a store would refuse.
    pub fn validate(&self) -> Result<(), Failure> {
        let query = ResolveQuery {
            locale: self.locale.clone(),
            region: self.region.clone(),
            ..ResolveQuery::default()
        };
        query
            .validate()
            .map_err(|error| Failure::usage(reason(&error)))
    }
}

#[derive(Subcommand)]
pub enum AuthCommand {
    /// Exchange an OAuth token of a Google account for an AAS token
    ///
    /// To get the OAuth token, open <https://accounts.google.com/EmbeddedSetup> in a browser, sign
    /// in, and copy the value of the cookie `oauth_token`. It works only once.
    ///
    /// The command asks for it, or reads it from stdin if that isn't a terminal. The AAS token on
    /// stdout gives access to the account and stays valid, so keep it secret. For downloads, set
    /// GOOGLE_EMAIL and GOOGLE_AAS_TOKEN, or `email` and `aas_token` in the table
    /// `[stores.google-play]` of the configuration file.
    #[command(verbatim_doc_comment)]
    GooglePlay {
        /// Email of the account
        email: String,
    },
}

#[derive(Subcommand)]
pub enum SignersCommand {
    /// Download the newest list of signers, unless it is there already
    ///
    /// The list has the signers that Google Play has shown for about 600,000 apps. With it, `apkhaul
    /// download` asks Google Play only about apps that aren't in the list or have another signer there.
    /// It has about 30 MB and comes from <https://github.com/RankoR/android-app-signers>.
    ///
    /// Once there is a list, `apkhaul download` does the same once a week.
    Update,
}

impl GlobalArgs {
    /// How results are shown.
    pub fn output(&self) -> Output {
        Output {
            format: self.format,
            quiet: self.quiet,
        }
    }

    /// The configuration with the options of the command line on top. `sources` replaces the stores to
    /// ask unless it is empty.
    pub fn config(&self, sources: &[String]) -> Result<Config, Failure> {
        let proxy = self.proxy.as_deref().map(str::parse).transpose();
        let proxy =
            proxy.map_err(|error: InvalidProxyUrl| Failure::usage(format!("--proxy: {error}")))?;
        let network = NetworkLayer {
            proxy,
            ..NetworkLayer::default()
        };
        let options = ConfigLayer {
            sources: (!sources.is_empty()).then(|| sources.to_vec()),
            network,
            ..ConfigLayer::default()
        };
        Ok(Config::load(self.config.as_deref(), options, &STORE_IDS)?)
    }
}

/// Prints the help or the version if that was asked for, or else what is wrong with the arguments.
pub fn report(error: &clap::Error) -> Exit {
    if !error.use_stderr() {
        return match unless_closed(error.print()) {
            Ok(()) => Exit::Success,
            Err(error) => {
                let failure = Failure::unwritable(error);
                Format::Text.fail(&failure);
                failure.exit
            }
        };
    }
    // It could be the OAuth token, which must not get into the log of a script.
    let is_extra = matches!(
        error.kind(),
        ErrorKind::UnknownArgument | ErrorKind::InvalidSubcommand
    );
    if is_extra && error.render().to_string().contains("Usage: apkhaul auth") {
        let why = error.kind();
        let failure = Failure::usage(format!(
            "{why}; the OAuth token is read from stdin or a prompt"
        ));
        requested_format().fail(&failure);
        return failure.exit;
    }
    // There is no other place to report a failure of this to.
    let _ = error.print();
    let message = error.render().to_string();
    let message = match error.kind() {
        // It is only the help.
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => "no command is given",
        // The usage follows.
        _ => message.split("\n\n").next().unwrap_or_default(),
    };
    let message = message.strip_prefix("error: ").unwrap_or(message);
    let failure = Failure::usage(message);
    requested_format().fail_silently(&failure);
    failure.exit
}

/// The format in arguments that have something wrong. clap reads nothing after the first mistake.
fn requested_format() -> Format {
    let args: Vec<_> = std::env::args_os().take_while(|arg| arg != "--").collect();
    let is_json = args.iter().any(|arg| arg == "--format=json")
        || args.windows(2).any(|args| args == ["--format", "json"]);
    if is_json { Format::Json } else { Format::Text }
}
