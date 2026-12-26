use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aws_lc_rs::digest::{Context, SHA256};
use flate2::Crc;
use flate2::read::DeflateDecoder;

use super::zip::{DEFLATED, End, Entry, LOCAL_HEADER, MAX_TAIL, STORED};
use crate::model::Checksum;
use crate::{Error, Result};

/// Most that is unpacked from a file and the archives in it. A small one can claim to contain any
/// amount.
pub(super) const MAX_UNPACKED: u64 = 16 << 30;

/// A file, or an uncompressed file within it.
#[derive(Clone, Debug)]
pub(super) struct Section {
    source: Arc<Source>,
    /// Which file it is, for error messages.
    path: Arc<Path>,
    range: Range<u64>,
}

#[derive(Debug)]
enum Source {
    File(File),
    Memory(Arc<Vec<u8>>),
}

/// A ZIP archive.
#[derive(Debug)]
pub(super) struct Archive {
    section: Section,
    end: End,
    entries: Vec<Entry>,
}

impl Section {
    pub(super) fn open(path: &Path) -> Result<Self> {
        // A pipe has no length, and opening one could wait forever for somebody who writes to it.
        if !path.metadata().map_err(cant_open(path))?.is_file() {
            let source = io::Error::new(ErrorKind::InvalidInput, "it isn't a regular file");
            return Err(cant_open(path)(source));
        }
        Self::of_file(File::open(path).map_err(cant_open(path))?, path)
    }

    /// A file that is open already. The path is for error messages, and temporary files are created next
    /// to it.
    pub(super) fn of_file(file: File, path: &Path) -> Result<Self> {
        let len = file.metadata().map_err(cant_open(path))?.len();
        Ok(Self {
            source: Arc::new(Source::File(file)),
            path: path.into(),
            range: 0..len,
        })
    }

    /// A file that is in memory. The name is for error messages.
    pub(super) fn of_bytes(name: &str, content: Arc<Vec<u8>>) -> Self {
        Self {
            range: 0..content.len() as u64,
            source: Arc::new(Source::Memory(content)),
            path: Path::new(name).into(),
        }
    }

    pub(super) const fn len(&self) -> u64 {
        self.range.end - self.range.start
    }

    /// A part of this section.
    pub(super) fn part(&self, range: Range<u64>) -> Result<Self> {
        let offset = |offset| self.range.start.checked_add(offset);
        match (offset(range.start), offset(range.end)) {
            (Some(start), Some(end)) if start <= end && end <= self.range.end => Ok(Self {
                range: start..end,
                ..self.clone()
            }),
            _ => Err(Error::Parse(format!(
                "{} is truncated",
                self.path.display()
            ))),
        }
    }

    /// Reads a part into memory. The caller limits its length.
    pub(super) fn read(&self, range: Range<u64>) -> Result<Vec<u8>> {
        let part = self.part(range)?;
        let mut data = Vec::new();
        let read = part.reader().read_to_end(&mut data);
        read.map_err(|error| self.unreadable(error))?;
        Ok(data)
    }

    /// Calls `sink` with the content in blocks of `len` bytes. Only the last one may be shorter.
    pub(super) fn for_each_block(&self, len: usize, mut sink: impl FnMut(&[u8])) -> Result<()> {
        let mut reader = self.reader();
        let mut left = self.len();
        let mut block = vec![0; len];
        while left > 0 {
            let len = usize::try_from(left).map_or(len, |left| left.min(len));
            let read = reader.read_exact(&mut block[..len]);
            read.map_err(|error| self.unreadable(error))?;
            sink(&block[..len]);
            left -= len as u64;
        }
        Ok(())
    }

    pub(super) fn sha256(&self) -> Result<Checksum> {
        let mut context = Context::new(&SHA256);
        self.for_each_block(1 << 20, |block| context.update(block))?;
        let mut digest = [0; 32];
        digest.copy_from_slice(context.finish().as_ref());
        Ok(Checksum::Sha256(digest))
    }

    fn reader(&self) -> SectionReader<'_> {
        SectionReader {
            source: &self.source,
            left: self.range.clone(),
        }
    }

    fn unreadable(&self, source: io::Error) -> Error {
        Error::Io {
            context: format!("can't read {}", self.path.display()),
            source,
        }
    }
}

fn cant_open(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let context = format!("can't open {}", path.display());
    |source| Error::Io { context, source }
}

/// Reads a section. All readers of a file share its position, so each one keeps its own.
struct SectionReader<'a> {
    source: &'a Source,
    left: Range<u64>,
}

impl Read for SectionReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.left.end - self.left.start;
        let len = usize::try_from(left).map_or(buffer.len(), |left| left.min(buffer.len()));
        if len == 0 {
            return Ok(0);
        }
        let read = match self.source {
            Source::File(file) => {
                let mut file = file;
                file.seek(SeekFrom::Start(self.left.start))?;
                file.read(&mut buffer[..len])?
            }
            Source::Memory(content) => {
                let start = usize::try_from(self.left.start).unwrap_or(usize::MAX);
                content
                    .get(start..)
                    .unwrap_or_default()
                    .read(&mut buffer[..len])?
            }
        };
        if read == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left.start += read as u64;
        Ok(read)
    }
}

impl Archive {
    /// Reads which files are in an archive. `budget` is how much may still be unpacked; what these
    /// files need is taken from it.
    pub(super) fn open(section: Section, budget: &mut u64) -> Result<Self> {
        let len = section.len();
        let tail = section.read(len.saturating_sub(MAX_TAIL)..len)?;
        let end = End::find(&tail, len)?;
        let entries = end.entries(&section.read(end.directory.clone())?)?;
        // Old Android versions run a DEX file even if a signed archive follows it, and a v1
        // signature doesn't cover it (CVE-2017-13156). Newer ones refuse such an archive too.
        if !entries.is_empty() && !section.read(0..4)?.starts_with(LOCAL_HEADER) {
            return Err(Error::Parse(format!(
                "{} doesn't begin with a file of the ZIP archive",
                section.path.display()
            )));
        }
        // Compressed data can be long and yet unpack to nothing.
        let left = entries.iter().try_fold(*budget, |left, entry| {
            left.checked_sub(entry.size.max(entry.compressed_size))
        });
        *budget = left.ok_or_else(|| {
            Error::Unsupported(format!(
                "{}, because it unpacks to too much data",
                section.path.display()
            ))
        })?;
        Ok(Self {
            section,
            end,
            entries,
        })
    }

    pub(super) const fn section(&self) -> &Section {
        &self.section
    }

    pub(super) const fn end(&self) -> &End {
        &self.end
    }

    pub(super) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(super) fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Unpacks an entry into memory.
    pub(super) fn read(&self, entry: &Entry, max_len: u64) -> Result<Vec<u8>> {
        if entry.size > max_len {
            return Err(Error::Unsupported(format!(
                "{:?} with a size of {} bytes",
                entry.name, entry.size
            )));
        }
        let mut content = Vec::new();
        self.unpack(entry, |data| {
            content.extend_from_slice(data);
            Ok(())
        })?;
        Ok(content)
    }

    /// Calls `sink` with the unpacked content and checks its size and CRC-32.
    pub(super) fn unpack(
        &self,
        entry: &Entry,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let packed = self.section.part(self.data(entry)?)?;
        let mut content: Box<dyn Read + '_> = match entry.method {
            STORED => Box::new(packed.reader()),
            DEFLATED => Box::new(DeflateDecoder::new(packed.reader())),
            method => {
                return Err(Error::Unsupported(format!(
                    "compression method {method} of {:?}",
                    entry.name
                )));
            }
        };
        let damaged = || Error::Parse(format!("{:?} is damaged", entry.name));
        let mut buffer = vec![0; 128 << 10];
        let mut left = entry.size;
        let mut crc = Crc::new();
        loop {
            let len = match content.read(&mut buffer) {
                Ok(0) => break,
                Ok(len) => len,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                // What the decoder reports about malformed and incomplete data
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::InvalidInput | ErrorKind::UnexpectedEof
                    ) =>
                {
                    return Err(damaged());
                }
                Err(error) => return Err(self.section.unreadable(error)),
            };
            left = left.checked_sub(len as u64).ok_or_else(damaged)?;
            crc.update(&buffer[..len]);
            sink(&buffer[..len])?;
        }
        if left > 0 || crc.sum() != entry.crc32 {
            return Err(damaged());
        }
        Ok(())
    }

    /// An archive within this one.
    pub(super) fn nested(&self, entry: &Entry) -> Result<Section> {
        if entry.method == STORED {
            // Whoever unpacks it will check its CRC-32.
            self.unpack(entry, |_| Ok(()))?;
            return self.section.part(self.data(entry)?);
        }
        // The system's directory for temporary files is often too small for an APK.
        let dir = self
            .section
            .path
            .parent()
            .filter(|dir| *dir != Path::new(""));
        let failed = |source| Error::Io {
            context: format!("can't unpack {:?} to a temporary file", entry.name),
            source,
        };
        let mut file = tempfile::tempfile_in(dir.unwrap_or(Path::new(".")))
            .or_else(|_| tempfile::tempfile())
            .map_err(failed)?;
        self.unpack(entry, |data| file.write_all(data).map_err(failed))?;
        Ok(Section {
            source: Arc::new(Source::File(file)),
            path: PathBuf::from(&entry.name).into(),
            range: 0..entry.size,
        })
    }

    fn data(&self, entry: &Entry) -> Result<Range<u64>> {
        let header = self.section.read(entry.header(&self.end)?)?;
        entry.data(&header, &self.end)
    }
}
