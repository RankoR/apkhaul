use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Serialize, Serializer};

use super::SignerList;
use super::list::{HEADER_LEN, Header, PUBLIC_KEY, aborted, malformed};
use crate::archive::remote_start;
use crate::config::Config;
use crate::download::{DownloadRequest, Pending, ProgressCallback};
use crate::http::{HttpClient, RetryPolicy};
use crate::model::DownloadUrl;
use crate::text::serialize_path;
use crate::{Error, Result};

#[cfg(test)]
mod tests;

const URL: &str =
    "https://github.com/RankoR/android-app-signers/releases/latest/download/signers.bin";

/// It isn't a store, so it has the options for all requests and no others.
const ID: &str = "android-app-signers";

/// Downloads the local list of signers.
#[derive(Debug)]
pub struct ListUpdater {
    client: HttpClient,
    url: DownloadUrl,
    key: [u8; 32],
    dir: PathBuf,
}

/// The local list after an update.
#[derive(Clone, Debug, Serialize)]
pub struct ListUpdate {
    /// Where it is. If the path isn't Unicode, the JSON form has replacement characters in it.
    #[serde(serialize_with = "serialize_path")]
    pub path: PathBuf,
    /// When it was built. The JSON form has the seconds since 1970.
    #[serde(serialize_with = "serialize_time")]
    pub built: SystemTime,
    /// How many apps it has.
    pub apps: usize,
    /// Whether it was downloaded now. Otherwise, it was the newest one already.
    pub is_new: bool,
}

impl ListUpdate {
    fn new(path: PathBuf, list: &SignerList, is_new: bool) -> Self {
        Self {
            path,
            built: list.built(),
            apps: list.apps(),
            is_new,
        }
    }
}

fn serialize_time<S: Serializer>(time: &SystemTime, serializer: S) -> Result<S::Ok, S::Error> {
    // The list can't be from an earlier time.
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    serializer.serialize_u64(since_epoch.as_secs())
}

impl ListUpdater {
    /// Sets up the download to a directory for data, such as
    /// [`default_data_dir`](crate::config::default_data_dir), without a request.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the options for the network can't be applied.
    pub fn new(config: &Config, data_dir: impl Into<PathBuf>, retry: RetryPolicy) -> Result<Self> {
        Ok(Self {
            client: HttpClient::for_store(config, ID, retry)?,
            url: DownloadUrl::parse(URL)?,
            key: PUBLIC_KEY,
            dir: data_dir.into(),
        })
    }

    /// Downloads the newest list unless the local one is as new.
    ///
    /// The new one replaces the old one only after its signature, its format, and its age were checked.
    /// If the download is interrupted, the next call continues it. A damaged list is replaced too.
    ///
    /// # Errors
    ///
    /// - [`Error::SignatureMismatch`] if the publisher hasn't signed the new list
    /// - [`Error::Parse`] if it has another format or is older than the local one
    /// - [`Error::Io`] if the old one can't be read or the new one can't be written. The source has the kind
    ///   [`WouldBlock`](std::io::ErrorKind::WouldBlock) if another program is just downloading it.
    /// - [`Error::Http`] and similar ones if the server doesn't deliver it
    pub async fn update(&self, on_progress: Option<&ProgressCallback>) -> Result<ListUpdate> {
        let path = SignerList::path_in(&self.dir);
        let current = self.current().await?;
        // Whether there is a newer one shows without downloading it. Nobody has signed the header alone, but
        // a wrong one can only prevent the update, as the server could anyway.
        let (header, len) = self.published().await?;
        if let Some(current) = &current
            && !is_newer(header.built, current)?
        {
            return Ok(ListUpdate::new(path, current, false));
        }

        create_dir(&self.dir).await?;
        let request = DownloadRequest {
            url: self.url.clone(),
            dest: path.clone(),
            size: Some(len),
            checksums: Vec::new(),
            overwrite: true,
        };
        let mut pending = Pending::open(request).await?;
        match self
            .replace(path, header.built, &mut pending, on_progress)
            .await
        {
            Ok(update) => {
                if !update.is_new {
                    pending.remove().await;
                }
                Ok(update)
            }
            Err(error) => {
                let is_useless = matches!(
                    error,
                    Error::SignatureMismatch(_) | Error::Parse(_) | Error::SizeMismatch { .. }
                );
                if is_useless {
                    pending.remove().await;
                } else {
                    pending.keep().await;
                }
                Err(error)
            }
        }
    }

    /// The local list, if there is one that can be used.
    async fn current(&self) -> Result<Option<SignerList>> {
        match SignerList::open_signed_with(self.key, &self.dir).await {
            Err(error @ (Error::SignatureMismatch(_) | Error::Parse(_))) => {
                tracing::debug!(%error, "the local list of signers is replaced");
                Ok(None)
            }
            current => current,
        }
    }

    /// The header of the published list and the length of the file.
    async fn published(&self) -> Result<(Header, u64)> {
        let start = remote_start(&self.client, &self.url, HEADER_LEN as u64).await?;
        let (start, len) = start.ok_or_else(|| Error::Http {
            status: None,
            message: "the server doesn't send the beginning of the list of signers alone".into(),
            source: None,
        })?;
        let start = start.first_chunk();
        let header = Header::parse(start.ok_or_else(|| malformed("is too short"))?)?;
        header.check_len(len)?;
        Ok((header, len))
    }

    async fn replace(
        &self,
        path: PathBuf,
        published: SystemTime,
        pending: &mut Pending,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<ListUpdate> {
        // Another program can have replaced it since the first look. As long as this one has the partial
        // file, none can.
        let current = self.current().await?;
        if let Some(current) = &current
            && !is_newer(published, current)?
        {
            return Ok(ListUpdate::new(path, current, false));
        }
        pending.fetch(&self.client, on_progress).await?;
        let (file, part) = pending.reader().await?;
        let key = self.key;
        let read = tokio::task::spawn_blocking(move || SignerList::read(file, &part, key)).await;
        let list = read.map_err(aborted)??;
        if let Some(current) = &current {
            is_newer(list.built(), current)?;
        }
        pending.publish()?;
        Ok(ListUpdate::new(path, &list, true))
    }
}

/// Whether a list from this time is newer than the current one. An older one has a valid signature too, but
/// hides what has changed, so it is an error.
fn is_newer(built: SystemTime, current: &SignerList) -> Result<bool> {
    if built < current.built() {
        return Err(malformed("that is published is older than the local one"));
    }
    Ok(built > current.built())
}

async fn create_dir(dir: &Path) -> Result<()> {
    let created = tokio::fs::create_dir_all(dir).await;
    created.map_err(|source| Error::Io {
        context: format!("can't create {}", dir.display()),
        source,
    })
}
