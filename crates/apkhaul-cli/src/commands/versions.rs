//! `apkhaul versions`

use apkhaul_core::batch::PackageSpec;
use apkhaul_core::config::Config;
use apkhaul_core::resolver::{PassedOver, VersionReport};

use super::packages::{Report, for_each, with_stores};
use super::{shown_abis, table};
use crate::args::SearchArgs;
use crate::output::{Exit, Failure, Output, Text};

pub async fn versions(
    config: &Config,
    packages: Vec<PackageSpec>,
    search: &SearchArgs,
    output: Output,
) -> Result<Exit, Failure> {
    search.validate()?;
    let packages = with_stores(config, packages)?;
    for_each(packages, output, async |package, resolver, progress| {
        if let Some(progress) = &progress {
            progress.wait_for("the stores");
        }
        let query = search.query(package);
        resolver.list_versions(&package.package, &query).await
    })
    .await
}

impl Report for VersionReport {
    fn passed_over(&self) -> &[PassedOver] {
        &self.passed_over
    }
}

impl Text for VersionReport {
    fn lines(&self) -> Vec<String> {
        let rows = self.versions.iter().map(|listed| {
            let version = &listed.version;
            let or_unknown = |value: Option<String>| value.unwrap_or_else(|| "-".to_owned());
            [
                format!("  {}", listed.source),
                version.trust_level.to_string(),
                or_unknown(version.version_code.map(|code| code.to_string())),
                shown_abis(version.abis.clone()),
                or_unknown(version.version_name.clone()),
            ]
        });
        let first = match self.versions.len() {
            1 => "1 version".to_owned(),
            count => format!("{count} versions"),
        };
        [vec![first], table(rows.collect())].concat()
    }
}
