//! Downloads to a file that appears only when it is complete and verified.

mod hash;
mod partial;

#[cfg(test)]
mod tests;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::header::{ACCEPT_ENCODING, ETAG, HeaderMap, IF_RANGE, RANGE};
use reqwest::{Method, StatusCode};

use crate::archive::{PackageInfo, inspect_open};
use crate::http::{Failure, HttpClient, OpenResponse, Retries, request_failed};
use crate::model::{ArtifactKind, Checksum, DownloadArtifact, DownloadUrl};
use crate::{Error, Result};

use partial::Partial;
pub(crate) use partial::part_paths;

/// Largest file that is accepted if the store doesn't say how large it is.
const MAX_SIZE: u64 = 16 << 30;

/// What to download, where to put it, and what it must look like.
#[derive(Clone, Debug)]
pub struct DownloadRequest {
    /// Where the file is.
    pub url: DownloadUrl,
    /// Where to put it. The directory has to exist.
    pub dest: PathBuf,
    /// Size in bytes the file must have.
    pub size: Option<u64>,
    /// Checksums the file must have, all of them.
    pub checksums: Vec<Checksum>,
    /// Replace `dest` if it exists.
    pub overwrite: bool,
}

impl DownloadRequest {
    /// Request for a file of a release that must match everything the store says about it.
    #[must_use]
    pub fn for_artifact(artifact: &DownloadArtifact, dest: impl Into<PathBuf>) -> Self {
        Self {
            url: artifact.url.clone(),
            dest: dest.into(),
            size: artifact.size,
            checksums: artifact.checksums.clone(),
            overwrite: false,
        }
    }
}

/// A complete and verified file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadedFile {
    /// Where it is.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 of the content.
    pub sha256: Checksum,
}

/// How far a download is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Progress {
    /// Bytes in the partial file, including those from an earlier run. The number goes back to 0
    /// if the server can't continue where the last attempt stopped.
    pub downloaded: u64,
    /// Size of the file, if the store or the server says it.
    pub total: Option<u64>,
}

/// Receives the progress of a download. It is called often and must return quickly.
pub type ProgressCallback = Arc<dyn Fn(Progress) + Send + Sync>;

/// Downloads a file.
///
/// The data goes to `<dest>.part`, and the file is renamed to `dest` once its size and checksums
/// are verified. If the download is interrupted, the next call continues it, provided that both
/// parts provably belong to the same file: both calls expect the same checksums, or the URL and its
/// strong `ETag` are the same (kept in `<dest>.part.info`). Otherwise it starts from the beginning,
/// also if the server sends another strong `ETag` by now, or if there are no checksums and
/// `<dest>.part` is complete already.
///
/// As long as `<dest>.part.info` exists, both files belong to the download and must not be replaced.
/// Only the owner may be able to write to their directory: the data is verified while it is received,
/// not when the file is renamed.
///
/// # Errors
///
/// - [`Error::AlreadyExists`] if `dest` exists and [`overwrite`](DownloadRequest::overwrite) is
///   off, or if `<dest>.part` or `<dest>.part.info` is a file of another program
/// - [`Error::SizeMismatch`] and [`Error::ChecksumMismatch`] if the file isn't the expected one;
///   the partial file is removed
/// - [`Error::Io`] if the file can't be written, if `dest` is a directory, or if another download is
///   writing the file
/// - what [`HttpClient::fetch`] returns if the server doesn't deliver the file
pub async fn download(
    client: &HttpClient,
    request: &DownloadRequest,
    on_progress: Option<&ProgressCallback>,
) -> Result<DownloadedFile> {
    let mut pending = Pending::open(request.clone()).await?;
    let result = match pending.fetch(client, on_progress).await {
        Ok(file) => pending.publish().map(|()| file),
        Err(error) => Err(error),
    };
    if let Err(error) = &result {
        let is_useless = matches!(
            error,
            Error::AlreadyExists(_) | Error::ChecksumMismatch { .. } | Error::SizeMismatch { .. }
        );
        if is_useless {
            pending.remove().await;
        } else {
            pending.keep().await;
        }
    }
    result
}

/// A download that isn't at its destination yet. `<dest>.part` stays locked as long as this exists.
pub(crate) struct Pending {
    request: DownloadRequest,
    partial: Partial,
}

impl Pending {
    /// Opens the partial file, which may have data of an earlier run.
    pub(crate) async fn open(request: DownloadRequest) -> Result<Self> {
        check_destination(&request).await?;
        let partial =
            Partial::open(&request.dest, request.url.expose(), &request.checksums).await?;
        Ok(Self { request, partial })
    }

    pub(crate) fn dest(&self) -> &Path {
        &self.request.dest
    }

    /// Whether a download to this path would write to the same partial file. The paths can differ, for
    /// example because of a link or because the file system takes some names for the same.
    pub(crate) fn has_partial_file_of(&self, dest: &Path) -> bool {
        self.partial.is_at(&part_paths(dest)[0])
    }

    /// Downloads what is missing and verifies the size and the checksums. The path in the result is
    /// where [`publish`](Self::publish) will put the file.
    pub(crate) async fn fetch(
        &mut self,
        client: &HttpClient,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<DownloadedFile> {
        let Self { request, partial } = self;
        let mut retries = Retries::new(client.retry_policy());
        let mut furthest = partial.len();
        // An earlier run may have received everything and failed after that. Without checksums, only
        // the server can tell whether this is still the same file.
        let mut complete = partial.has_same_checksums() && request.size == Some(partial.len());
        if complete && let Some(on_progress) = on_progress {
            on_progress(Progress {
                downloaded: partial.len(),
                total: request.size,
            });
        }
        while !complete {
            match transfer(client, request, on_progress, partial).await {
                Ok(()) => complete = true,
                Err(failure) => {
                    // A long download over a bad connection may break off more often than a request
                    // may fail.
                    if partial.can_be_continued() && partial.len() > furthest {
                        furthest = partial.len();
                        retries.reset();
                    }
                    retries.wait_after(failure).await?;
                }
            }
        }
        Ok(DownloadedFile {
            path: request.dest.clone(),
            size: partial.len(),
            sha256: partial.finish().await?,
        })
    }

    /// Does what [`inspect`](crate::archive::inspect) does, but before the file is published.
    /// The file must be what this kind says.
    pub(crate) async fn inspect(&self, kind: ArtifactKind) -> Result<PackageInfo> {
        let (file, path) = self.reader().await?;
        inspect_open(file, path, kind).await
    }

    /// The file and its path, to read it before it is published. See [`Partial::reader`].
    pub(crate) async fn reader(&self) -> Result<(std::fs::File, PathBuf)> {
        self.partial.reader().await
    }

    /// Moves the file to its destination.
    pub(crate) fn publish(&self) -> Result<()> {
        let DownloadRequest {
            dest, overwrite, ..
        } = &self.request;
        self.partial.publish(dest, *overwrite)
    }

    /// Removes the file from its destination again, unless somebody has replaced it.
    pub(crate) fn unpublish(self) {
        self.partial.unpublish(&self.request.dest);
    }

    /// Removes the partial file.
    pub(crate) async fn remove(self) {
        self.partial.remove().await;
    }

    /// Leaves the partial file for a later run, or removes it if none could continue it.
    pub(crate) async fn keep(mut self) -> Option<Self> {
        if self.partial.can_be_continued() && self.partial.flush().await.is_ok() {
            return Some(self);
        }
        self.remove().await;
        None
    }
}

/// Makes one request and appends what it delivers.
async fn transfer(
    client: &HttpClient,
    request: &DownloadRequest,
    on_progress: Option<&ProgressCallback>,
    partial: &mut Partial,
) -> Result<(), Failure> {
    let mut response = request_rest(client, request, partial).await?;
    let total = if response.status() == StatusCode::PARTIAL_CONTENT {
        let Some(total) = continued_size(&response, partial) else {
            partial.restart(None).await?;
            let error = response.unexpected("sent another range than the requested one");
            return Err(Failure::new(error, true));
        };
        Some(total)
    } else {
        partial.restart(strong_etag(response.headers())).await?;
        response.content_length()
    };
    if let (Some(expected), Some(actual)) = (request.size, total)
        && expected != actual
    {
        return Err(Error::SizeMismatch { expected, actual }.into());
    }

    let total = request.size.or(total);
    let limit = total.unwrap_or(MAX_SIZE);
    if limit > MAX_SIZE {
        return Err(response.unexpected("sent a file that is too large").into());
    }
    let report = |downloaded| {
        if let Some(on_progress) = on_progress {
            on_progress(Progress { downloaded, total });
        }
    };
    report(partial.len());
    while let Some(chunk) = response.chunk().await? {
        let chunk = chunk.as_ref();
        let len = partial.len().saturating_add(chunk.len() as u64);
        if len > limit {
            return Err(match total {
                Some(expected) => Error::SizeMismatch {
                    expected,
                    actual: len,
                },
                None => response.unexpected("sent a file that is too large"),
            }
            .into());
        }
        partial.append(chunk).await?;
        report(len);
    }
    match total {
        // A server may send less than the requested range.
        Some(expected)
            if expected > partial.len() && response.status() == StatusCode::PARTIAL_CONTENT =>
        {
            let error = response.unexpected("sent only a part of the requested range");
            Err(Failure::new(error, true))
        }
        Some(expected) if expected != partial.len() => Err(Error::SizeMismatch {
            expected,
            actual: partial.len(),
        }
        .into()),
        _ => Ok(()),
    }
}

/// Requests the file from where the partial one ends.
async fn request_rest(
    client: &HttpClient,
    request: &DownloadRequest,
    partial: &mut Partial,
) -> Result<OpenResponse, Failure> {
    // Compression would hide the size and make ranges meaningless.
    let mut builder = client
        .request(Method::GET, request.url.expose().clone())
        .header(ACCEPT_ENCODING, "identity");
    let continued = partial.can_be_continued();
    if continued {
        builder = builder.header(RANGE, format!("bytes={}-", partial.len()));
        if let Some(etag) = partial.etag() {
            builder = builder.header(IF_RANGE, etag);
        }
    }
    let response = match client.send(builder.build().map_err(request_failed)?).await {
        Err(failure) if continued && failure.is_range_not_satisfiable() => {
            partial.restart(None).await?;
            return Err(Failure::new(failure.error, true));
        }
        response => response?,
    };
    if !matches!(
        response.status(),
        StatusCode::OK | StatusCode::PARTIAL_CONTENT
    ) {
        return Err(response.unexpected("sent no file").into());
    }
    response.check_not_compressed()?;
    Ok(response)
}

/// Size of the whole file, if a partial response goes on exactly where the partial file ends.
fn continued_size(response: &OpenResponse, partial: &Partial) -> Option<u64> {
    let range = response.content_range()?;
    let same_version = match (partial.etag(), strong_etag(response.headers())) {
        (Some(ours), Some(theirs)) => ours == theirs,
        // A partial response has the ETag of the complete one (RFC 9110, section 15.3.7). If there
        // is none to compare, the checksums still tell whether the result is right.
        _ => partial.has_same_checksums(),
    };
    (partial.can_be_continued() && range.start == partial.len() && same_version)
        .then_some(range.total)
}

/// The `ETag`, unless it is a weak one, which may stay the same when the content changes.
fn strong_etag(headers: &HeaderMap) -> Option<String> {
    let etag = headers.get(ETAG)?.to_str().ok()?;
    etag.starts_with('"').then(|| etag.to_owned())
}

/// Fails if the file couldn't be moved to its destination after the download.
async fn check_destination(request: &DownloadRequest) -> Result<()> {
    let dest = &request.dest;
    match tokio::fs::symlink_metadata(dest).await {
        Ok(_) if !request.overwrite => Err(Error::AlreadyExists(dest.clone())),
        Ok(found) if found.is_dir() => Err(Error::Io {
            context: format!("can't replace {}", dest.display()),
            source: ErrorKind::IsADirectory.into(),
        }),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            context: format!("can't look at {}", dest.display()),
            source,
        }),
    }
}
