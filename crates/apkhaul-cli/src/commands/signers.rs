//! `apkhaul signers`

use std::sync::Arc;

use apkhaul_core::Error;
use apkhaul_core::config::{Config, default_data_dir};
use apkhaul_core::download::ProgressCallback;
use apkhaul_core::http::RetryPolicy;
use apkhaul_core::signers::{ListUpdate, ListUpdater, SignerList};
use httpdate::fmt_http_date;

use crate::output::{Failure, Output, Text};
use crate::progress::Progress;

#[cfg(test)]
mod tests;

/// Loads the local list, if there is one.
pub async fn local_list() -> Result<Option<SignerList>, Failure> {
    let Some(dir) = default_data_dir() else {
        return Ok(None);
    };
    SignerList::open(&dir).await.map_err(|error| {
        let is_damaged = matches!(error, Error::SignatureMismatch(_) | Error::Parse(_));
        let failure = Failure::from(error);
        if is_damaged {
            return failure.with_advice("`apkhaul signers update` replaces it");
        }
        failure
    })
}

/// Downloads the newest list.
pub async fn update(config: &Config, output: Output) -> Result<ListUpdate, Failure> {
    let dir = default_data_dir().ok_or_else(|| {
        let reason = "the system doesn't say where the home directory is";
        Error::InvalidConfig(reason.into())
    })?;
    let updater = ListUpdater::new(config, dir, RetryPolicy::default())?;
    let on_progress = output.has_progress().then(|| -> ProgressCallback {
        let progress = Progress::start("list of signers".to_owned());
        Arc::new(move |it| progress.show_download(it))
    });
    Ok(updater.update(on_progress.as_ref()).await?)
}

impl Text for ListUpdate {
    fn lines(&self) -> Vec<String> {
        let what = if self.is_new {
            "downloaded a new list of signers"
        } else {
            "the list of signers is the newest one"
        };
        let built = fmt_http_date(self.built);
        vec![
            format!("{what}: {} apps, built on {built}", self.apps),
            format!("  {}", self.path.display()),
        ]
    }
}
