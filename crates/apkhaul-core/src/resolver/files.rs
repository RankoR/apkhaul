use std::path::{Component, Path, PathBuf};

use super::MAX_FILES;
use crate::download::{DownloadRequest, Pending, part_paths};
use crate::{Error, Result};

/// Files on their way to their destinations, during one search.
#[derive(Default)]
pub(super) struct Files {
    /// Files of the store that is asked now.
    current: Vec<Pending>,
    /// Partial files of stores that failed. They are of use only if no other store delivers.
    left: Vec<Pending>,
    /// Directories that were created for the files, each one after its parent.
    directories: Vec<PathBuf>,
}

impl Files {
    /// Adds a file of the current store.
    pub(super) async fn open(&mut self, request: DownloadRequest) -> Result<()> {
        self.create_parent(&request.dest).await?;
        if self
            .current
            .iter()
            .any(|file| file.has_partial_file_of(&request.dest))
        {
            return Err(same_path(&request.dest));
        }
        // The lock of this program would keep it out too.
        self.left
            .retain(|left| !left.has_partial_file_of(&request.dest));
        // They keep files open too, so that a store that failed could leave too few for this one.
        if !self.left.is_empty() && self.left.len() + self.current.len() >= MAX_FILES {
            self.left.remove(0).remove().await;
        }
        self.current.push(Pending::open(request).await?);
        Ok(())
    }

    pub(super) fn current(&mut self) -> &mut [Pending] {
        &mut self.current
    }

    async fn create_parent(&mut self, dest: &Path) -> Result<()> {
        let parents = dest.ancestors().skip(1);
        let missing = parents.take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists());
        for dir in missing.collect::<Vec<_>>().into_iter().rev() {
            match tokio::fs::create_dir(dir).await {
                Ok(()) => self.directories.push(dir.to_owned()),
                // Somebody else was faster, or it is a path such as `new/..`.
                Err(_) if dir.is_dir() => {}
                Err(source) => {
                    return Err(Error::Io {
                        context: format!("can't create the directory {}", dir.display()),
                        source,
                    });
                }
            }
        }
        Ok(())
    }

    /// Moves all files of the current store to their destinations, or none.
    ///
    /// This isn't `async`: if the caller drops the search, that can't happen when only some are moved.
    pub(super) fn publish(&mut self) -> Result<()> {
        for (done, file) in self.current.iter().enumerate() {
            if let Err(error) = file.publish() {
                for file in self.current.drain(..done) {
                    file.unpublish();
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// Removes everything except the published files.
    pub(super) async fn clean_up(&mut self) {
        for file in self.left.drain(..) {
            file.remove().await;
        }
        self.remove_empty_directories().await;
        self.current.clear();
    }

    /// Removes the files of the current store.
    pub(super) async fn discard(&mut self) {
        for file in self.current.drain(..) {
            file.remove().await;
        }
        self.remove_empty_directories().await;
    }

    /// Leaves the files of the current store for a later run, as far as it could continue them.
    pub(super) async fn set_aside(&mut self) {
        for file in self.current.drain(..) {
            self.left.extend(file.keep().await);
        }
        self.remove_empty_directories().await;
    }

    async fn remove_empty_directories(&mut self) {
        let mut kept = Vec::new();
        while let Some(dir) = self.directories.pop() {
            // `new/../app.apk` leads nowhere without `new`, even though that is empty.
            let mut files = self.current.iter().chain(&self.left);
            let is_needed = files.any(|file| file.dest().starts_with(&dir));
            // It fails if something is in there.
            if is_needed || tokio::fs::remove_dir(&dir).await.is_err() {
                kept.push(dir);
            }
        }
        kept.reverse();
        self.directories = kept;
    }
}

/// Paths that a download to `dest` uses.
pub(super) fn used_paths(dest: &Path) -> [PathBuf; 3] {
    let [part, info] = part_paths(dest);
    [dest.to_owned(), part, info]
}

/// A key that is the same for all paths that lead to the same file on a file system that ignores case and
/// has no links. It is only for comparing them.
#[must_use]
pub fn path_key(path: &Path) -> String {
    let mut key = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir && key.file_name().is_some() {
            key.pop();
        } else {
            key.push(component);
        }
    }
    key.to_string_lossy().to_lowercase()
}

/// The error for two files of a release that would be the same one.
pub(super) fn same_path(dest: &Path) -> Error {
    Error::Parse(format!(
        "two files of the release would be {}",
        dest.display()
    ))
}
