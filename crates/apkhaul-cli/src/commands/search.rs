//! `apkhaul search`

use apkhaul_core::config::Config;
use apkhaul_core::search::{FoundApp, GooglePlaySearch};
use indicatif::HumanCount;
use serde::Serialize;

use super::table;
use crate::args::FindArgs;
use crate::output::{Exit, Failure, Output, Text, diagnose};
use crate::progress::Progress;

#[cfg(test)]
mod tests;

/// The apps in the order of Google Play.
#[derive(Serialize)]
struct Found {
    results: Vec<FoundApp>,
}

pub async fn search(config: &Config, args: &FindArgs, output: Output) -> Result<Exit, Failure> {
    let query = args.query()?;
    let search = GooglePlaySearch::new(config)?;
    let progress = output
        .has_progress()
        .then(|| Progress::start(query.name.clone()));
    if let Some(progress) = &progress {
        progress.wait_for("Google Play");
    }
    let results = search.search(&query).await?;
    drop(progress);
    let found = Found { results };
    if let Some(message) = found.complaint(&query.name) {
        diagnose("error", &message);
    }
    output.format.print(&found)?;
    Ok(found.exit())
}

impl Found {
    /// What to say if nothing was found.
    fn complaint(&self, name: &str) -> Option<String> {
        let is_empty = self.results.is_empty();
        is_empty.then(|| format!("Google Play has no free app for {name:?}"))
    }

    /// No result is no error of Google Play, and a script should be able to tell the two apart.
    fn exit(&self) -> Exit {
        if self.results.is_empty() {
            Exit::Rejected
        } else {
            Exit::Success
        }
    }
}

impl Text for Found {
    fn lines(&self) -> Vec<String> {
        if self.results.is_empty() {
            return Vec::new();
        }
        let or_unknown = |value: Option<String>| {
            let value = value.filter(|value| !value.is_empty());
            value.unwrap_or_else(|| "-".to_owned())
        };
        let rows = self.results.iter().map(|app| {
            [
                app.package_id.to_string(),
                or_unknown(app.installs.map(|count| format!("{}+", HumanCount(count)))),
                // It isn't in the last column, but it can't look like two of them, because it never has
                // two blanks in a row.
                or_unknown(Some(app.title.clone())),
                or_unknown(app.developer.clone()),
            ]
        });
        let header = ["PACKAGE", "INSTALLS", "TITLE", "DEVELOPER"].map(str::to_owned);
        table([header].into_iter().chain(rows).collect())
    }
}
