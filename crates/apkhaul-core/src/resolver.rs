//! Finds a release in several stores, downloads it, and checks that it is the requested one.

mod files;
mod known_signer;
mod report;
mod signer;
mod verify;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::task::JoinSet;

use crate::download::{DownloadRequest, Progress, ProgressCallback};
use crate::error::describe;
use crate::model::{
    ArtifactKind, DownloadArtifact, PackageId, ReleaseVariant, ResolveQuery, ResolvedRelease,
    TrustLevel, VersionQuery,
};
use crate::registry::Source;
use crate::signers::SignerLookup;
use crate::{Error, Result};

use files::{Files, same_path, used_paths};
use known_signer::KnownSigners;

pub use files::path_key;
pub use known_signer::{SignerCheck, SignerPolicy};
pub use report::{
    Cause, DownloadReport, DownloadedArtifact, DownloadedVariant, ListedVersion, Outcome,
    PassedOver, ResolverError, SignatureCoverage, VersionReport,
};
pub use signer::SignerPin;

/// Most files that a release may have, and most that are open at once, with those of stores that failed.
/// Each one keeps two file handles open, and a process may have only 256, which is a usual default of
/// macOS. A base APK and 19 splits for each of five ABIs still fit.
const MAX_FILES: usize = 100;

/// A package to download.
#[derive(Clone, Debug)]
pub struct PackageRequest {
    /// The package.
    pub package_id: PackageId,
    /// Which release of it, and for what device.
    pub query: ResolveQuery,
    /// Lowest acceptable trust level. A store that can't reach it isn't even asked.
    pub min_trust: TrustLevel,
    /// Who must have signed every APK, or `None` if `signer_policy` decides.
    pub signers: Option<SignerPin>,
    /// What to do if there is no `signers`, and Google Play shows another signer or none.
    pub signer_policy: SignerPolicy,
    /// Replace files that exist at the destinations.
    pub overwrite: bool,
}

impl PackageRequest {
    /// Request for the newest release that is trusted by default, from any signer except one that
    /// contradicts Google Play.
    #[must_use]
    pub fn new(package_id: PackageId) -> Self {
        Self {
            package_id,
            query: ResolveQuery::default(),
            min_trust: TrustLevel::DEFAULT_MINIMUM,
            signers: None,
            signer_policy: SignerPolicy::default(),
            overwrite: false,
        }
    }
}

/// Chooses the path of a file.
///
/// It gets the release, one of its variants, and one of the files of this variant. What the store says
/// in them is hostile, so sanitize it before it becomes a part of the path.
///
/// Every file needs a path of its own, also on a file system that ignores case. If two get the same one,
/// the store counts as failed, because the names that it gave them are the likely reason.
pub type Destination<'a> = dyn Fn(&ResolvedRelease, &ReleaseVariant, &DownloadArtifact) -> Result<PathBuf>
    + Send
    + Sync
    + 'a;

/// What the resolver is doing.
#[derive(Clone, Copy, Debug)]
pub enum Event<'a> {
    /// It asks the store with this ID. Files of the store before aren't needed anymore.
    Source(&'a str),
    /// It downloads a file.
    File(FileProgress<'a>),
}

/// How far the download of a file is.
#[derive(Clone, Copy, Debug)]
pub struct FileProgress<'a> {
    /// ID of the store it comes from.
    pub source: &'a str,
    /// Where it will be.
    pub path: &'a Path,
    /// What it is.
    pub kind: ArtifactKind,
    /// Its number among the files of the release, counted from 1.
    pub number: usize,
    /// How many files the release has.
    pub count: usize,
    /// How far it is.
    pub progress: Progress,
}

/// Receives what the resolver is doing. It is called often and must return quickly.
pub type EventCallback = Arc<dyn Fn(Event<'_>) + Send + Sync>;

/// Asks several stores for a package, one after another.
#[derive(Clone, Debug)]
pub struct Resolver {
    sources: Vec<Source>,
    signers: Vec<Arc<dyn SignerLookup>>,
}

/// Why a store didn't deliver.
struct Failure {
    /// `None` if the search ends here.
    outcome: Option<Outcome>,
    error: Error,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let outcome = match error {
            Error::NotFound(_)
            | Error::VersionNotFound { .. }
            | Error::ArchNotAvailable { .. }
            | Error::RegionNotAvailable { .. } => Some(Outcome::Unavailable),
            Error::Unsupported(_) => Some(Outcome::Unsupported),
            Error::Untrusted { .. } | Error::SignerUnknown { reason: None, .. } => {
                Some(Outcome::Untrusted)
            }
            Error::RateLimited { .. }
            | Error::BlockedByAntiBot
            | Error::Http { .. }
            | Error::SignerUnknown { .. }
            | Error::Parse(_) => Some(Outcome::Failed),
            Error::ChecksumMismatch { .. }
            | Error::SizeMismatch { .. }
            | Error::SignatureMismatch(_)
            | Error::PackageMismatch(_) => Some(Outcome::Rejected),
            Error::InvalidConfig(_)
            | Error::AuthRequired(_)
            | Error::Io { .. }
            | Error::AlreadyExists(_) => None,
        };
        Self { outcome, error }
    }
}

impl Failure {
    /// Failure of [`Pending::inspect`](crate::download::Pending::inspect). A file that can't be read as a
    /// package or whose signature can't be verified is as useless as one with a wrong signature.
    fn of_inspection(error: Error) -> Self {
        let failure = Self::from(error);
        Self {
            outcome: failure.outcome.map(|_| Outcome::Rejected),
            ..failure
        }
    }
}

impl Resolver {
    /// Uses these stores in this order.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if there is none.
    pub fn new(sources: Vec<Source>) -> Result<Self> {
        if sources.is_empty() {
            return Err(Error::InvalidConfig("there is no store to ask".into()));
        }
        Ok(Self {
            sources,
            signers: Vec::new(),
        })
    }

    /// Compares the signers of packages with what these lookups say, if there are any.
    /// [`signers::open`](crate::signers::open) has those that the configuration asks for.
    ///
    /// They are asked in this order. The next one is asked if one doesn't have the app or has another signer
    /// than the package, because its answer can be outdated. What the last one with the app says counts.
    #[must_use]
    pub fn with_signer_lookups(mut self, signers: Vec<Arc<dyn SignerLookup>>) -> Self {
        self.signers = signers;
        self
    }

    /// Downloads a release from the first store that has it.
    ///
    /// The next store is asked if one doesn't have the release or is less trusted than requested, if it
    /// fails, and if a check refuses a file. The last two are logged as warnings. An error that is about
    /// the configuration, an account, or the local files ends the search.
    ///
    /// # Checks
    ///
    /// All files of the release are downloaded first. They get to their destinations only after each
    /// variant has passed these checks:
    ///
    /// - The size and the checksums are those that the store named.
    /// - What the store calls an APK or an XAPK is one.
    /// - Every APK has a valid signature, and [`SignerPin`] allows its signer.
    /// - Every APK is from the requested package. The `versionCode` is the requested one and the one that
    ///   the store named.
    /// - A requested `versionName` is that in the package. If only the store calls the version so, it has
    ///   to name the right `versionCode` too. If the package has no name or only a reference to a resource,
    ///   the word of the store is enough. Both are logged as warnings.
    /// - The APKs are one base APK and its splits, with the same `versionCode` and signers.
    /// - The native code of all APKs together runs on one of the requested ABIs.
    /// - Without a [`SignerPin`], the signer is one that Google Play shows, if the resolver has
    ///   [lookups](Self::with_signer_lookups). [`SignerPolicy`] says what happens if Google Play shows none.
    ///   This check is left out if the store
    ///   [vouches for the signer](crate::store::StoreCapabilities::vouches_for_signer). The lookup starts when
    ///   a store has the release, and runs while the files are downloaded.
    ///
    /// If one variant doesn't pass, none of the release is used.
    ///
    /// Expansion files and `.dm` files have no signature, so only the store vouches for them, and for some
    /// only with a size. The same goes for what an XAPK has besides its APKs. See
    /// [`SignatureCoverage`].
    ///
    /// # Files
    ///
    /// Missing directories are created. While a file is incomplete or not checked yet, it has the name
    /// that [`download`](crate::download::download) describes. What a check refuses is removed. If a store
    /// fails and no other one delivers, its partial files stay, and the next call continues them.
    ///
    /// If a later store has a file for the same path, it takes over the partial file. It continues it if it
    /// names the same checksums. Otherwise, what the earlier store delivered is lost, even if the later one
    /// fails too.
    ///
    /// A release with more than 100 files isn't downloaded, and the store counts as failed. If those of
    /// several stores are more than that together, the partial files of the earlier ones are removed.
    ///
    /// If a file can't be moved to its destination, those that were moved before are removed. With
    /// [`overwrite`](PackageRequest::overwrite), what they had replaced is lost then.
    ///
    /// # Errors
    ///
    /// [`ResolverError`] says what the answers of the stores amount to and has the error of each one.
    pub async fn download(
        &self,
        request: &PackageRequest,
        destination: &Destination<'_>,
        on_event: Option<&EventCallback>,
    ) -> Result<DownloadReport, ResolverError> {
        check_query(&request.query)?;
        let mut signers = KnownSigners::new(request, &self.signers);
        let mut files = Files::default();
        let mut passed_over = Vec::new();
        for source in &self.sources {
            let target = (destination, on_event);
            let result = deliver(source, request, target, &mut files, &mut signers).await;
            let failure = match result {
                Ok(report) => {
                    return Ok(DownloadReport {
                        passed_over,
                        ..report
                    });
                }
                Err(failure) => failure,
            };
            match failure.outcome {
                Some(Outcome::Failed) | None => files.set_aside().await,
                Some(_) => files.discard().await,
            }
            let source = source.store.id().to_owned();
            match failure.outcome {
                Some(outcome) => passed_over.push(pass_over(
                    source,
                    &request.package_id,
                    outcome,
                    failure.error,
                )),
                None => {
                    let cause = Cause::Stopped {
                        source: Some(source),
                        error: failure.error,
                    };
                    return Err(ResolverError { cause, passed_over });
                }
            }
        }
        Err(ResolverError::of_all(passed_over))
    }

    /// Lists the versions that all stores have of a package. They are asked at the same time, whatever
    /// their trust levels are.
    ///
    /// # Errors
    ///
    /// [`ResolverError`] if no store named a version that matches. As long as one did, the errors of the
    /// others are only in the report. If the code for a store panics, this store counts as failed.
    pub async fn list_versions(
        &self,
        app_id: &PackageId,
        query: &ResolveQuery,
    ) -> Result<VersionReport, ResolverError> {
        check_query(query)?;
        let mut tasks = JoinSet::new();
        for (place, source) in self.sources.iter().enumerate() {
            let (store, app_id, query) = (source.store.clone(), app_id.clone(), query.clone());
            tasks.spawn(async move { (place, store.list_versions(&app_id, &query).await) });
        }
        // This is what stays if a task panics. Its message isn't repeated, because it can have a part of the
        // answer.
        let panicked = |_| Err(Error::Parse("a bug in apkhaul made the store fail".into()));
        let mut answers: Vec<_> = self.sources.iter().map(panicked).collect();
        while let Some(task) = tasks.join_next().await {
            if let Ok((place, answer)) = task {
                answers[place] = answer;
            }
        }

        let mut versions = Vec::new();
        let mut passed_over = Vec::new();
        for (source, answer) in self.sources.iter().zip(answers) {
            let source = source.store.id().to_owned();
            match answer {
                Ok(found) if found.is_empty() => {
                    let error = no_match(app_id, query);
                    passed_over.push(pass_over(source, app_id, Outcome::Unavailable, error));
                }
                Ok(found) => versions.extend(found.into_iter().map(|version| ListedVersion {
                    source: source.clone(),
                    version,
                })),
                Err(error) => {
                    let failure = Failure::from(error);
                    let outcome = failure.outcome.unwrap_or(Outcome::Failed);
                    passed_over.push(pass_over(source, app_id, outcome, failure.error));
                }
            }
        }
        if passed_over.len() == self.sources.len() {
            return Err(ResolverError::of_all(passed_over));
        }
        Ok(VersionReport {
            versions,
            passed_over,
        })
    }
}

/// The error for a store that has the package, but listed nothing. It doesn't say which part of the query
/// has no match, so a requested version counts more than the ABIs.
fn no_match(app_id: &PackageId, query: &ResolveQuery) -> Error {
    if query.version == VersionQuery::Latest && !query.abis.is_empty() {
        Error::ArchNotAvailable {
            package: app_id.clone(),
            requested: query.abis.clone(),
        }
    } else {
        Error::VersionNotFound {
            package: app_id.clone(),
            version: query.version.clone(),
        }
    }
}

fn check_query(query: &ResolveQuery) -> Result<(), ResolverError> {
    query.validate().map_err(|error| ResolverError {
        cause: Cause::Stopped {
            source: None,
            error,
        },
        passed_over: Vec::new(),
    })
}

fn check_trust(level: TrustLevel, minimum: TrustLevel) -> Result<()> {
    if level < minimum {
        return Err(Error::Untrusted { level, minimum });
    }
    Ok(())
}

fn pass_over(source: String, app_id: &PackageId, outcome: Outcome, error: Error) -> PassedOver {
    let reason = describe(&error);
    match outcome {
        Outcome::Failed => tracing::warn!(source, %app_id, error = reason, "a store failed"),
        Outcome::Rejected => {
            tracing::warn!(source, %app_id, error = reason, "refused what a store delivered");
        }
        _ => tracing::debug!(source, %app_id, error = reason, "a store can't deliver"),
    }
    PassedOver {
        source,
        outcome,
        error,
    }
}

/// Downloads a release from one store. If this fails, the caller decides about the `files`.
async fn deliver(
    source: &Source,
    request: &PackageRequest,
    (destination, on_event): (&Destination<'_>, Option<&EventCallback>),
    files: &mut Files,
    signers: &mut KnownSigners<'_>,
) -> Result<DownloadReport, Failure> {
    let store = source.store();
    let capabilities = store.capabilities();
    check_trust(capabilities.max_trust_level, request.min_trust)?;
    if let Some(on_event) = on_event {
        on_event(Event::Source(store.id()));
    }
    let release = store.resolve(&request.package_id, &request.query).await?;
    check_trust(release.trust_level, request.min_trust)?;
    signers.prepare(capabilities).await?;

    for download in downloads(request, &release, destination)? {
        files.open(download).await?;
    }
    let artifacts = release.variants.iter().flat_map(|it| &it.artifacts);
    let count = files.current().len();
    let mut downloaded = Vec::new();
    for (index, (file, artifact)) in files.current().iter_mut().zip(artifacts).enumerate() {
        let on_progress = on_event.map(|on_event| -> ProgressCallback {
            let (on_event, path) = (Arc::clone(on_event), file.dest().to_owned());
            let (source, kind) = (store.id().to_owned(), artifact.kind);
            Arc::new(move |progress| {
                on_event(Event::File(FileProgress {
                    source: &source,
                    path: &path,
                    kind,
                    number: index + 1,
                    count,
                    progress,
                }));
            })
        });
        downloaded.push(file.fetch(&source.client, on_progress.as_ref()).await?);
    }

    let mut inspected = files.current().iter().zip(downloaded);
    let mut variants = Vec::new();
    for variant in &release.variants {
        let mut apks = Vec::new();
        let mut reported = Vec::new();
        for (artifact, (file, downloaded)) in variant.artifacts.iter().zip(&mut inspected) {
            let kind = artifact.kind;
            let signature = SignatureCoverage::of(kind);
            let package = match signature {
                SignatureCoverage::Nothing => None,
                _ => Some(file.inspect(kind).await.map_err(Failure::of_inspection)?),
            };
            apks.extend(package.clone().map(|package| (kind, package)));
            reported.push(DownloadedArtifact {
                path: downloaded.path,
                kind,
                size: downloaded.size,
                sha256: downloaded.sha256,
                signature,
                package,
            });
        }
        variants.push(DownloadedVariant {
            package: verify::check(request, &release, variant, &apks)?,
            files: reported,
        });
    }
    let signer_check = signers.check(capabilities, &variants).await?;
    files.publish()?;
    files.clean_up().await;
    Ok(DownloadReport {
        source: store.id().to_owned(),
        package_id: request.package_id.clone(),
        version_name: release.version_name,
        trust_level: release.trust_level,
        signer_check,
        variants,
        passed_over: Vec::new(),
    })
}

/// Describes the downloads of all files of a release, each one to another path.
fn downloads(
    request: &PackageRequest,
    release: &ResolvedRelease,
    destination: &Destination<'_>,
) -> Result<Vec<DownloadRequest>> {
    let has_no_files = |variant: &ReleaseVariant| variant.artifacts.is_empty();
    if release.variants.is_empty() || release.variants.iter().any(has_no_files) {
        return Err(Error::Parse(
            "the store has the release, but named no files".into(),
        ));
    }
    let count: usize = release.variants.iter().map(|it| it.artifacts.len()).sum();
    if count > MAX_FILES {
        return Err(Error::Parse(format!(
            "the store named {count} files for the release, but there may be only {MAX_FILES}"
        )));
    }
    let mut used = HashSet::new();
    let mut downloads = Vec::new();
    for variant in &release.variants {
        for artifact in &variant.artifacts {
            let dest = destination(release, variant, artifact)?;
            // A partial file can't have the name of another file either.
            let paths = used_paths(&dest);
            if !paths.iter().all(|path| used.insert(path_key(path))) {
                return Err(same_path(&dest));
            }
            downloads.push(DownloadRequest {
                overwrite: request.overwrite,
                ..DownloadRequest::for_artifact(artifact, dest)
            });
        }
    }
    Ok(downloads)
}
