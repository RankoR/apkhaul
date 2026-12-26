//! `apkhaul signers`

use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use apkhaul_core::Error;
use apkhaul_core::config::{Config, default_data_dir};
use apkhaul_core::download::ProgressCallback;
use apkhaul_core::error::describe;
use apkhaul_core::http::RetryPolicy;
use apkhaul_core::signers::{ListUpdate, ListUpdater, SignerList};
use httpdate::fmt_http_date;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::output::{Failure, Output, Text, diagnose};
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

/// How long a finished download waits for the list.
const WEEKLY_UPDATE_LIMIT: Duration = Duration::from_secs(30);

/// The weekly update of the local list, which runs while packages are downloaded. They are still checked
/// with the old one.
pub struct WeeklyUpdate {
    updater: Arc<ListUpdater>,
    task: JoinHandle<apkhaul_core::Result<ListUpdate>>,
}

impl WeeklyUpdate {
    /// Starts it if it is time for it.
    pub async fn start(
        config: &Config,
        data_dir: Option<PathBuf>,
    ) -> Result<Option<Self>, Failure> {
        let Some(dir) = data_dir else {
            return Ok(None);
        };
        // A later run tries it again anyway. The server can refuse to continue an interrupted download, and
        // the retry starts a new one then. If it wants a longer pause, that is a failure.
        let retry = RetryPolicy {
            max_retries: 1,
            max_delay: Duration::from_secs(5),
            ..RetryPolicy::default()
        };
        let updater = Arc::new(ListUpdater::new(config, dir, retry)?);
        if !updater.is_due().await {
            return Ok(None);
        }
        let task = tokio::spawn({
            let updater = Arc::clone(&updater);
            async move { updater.update(None).await }
        });
        Ok(Some(Self { updater, task }))
    }

    /// Waits for it, but not long. A failure is only a warning, because the old list is still there.
    pub async fn finish(self, output: Output) {
        if !self.task.is_finished() {
            output.hint("note", "waiting for the newest list of signers");
        }
        if let Some(problem) = self.problem(WEEKLY_UPDATE_LIMIT).await {
            diagnose("warning", &problem);
        }
    }

    /// Ends it after this time at the latest and says what prevented it. It runs again tomorrow then.
    async fn problem(mut self, limit: Duration) -> Option<String> {
        let reason = match timeout(limit, &mut self.task).await {
            Ok(Ok(Ok(_))) => return None,
            Ok(Ok(Err(Error::Io { source, .. }))) if source.kind() == ErrorKind::WouldBlock => {
                // Another run is just doing it.
                return None;
            }
            Ok(Ok(Err(error))) => describe(&error),
            Ok(Err(error)) => error.to_string(),
            Err(_) => {
                self.task.abort();
                "it takes too long, but `apkhaul signers update` has no time limit".to_owned()
            }
        };
        self.updater.postpone().await;
        Some(format!(
            "can't update the local list of signers, so the old one stays: {reason}; \
             `signers.auto_update = false` in the configuration turns this off"
        ))
    }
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
