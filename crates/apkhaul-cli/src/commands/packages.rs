//! What the commands for several packages have in common.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use apkhaul_core::Error;
use apkhaul_core::batch::PackageSpec;
use apkhaul_core::config::{Config, default_cache_dir};
use apkhaul_core::error::describe;
use apkhaul_core::model::TrustLevel;
use apkhaul_core::registry::{self, active_ids};
use apkhaul_core::resolver::{Cause, Outcome, PassedOver, Resolver, ResolverError};
use serde::Serialize;

use crate::output::{Exit, Failure, Output, Text, diagnose};
use crate::progress::Progress;

#[cfg(test)]
mod tests;

/// Finds the stores to ask for each package, without a request. Repeated packages are left out.
///
/// Each store is opened only once, so that all packages share its index, its login, and its limits.
pub fn with_stores(
    config: &Config,
    mut packages: Vec<PackageSpec>,
) -> Result<Vec<(PackageSpec, Resolver)>, Failure> {
    let mut seen = HashSet::new();
    packages.retain(|package| seen.insert(package.clone()));
    let default = active_ids(config);
    let ids_of = |package: &PackageSpec| package.sources.clone().unwrap_or_else(|| default.clone());
    let ids: Vec<_> = packages.iter().flat_map(ids_of).collect();
    let sources = registry::open(config, &ids, default_cache_dir().as_deref())?;

    let with_stores = packages.into_iter().map(|package| {
        let mut seen = HashSet::new();
        let mut ids = ids_of(&package);
        ids.retain(|id| seen.insert(id.clone()));
        let source = |id: &String| sources.iter().find(|source| source.store().id() == id);
        let resolver = Resolver::new(ids.iter().filter_map(source).cloned().collect())?;
        Ok((package, resolver))
    });
    with_stores.collect()
}

/// How a refused download is called. Nobody should take it for a package that just isn't there.
const REJECTED: &str = "REJECTED";

/// The JSON document.
#[derive(Serialize)]
struct Results<T> {
    /// In the order of the request.
    packages: Vec<Package<T>>,
}

#[derive(Serialize)]
struct Package<T> {
    /// The package as it is written on the command line.
    request: String,
    #[serde(flatten)]
    result: PackageResult<T>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum PackageResult<T> {
    Ok(T),
    Failed(ResolverError),
    /// An error that ends the batch came before it.
    NotTried,
}

/// A result that says which stores couldn't help.
pub trait Report: Serialize + Text {
    fn passed_over(&self) -> &[PassedOver];

    /// What the user should know before using it.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Runs a command for one package after another and shows each result as soon as it is there.
pub async fn for_each<T: Report>(
    packages: Vec<(PackageSpec, Resolver)>,
    output: Output,
    mut run: impl AsyncFnMut(&PackageSpec, &Resolver, Option<Progress>) -> Result<T, ResolverError>,
) -> Result<Exit, Failure> {
    let count = packages.len();
    let mut results = Results {
        packages: Vec::new(),
    };
    let mut is_over = false;
    for (number, (package, resolver)) in (1..).zip(packages) {
        let request = package.to_string();
        let result = if is_over {
            PackageResult::NotTried
        } else {
            let progress = output.has_progress().then(|| {
                Progress::start(match count {
                    1 => request.clone(),
                    _ => format!("[{number}/{count}] {request}"),
                })
            });
            match run(&package, &resolver, progress).await {
                Ok(result) => PackageResult::Ok(result),
                Err(error) => {
                    is_over = error.ends_a_batch();
                    PackageResult::Failed(error)
                }
            }
        };
        let package = Package { request, result };
        package.show(output)?;
        results.packages.push(package);
    }
    results.sum_up(output);
    output.format.print_json(&results)?;
    Ok(results.exit())
}

impl<T: Report> Package<T> {
    fn show(&self, output: Output) -> Result<(), Failure> {
        for (label, message) in self.messages(output.quiet) {
            diagnose(label, &message);
        }
        if let PackageResult::Ok(_) = self.result {
            output.format.print_text(self)?;
        }
        Ok(())
    }

    /// What stderr says about it, each message with its label.
    fn messages(&self, quiet: bool) -> Vec<(&'static str, String)> {
        let request = &self.request;
        match &self.result {
            PackageResult::Ok(result) => {
                let mut messages = Vec::new();
                let passed_over = result.passed_over();
                if !quiet && !passed_over.is_empty() {
                    let message = format!("{request}: passed over {}", in_short(passed_over));
                    messages.push(("note", message));
                }
                let warnings = result.warnings().into_iter();
                messages.extend(warnings.map(|it| ("warning", format!("{request}: {it}"))));
                messages
            }
            PackageResult::Failed(error) => {
                let mark = match error.cause {
                    Cause::Rejected => format!("{REJECTED}: "),
                    _ => String::new(),
                };
                let mut message = format!("{request}: {mark}{}", describe(error));
                if !error.passed_over.is_empty() {
                    message += &format!(": {}", in_short(&error.passed_over));
                }
                vec![("error", message)]
            }
            PackageResult::NotTried => Vec::new(),
        }
    }
}

impl<T: Text> Text for Package<T> {
    fn lines(&self) -> Vec<String> {
        let PackageResult::Ok(result) = &self.result else {
            return Vec::new();
        };
        let mut lines = result.lines();
        if let Some(first) = lines.first_mut() {
            *first = format!("{}: {first}", self.request);
        }
        lines
    }
}

/// Which stores couldn't deliver and why. The library has logged the details of what went wrong.
fn in_short(passed_over: &[PassedOver]) -> String {
    let stores = passed_over.iter().map(|it| {
        let reason = it.error.kind().replace('_', " ");
        let mark = match it.outcome {
            Outcome::Rejected => format!("{REJECTED}: "),
            Outcome::Failed => "failed: ".to_owned(),
            Outcome::Unavailable | Outcome::Unsupported | Outcome::Untrusted => String::new(),
        };
        format!("{} ({mark}{reason})", it.source)
    });
    stores.collect::<Vec<_>>().join(", ")
}

impl<T> Results<T> {
    fn exit(&self) -> Exit {
        let has = |is_it: fn(&PackageResult<T>) -> bool| {
            let mut results = self.packages.iter().map(|package| &package.result);
            results.any(is_it)
        };
        // Even if no package was left, because the exit code shouldn't depend on their order.
        if has(|it| matches!(it, PackageResult::Failed(error) if error.ends_a_batch())) {
            return Exit::Fatal;
        }
        let has_success = has(|it| matches!(it, PackageResult::Ok(_)));
        let has_failure = has(|it| matches!(it, PackageResult::Failed(_)));
        let is_broken = has(|it| match it {
            PackageResult::Failed(error) => {
                !matches!(error.cause, Cause::NotFound | Cause::Rejected)
            }
            _ => false,
        });
        match (has_success, has_failure) {
            (_, false) => Exit::Success,
            (true, true) => Exit::Partial,
            (false, true) if is_broken => Exit::Fatal,
            (false, true) => Exit::Rejected,
        }
    }

    /// Says at the end what is missing, because a long output hides single errors.
    fn sum_up(&self, output: Output) {
        let mut missing = BTreeMap::<_, Vec<_>>::new();
        let (mut is_old, mut is_foreign) = (false, false);
        let mut untrusted = BTreeSet::new();
        for Package { request, result } in &self.packages {
            let what = match result {
                PackageResult::Ok(_) => continue,
                PackageResult::NotTried => "not tried",
                PackageResult::Failed(error) => {
                    let skipped = error.passed_over.iter();
                    let skipped = skipped.filter(|it| is_below_default(&it.error));
                    untrusted.extend(skipped.map(|it| it.source.as_str()));
                    match &error.cause {
                        Cause::NotFound => "not found",
                        Cause::Rejected => REJECTED,
                        Cause::Stopped { error, .. } => {
                            if let Error::AlreadyExists(path) = error {
                                is_foreign |= is_partial(path);
                                is_old |= !is_partial(path);
                            }
                            "failed"
                        }
                        Cause::Unsupported | Cause::Failed => "failed",
                    }
                }
            };
            missing.entry(what).or_default().push(request.as_str());
        }
        if self.packages.len() > 1 && !missing.is_empty() {
            let count: usize = missing.values().map(Vec::len).sum();
            let parts = missing.iter().map(|(what, requests)| match *what {
                REJECTED => format!("{} {what} ({})", requests.len(), requests.join(", ")),
                _ => format!("{} {what}", requests.len()),
            });
            let parts = parts.collect::<Vec<_>>().join(", ");
            let all = self.packages.len();
            diagnose(
                "error",
                &format!("{count} of {all} packages are missing: {parts}"),
            );
        }
        if is_foreign {
            output.hint(
                "hint",
                "a file for partial downloads that isn't from apkhaul stays, even with --overwrite; \
                 move it away, or choose another --output-dir",
            );
        }
        if is_old {
            output.hint(
                "hint",
                "--overwrite replaces files of earlier runs; if packages of the same run have the same path, \
                 they need a --filename-template with more placeholders",
            );
        }
        if !untrusted.is_empty() {
            let stores = untrusted.into_iter().collect::<Vec<_>>().join(", ");
            output.hint(
                "hint",
                &format!("--allow-untrusted also accepts files from {stores}"),
            );
        }
    }
}

/// Whether a store was skipped only because nobody has said how far to trust it. Whoever has asked for a
/// higher level needs no hint about a lower one.
fn is_below_default(error: &Error) -> bool {
    matches!(error, Error::Untrusted { minimum, .. } if *minimum == TrustLevel::DEFAULT_MINIMUM)
}

/// Whether it is one of the files for a partial download, which are next to the file itself.
fn is_partial(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "part" || extension == "info")
}
