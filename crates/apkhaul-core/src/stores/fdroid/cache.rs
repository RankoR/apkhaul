use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aws_lc_rs::digest::{SHA256, digest};
use reqwest::header::HeaderValue;
use tempfile::NamedTempFile;

use crate::model::{Checksum, DownloadUrl};

const INDEX: &str = "index-v2.json";

/// Files of a repository, whichever of its addresses they are from.
///
/// Nothing here is trusted. Whatever is missing or damaged is downloaded again, but then nothing shows
/// that a repository has an older index than before.
pub(super) struct Cache {
    dir: Option<PathBuf>,
}

impl Cache {
    pub(super) fn new(parent: Option<&Path>, main_address: &DownloadUrl, key: Checksum) -> Self {
        // The address may have a password, and the same key may sign several repositories.
        let id = digest(
            &SHA256,
            format!("{key} {}", main_address.expose()).as_bytes(),
        );
        let id: String = id
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            dir: parent.map(|parent| parent.join("fdroid").join(id)),
        }
    }

    /// The `ETag`, if the server sent one, and the content of a JAR.
    pub(super) async fn read_jar(&self, name: &str) -> Option<(Option<HeaderValue>, Arc<Vec<u8>>)> {
        let mut etag = self.read(name).await?;
        let end = etag.iter().position(|byte| *byte == b'\n')?;
        let jar = etag.split_off(end + 1);
        etag.pop();
        let etag = HeaderValue::from_bytes(&etag).ok();
        Some((etag.filter(|etag| !etag.is_empty()), Arc::new(jar)))
    }

    /// Stores both in one file, so that they always belong together. Returns whether that worked.
    pub(super) async fn write_jar(
        &self,
        name: &'static str,
        etag: Option<&HeaderValue>,
        jar: Arc<Vec<u8>>,
    ) -> bool {
        let etag = etag.map_or(&b""[..], HeaderValue::as_bytes);
        self.write(name, [etag, b"\n"].concat(), jar).await
    }

    pub(super) async fn read_index(&self) -> Option<Vec<u8>> {
        self.read(INDEX).await
    }

    pub(super) async fn write_index(&self, content: Vec<u8>) {
        self.write(INDEX, Vec::new(), Arc::new(content)).await;
    }

    pub(super) async fn remove(&self, name: &str) {
        if let Some(dir) = &self.dir {
            // Most of the time there is none.
            let _ = tokio::fs::remove_file(dir.join(name)).await;
        }
    }

    async fn read(&self, name: &str) -> Option<Vec<u8>> {
        tokio::fs::read(self.dir.as_ref()?.join(name)).await.ok()
    }

    async fn write(&self, name: &'static str, head: Vec<u8>, content: Arc<Vec<u8>>) -> bool {
        let Some(dir) = self.dir.clone() else {
            return false;
        };
        let path = dir.join(name);
        let write = move || {
            std::fs::create_dir_all(&dir)?;
            // Another process may read the file or replace it at the same time.
            let mut file = NamedTempFile::new_in(&dir)?;
            file.write_all(&head)?;
            file.write_all(&content)?;
            file.persist(path)?;
            Ok(())
        };
        let result = tokio::task::spawn_blocking(write).await;
        let result = result.unwrap_or_else(|error| Err(std::io::Error::from(error)));
        if let Err(error) = &result {
            tracing::warn!(file = name, %error, "can't cache the index");
        }
        result.is_ok()
    }
}
