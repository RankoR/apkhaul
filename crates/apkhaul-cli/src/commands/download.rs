//! `apkhaul download`

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use apkhaul_core::Error;
use apkhaul_core::config::{Config, default_data_dir};
use apkhaul_core::error::describe;
use apkhaul_core::model::{DownloadArtifact, ReleaseVariant, ResolveQuery, ResolvedRelease};
use apkhaul_core::resolver::{
    DownloadReport, DownloadedArtifact, DownloadedVariant, EventCallback, PackageRequest,
    PassedOver, SignatureCoverage, SignerCheck, path_key,
};
use apkhaul_core::signers::{self, SignerSource};

use super::packages::{Report, for_each, with_stores};
use super::shown_abis;
use super::signers::{WeeklyUpdate, local_list};
use crate::args::DownloadArgs;
use crate::output::{Exit, Failure, Output, Text};

#[cfg(test)]
mod tests;

pub async fn download(
    config: &Config,
    args: &DownloadArgs,
    output: Output,
) -> Result<Exit, Failure> {
    args.search.validate()?;
    let packages = with_stores(config, args.packages()?)?;
    let signer = args.signer.pin().await?;
    let known_signers = signers::open(config, local_list().await?)?;
    let packages = packages.into_iter().map(|(package, resolver)| {
        let resolver = resolver.with_signer_lookups(known_signers.clone());
        (package, resolver)
    });
    let list_update = WeeklyUpdate::start(config, default_data_dir()).await?;
    // Replacing an existing file must not mean one that this run has just downloaded.
    let mut taken = HashSet::new();
    let result = for_each(
        packages.collect(),
        output,
        async |package, resolver, progress| {
            let request = PackageRequest {
                package_id: package.package.clone(),
                query: ResolveQuery {
                    all_variants: args.all_variants,
                    ..args.search.query(package)
                },
                min_trust: args.min_trust(),
                signers: package.signers.clone().or_else(|| signer.clone()),
                signer_policy: args.signer_policy(),
                overwrite: args.overwrite,
            };
            let place = |release: &ResolvedRelease,
                         variant: &ReleaseVariant,
                         artifact: &DownloadArtifact| {
                let path = args.filename_template.path(release, variant, artifact);
                let path = args.output_dir.join(path);
                if taken.contains(&path_key(&path)) {
                    return Err(Error::AlreadyExists(path));
                }
                Ok(path)
            };
            let on_event = progress
                .map(|progress| -> EventCallback { Arc::new(move |event| progress.show(event)) });
            let report = resolver
                .download(&request, &place, on_event.as_ref())
                .await?;
            for variant in &report.variants {
                taken.extend(variant.files.iter().map(|file| path_key(&file.path)));
            }
            Ok(report)
        },
    )
    .await;
    if let Some(update) = list_update {
        update.finish(output).await;
    }
    result
}

/// Says which other files are in the directory of a package of several files, if there are any.
///
/// Whoever installs all APKs in it would also take those of an earlier download, and Android refuses
/// such a mix. They can be files of the user, so they stay.
fn mixed_up(files: &[DownloadedArtifact]) -> Option<String> {
    // A single file isn't in a directory of its own.
    let [first, _, ..] = files else {
        return None;
    };
    let dir = first.path.parent()?;
    let others = other_files(dir, files);
    (!others.is_empty()).then(|| {
        format!(
            "files that don't belong to this download are in its directory {}: {}",
            dir.display(),
            others.join(", ")
        )
    })
}

/// Says why the signer can be the wrong one, unless that is normal.
fn unconfirmed(report: &DownloadReport) -> Option<String> {
    match &report.signer_check {
        SignerCheck::Mismatch {
            source,
            known,
            error,
        } => {
            let known: Vec<_> = known.iter().map(ToString::to_string).collect();
            let shown = match source {
                SignerSource::LocalList => "the local list of signers has another one for the app",
                SignerSource::GooglePlay => "Google Play shows another signer",
            };
            let unconfirmed = match error {
                None => String::new(),
                Some(Error::NotFound(_)) => ", and Google Play doesn't have it now".to_owned(),
                Some(error) => format!(", and asking Google Play failed: {}", describe(error)),
            };
            Some(format!("{shown}: {}{unconfirmed}", known.join(" or ")))
        }
        SignerCheck::LookupFailed { error } => Some(format!(
            "nothing confirms the signer, because the lookup on Google Play failed: {}",
            describe(error)
        )),
        _ => None,
    }
}

fn other_files(dir: &Path, files: &[DownloadedArtifact]) -> Vec<String> {
    let names: Vec<_> = files.iter().map(|file| file.path.file_name()).collect();
    // If it can't be read, there is nothing to say about it.
    let entries = dir.read_dir().into_iter().flatten().flatten();
    let mut others: Vec<_> = entries
        .map(|entry| entry.file_name())
        .filter(|name| !names.contains(&Some(name)))
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    others.sort_unstable();
    others
}

/// What the signature doesn't vouch for.
const fn note(signature: SignatureCoverage) -> &'static str {
    match signature {
        SignatureCoverage::File => "",
        SignatureCoverage::ApksInside => " (only the APKs in it are signed)",
        SignatureCoverage::Nothing => " (not signed)",
    }
}

impl Report for DownloadReport {
    fn passed_over(&self) -> &[PassedOver] {
        &self.passed_over
    }

    fn warnings(&self) -> Vec<String> {
        let variants = self.variants.iter();
        let mixed_up = variants.filter_map(|it| mixed_up(&it.files));
        unconfirmed(self).into_iter().chain(mixed_up).collect()
    }
}

impl Text for DownloadReport {
    fn lines(&self) -> Vec<String> {
        let names = self.variants.iter().map(|it| &it.package.version_name);
        // What the package says is verified.
        let mut names = names.chain([&self.version_name]).flatten();
        let name = names.next().map_or("unknown", String::as_str);
        // The name can have any text, so it comes last. It could look like another source otherwise.
        let mut lines = vec![format!(
            "from {} ({}), version {name}",
            self.source, self.trust_level
        )];
        lines.extend(match &self.signer_check {
            SignerCheck::Match { source } => Some(match source {
                SignerSource::LocalList => "  the signer is the one in the local list".to_owned(),
                SignerSource::GooglePlay => "  Google Play shows the same signer".to_owned(),
            }),
            SignerCheck::NotListed { source } => {
                let who = match source {
                    SignerSource::LocalList => "the local list of signers",
                    SignerSource::GooglePlay => "Google Play",
                };
                Some(format!(
                    "  {who} doesn't have the app, so nothing confirms the signer"
                ))
            }
            // The other two are warnings, and the rest is what the user or the configuration has said.
            _ => None,
        });
        for DownloadedVariant { package, files } in &self.variants {
            let signers: Vec<_> = package.signers.iter().map(ToString::to_string).collect();
            lines.push(format!(
                "  version code {}, {}, signed by {}",
                package.version_code,
                shown_abis(package.abis.clone().into()),
                signers.join(" and ")
            ));
            for file in files {
                let note = note(file.signature);
                lines.push(format!("  {}{note}", file.path.display()));
            }
        }
        lines
    }
}
