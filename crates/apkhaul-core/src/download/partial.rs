use std::ffi::OsString;
use std::fs::TryLockError;
use std::io::{self, ErrorKind, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tempfile::{PathPersistError, TempPath};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use url::{Position, Url};

use super::hash::Hasher;
use crate::model::Checksum;
use crate::{Error, Result};

/// The file `<dest>.part`, locked against other downloads to the same destination.
pub(super) struct Partial {
    file: File,
    /// Tells the file from another one at the same path.
    handle: same_file::Handle,
    path: PathBuf,
    /// The file `<dest>.part.info` with the [`Identity`].
    info_path: PathBuf,
    identity: Identity,
    /// Whether the content was received as the beginning of a file with the expected checksums.
    same_checksums: bool,
    hasher: Hasher,
    len: u64,
}

/// What the content of a partial file is the beginning of.
struct Identity {
    /// Hash of the URL. It keeps a store from completing what another one began, and the file from
    /// revealing a signed URL.
    source: Checksum,
    /// Strong `ETag`, if the server sent one.
    etag: Option<String>,
    /// Checksums the complete file must have.
    checksums: Vec<Checksum>,
}

impl Identity {
    fn new(url: &Url, checksums: &[Checksum]) -> Self {
        let mut hasher = Hasher::new(&[]);
        hasher.update(url.origin().ascii_serialization().as_bytes());
        hasher.update(url[Position::BeforePath..Position::AfterQuery].as_bytes());
        Self {
            source: hasher.sha256(),
            etag: None,
            checksums: checksums.to_vec(),
        }
    }

    fn to_text(&self) -> String {
        let etag = self.etag.as_deref().unwrap_or_default();
        let checksums = self
            .checksums
            .iter()
            .map(|checksum| format!("{checksum}\n"));
        format!("{}\n{etag}\n{}", self.source, checksums.collect::<String>())
    }

    fn from_text(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        Some(Self {
            source: lines.next()?.parse().ok()?,
            etag: Some(lines.next()?.to_owned()).filter(|etag| !etag.is_empty()),
            checksums: lines.map(|line| line.parse().ok()).collect::<Option<_>>()?,
        })
    }
}

impl Partial {
    /// Opens or creates the file and hashes what an earlier run left in it.
    pub(super) async fn open(dest: &Path, url: &Url, checksums: &[Checksum]) -> Result<Self> {
        let [path, info_path] = part_paths(dest);
        let (file, handle) = open_locked(&path)?;
        let mut partial = Self {
            file: File::from_std(file),
            handle,
            path,
            info_path,
            identity: Identity::new(url, checksums),
            same_checksums: false,
            hasher: Hasher::new(checksums),
            len: 0,
        };
        let content = partial.file.metadata().await;
        let is_empty = content.map_err(failed("open", &partial.path))?.len() == 0;
        if let Err(error) = partial.recognize(is_empty).await {
            if is_empty && partial.is_in_place() {
                remove_or_warn(&partial.path);
            }
            return Err(error);
        }
        partial.hash_content().await?;
        Ok(partial)
    }

    /// Finds out what an earlier run left, and whether the files are from an earlier run at all.
    async fn recognize(&mut self, is_empty: bool) -> Result<()> {
        let info = match tokio::fs::read(&self.info_path).await {
            Ok(info) => info,
            Err(error) if error.kind() == ErrorKind::NotFound && is_empty => return Ok(()),
            // Other programs use the suffix too, for example Firefox.
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(Error::AlreadyExists(self.path.clone()));
            }
            Err(error) => return Err(failed("read", &self.info_path)(error)),
        };
        if info.is_empty() {
            return Ok(());
        }
        let found = str::from_utf8(&info).ok().and_then(Identity::from_text);
        let found = found.ok_or_else(|| Error::AlreadyExists(self.info_path.clone()))?;
        self.same_checksums =
            !found.checksums.is_empty() && found.checksums == self.identity.checksums;
        if found.source == self.identity.source {
            self.identity.etag = found.etag;
        } else if self.same_checksums {
            // What this source appends isn't covered by the ETag of the other one.
            self.write_info()?;
        }
        Ok(())
    }

    /// Records what the content is. It replaces the file in one step, because a partial file
    /// without this information counts as a file of another program.
    fn write_info(&self) -> Result<()> {
        let dir = self.info_path.parent().unwrap_or(Path::new(""));
        let write = || {
            let mut file = tempfile::Builder::new()
                .prefix(".apkhaul-")
                .tempfile_in(dir)?;
            file.write_all(self.identity.to_text().as_bytes())?;
            file.persist(&self.info_path)?;
            Ok(())
        };
        write().map_err(failed("write", &self.info_path))
    }

    async fn hash_content(&mut self) -> Result<()> {
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = self.file.read(&mut buffer).await;
            let read = read.map_err(failed("read", &self.path))?;
            if read == 0 {
                return Ok(());
            }
            self.hasher.update(&buffer[..read]);
            self.len += read as u64;
        }
    }

    /// The file and its path, to read it.
    ///
    /// It is the same open file, because on Windows a lock also keeps out whoever opens the path again.
    /// The position is shared too, so nothing may be written until the reader is done.
    pub(super) async fn reader(&self) -> Result<(std::fs::File, PathBuf)> {
        let file = self.file.try_clone().await;
        let file = file.map_err(failed("read", &self.path))?;
        Ok((file.into_std().await, self.path.clone()))
    }

    pub(super) const fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn etag(&self) -> Option<&str> {
        self.identity.etag.as_deref()
    }

    /// Whether the content is part of a file with the expected checksums, as far as an earlier run
    /// could tell. If it isn't, the checksums will show it.
    pub(super) const fn has_same_checksums(&self) -> bool {
        self.same_checksums
    }

    /// Whether there is content and a way to prove that what is appended belongs to the same file.
    pub(super) const fn can_be_continued(&self) -> bool {
        self.len > 0 && (self.same_checksums || self.identity.etag.is_some())
    }

    /// Empties the file before content with this `ETag` is written to it.
    pub(super) async fn restart(&mut self, etag: Option<String>) -> Result<()> {
        self.empty().await.map_err(failed("empty", &self.path))?;
        self.hasher = Hasher::new(&self.identity.checksums);
        self.len = 0;
        self.identity.etag = etag;
        self.same_checksums = !self.identity.checksums.is_empty();
        self.write_info()
    }

    async fn empty(&mut self) -> io::Result<()> {
        self.file.flush().await?;
        self.file.set_len(0).await?;
        self.file.seek(SeekFrom::Start(0)).await?;
        Ok(())
    }

    pub(super) async fn append(&mut self, data: &[u8]) -> Result<()> {
        let written = self.file.write_all(data).await;
        written.map_err(failed("write", &self.path))?;
        self.hasher.update(data);
        self.len += data.len() as u64;
        Ok(())
    }

    /// Writes everything to the disk and verifies the checksums. Returns the SHA-256.
    pub(super) async fn finish(&mut self) -> Result<Checksum> {
        self.flush().await?;
        let synced = self.file.sync_all().await;
        synced.map_err(failed("write", &self.path))?;
        self.hasher.verify(&self.identity.checksums)?;
        Ok(self.hasher.sha256())
    }

    pub(super) async fn flush(&mut self) -> Result<()> {
        let flushed = self.file.flush().await;
        flushed.map_err(failed("write", &self.path))
    }

    /// Whether the path still leads to this file. Somebody may have replaced it meanwhile.
    fn is_in_place(&self) -> bool {
        self.is_at(&self.path)
    }

    /// Whether this path leads to this file.
    pub(super) fn is_at(&self, path: &Path) -> bool {
        leads_to(path, &self.handle)
    }

    /// Renames the file to `dest`. It stays locked meanwhile, so no other download can open it as
    /// a partial file and write to it afterwards.
    ///
    /// Neither this nor [`unpublish`](Self::unpublish) is `async`, so that whoever moves several files can't
    /// be interrupted between them.
    pub(super) fn publish(&self, dest: &Path, overwrite: bool) -> Result<()> {
        if !self.is_in_place() {
            let replaced = io::Error::new(ErrorKind::NotFound, "it was replaced meanwhile");
            return Err(failed("rename", &self.path)(replaced));
        }
        let part = TempPath::try_from_path(&self.path).map_err(failed("rename", &self.path))?;
        let published = if overwrite {
            part.persist(dest)
        } else {
            part.persist_noclobber(dest).or_else(|error| {
                // Some file systems can't rename without replacing.
                if error.error.kind() == ErrorKind::AlreadyExists || dest.symlink_metadata().is_ok()
                {
                    return Err(error);
                }
                error.path.persist(dest)
            })
        };
        match published {
            Ok(()) => {}
            Err(PathPersistError { error, path }) => {
                // The caller decides what happens to the file.
                let _ = path.keep();
                return Err(if !overwrite && dest.symlink_metadata().is_ok() {
                    Error::AlreadyExists(dest.to_owned())
                } else {
                    failed("rename", &self.path)(error)
                });
            }
        }
        remove_or_warn(&self.info_path);
        Ok(())
    }

    /// Deletes the file after it was published.
    pub(super) fn unpublish(&self, dest: &Path) {
        if self.is_at(dest) {
            remove_or_warn(dest);
        }
    }

    /// Deletes the file and what is known about it.
    pub(super) async fn remove(mut self) {
        if !self.is_in_place() {
            return;
        }
        // If this is interrupted, the next run must not take the rest for somebody else's file.
        if let Err(error) = self.empty().await {
            tracing::warn!(%error, "can't empty {}", self.path.display());
        }
        remove_or_warn(&self.info_path);
        remove_or_warn(&self.path);
    }
}

fn open_locked(path: &Path) -> Result<(std::fs::File, same_file::Handle)> {
    // Following a link would write to a file that isn't ours.
    if path.symlink_metadata().is_ok_and(|found| !found.is_file()) {
        return Err(failed("open", path)(io::Error::new(
            ErrorKind::AlreadyExists,
            "not a regular file",
        )));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(failed("open", path))?;
    let in_use = || {
        failed("open", path)(io::Error::new(
            ErrorKind::WouldBlock,
            "another download is writing it",
        ))
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(in_use()),
        Err(TryLockError::Error(error)) => return Err(failed("lock", path)(error)),
    }
    // The other download may have renamed the file before this one got the lock.
    let handle = file
        .try_clone()
        .and_then(same_file::Handle::from_file)
        .map_err(failed("open", path))?;
    if leads_to(path, &handle) {
        Ok((file, handle))
    } else {
        Err(in_use())
    }
}

fn leads_to(path: &Path, handle: &same_file::Handle) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_file())
        && same_file::Handle::from_path(path).is_ok_and(|found| found == *handle)
}

/// Where a download keeps its data until it is complete, and what it knows about them.
pub(crate) fn part_paths(dest: &Path) -> [PathBuf; 2] {
    [".part", ".part.info"].map(|suffix| {
        let mut path = OsString::from(dest);
        path.push(suffix);
        path.into()
    })
}

fn remove_or_warn(path: &Path) {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            tracing::warn!(%error, "can't remove {}", path.display());
        }
        _ => {}
    }
}

fn failed(action: &str, path: &Path) -> impl FnOnce(io::Error) -> Error {
    let context = format!("can't {action} {}", path.display());
    |source| Error::Io { context, source }
}
