//! The secret that the identifiers of the devices are made from.
//!
//! The store lets anyone register any identifier, with whatever API level and ABIs. If a stranger did that
//! with those of an installation, versions could be hidden from it, so nobody else may know them.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use aws_lc_rs::{hmac, rand};
use tempfile::NamedTempFile;
use tokio::sync::OnceCell;

use super::device::Device;
use super::session::hex;
use crate::{Error, Result};

/// Name of the file with the secret.
pub(super) const SECRET: &str = "secret";

/// Name of an empty file that is locked while the other one is in use.
pub(super) const LOCK: &str = "lock";

/// Longest wait for another process, which needs only a moment to read or write the secret.
const PATIENCE: Duration = Duration::from_secs(3);

/// Length of the secret, which is 256 bits as hex digits.
const LENGTH: usize = 64;

/// What tells this installation of apkhaul from others.
#[derive(Debug)]
pub(super) struct Installation {
    dir: Option<PathBuf>,
    /// The `Debug` output of a key has only its algorithm.
    secret: OnceCell<hmac::Key>,
}

impl Installation {
    pub(super) fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            dir: cache_dir.map(|dir| dir.join("uptodown")),
            secret: OnceCell::new(),
        }
    }

    /// The identifier of a device. It stays the same as long as the cache does.
    pub(super) async fn identify(&self, device: &Device) -> Result<String> {
        let secret = self.secret.get_or_try_init(|| self.load()).await?;
        Ok(device.identifier(secret))
    }

    async fn load(&self) -> Result<hmac::Key> {
        let stored = match self.dir.clone() {
            Some(dir) => {
                let path = dir.clone();
                // It may have to wait for another process.
                let result = tokio::task::spawn_blocking(move || stored(&path)).await;
                let result = result.unwrap_or_else(|error| Err(error.into()));
                let warn = |error: &io::Error| {
                    tracing::warn!(dir = %dir.display(), %error, "can't keep the made-up devices for Uptodown, so each run registers others");
                };
                result.inspect_err(warn).ok()
            }
            None => {
                tracing::debug!("no cache directory to keep the made-up devices for Uptodown in");
                None
            }
        };
        let secret = stored.map_or_else(random, Ok).map_err(|source| Error::Io {
            context: "making up a device".into(),
            source,
        })?;
        Ok(hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()))
    }
}

/// The secret in the directory, which gets one if it has none. Every process gets the same.
pub(super) fn stored(dir: &Path) -> io::Result<String> {
    let path = dir.join(SECRET);
    let lock = lock(dir);
    // Without the lock, there can still be a secret, for example in a directory that is read-only.
    if let Some(secret) = read(&path)? {
        return Ok(secret);
    }
    let _lock = lock?;
    let secret = random()?;
    // On Unix, only the user may read a temporary file.
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(secret.as_bytes())?;
    file.persist(path)?;
    Ok(secret)
}

/// Waits until no other process reads or writes the secret. The end of the file's life ends the lock.
///
/// Whoever can read the file can lock it, other users of the machine too, so the wait has a limit.
fn lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let mut options = File::options();
    let file = options.write(true).create(true).truncate(false);
    let file = file.open(dir.join(LOCK))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if start.elapsed() < PATIENCE => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => return Err(ErrorKind::TimedOut.into()),
        }
    }
}

/// `None` if there is no file or no secret in it.
fn read(path: &Path) -> io::Result<Option<String>> {
    match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        file => parse(file?),
    }
}

/// `None` if the content isn't a secret.
pub(super) fn parse(file: impl Read) -> io::Result<Option<String>> {
    let mut content = Vec::new();
    // One more byte shows that the file is too long.
    file.take(LENGTH as u64 + 1).read_to_end(&mut content)?;
    let is_secret = content.len() == LENGTH && content.iter().all(u8::is_ascii_hexdigit);
    Ok(String::from_utf8(content).ok().filter(|_| is_secret))
}

fn random() -> io::Result<String> {
    let mut secret = [0; LENGTH / 2];
    rand::fill(&mut secret).map_err(|_| io::Error::other("the system has no random numbers"))?;
    Ok(hex(&secret))
}
