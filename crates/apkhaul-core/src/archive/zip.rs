//! The structures of a ZIP archive that say where its entries are.
//!
//! Nothing here reads a file: the callers get the parts they need from a disk or from a server.

use std::collections::HashSet;
use std::ops::Range;

use super::bytes::Reader;
use crate::{Error, Result};

const END_LEN: usize = 22;
const LOCATOR_LEN: usize = 20;
const END64_LEN: usize = 56;
const LOCAL_HEADER_LEN: usize = 30;

/// How much of the end of an archive [`End::find`] needs.
pub(super) const MAX_TAIL: u64 = (END64_LEN + LOCATOR_LEN + END_LEN + 0xffff) as u64;

/// Longest central directory that is read. An APK with 100,000 entries needs about 10 MiB.
const MAX_DIRECTORY: u64 = 64 << 20;

/// What a file in the archive begins with.
pub(super) const LOCAL_HEADER: &[u8] = b"PK\x03\x04";

/// Flag of a file whose size and checksum come after its content.
const SIZES_FOLLOW: u16 = 1 << 3;

pub(super) const STORED: u16 = 0;
pub(super) const DEFLATED: u16 = 8;

/// Where the central directory is.
#[derive(Clone, Debug)]
pub(super) struct End {
    /// Offset of the record at the end of the archive.
    pub(super) offset: u64,
    /// Offsets of the central directory.
    pub(super) directory: Range<u64>,
    /// Whether there is a ZIP64 record, even if it isn't needed.
    pub(super) is_zip64: bool,
    count: u64,
}

/// A file in an archive.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) method: u16,
    pub(super) crc32: u32,
    pub(super) compressed_size: u64,
    pub(super) size: u64,
    header_offset: u64,
}

impl End {
    /// Finds the central directory of an archive of `size` bytes in its last bytes, at most
    /// [`MAX_TAIL`] of them.
    pub(super) fn find(tail: &[u8], size: u64) -> Result<Self> {
        let not_found = || Error::Parse("not a ZIP archive, or a truncated one".into());
        let tail_offset = size.checked_sub(tail.len() as u64).ok_or_else(not_found)?;
        let at = (0..tail.len())
            .rev()
            .find(|at| is_end(&tail[*at..]))
            .ok_or_else(not_found)?;

        let mut end = Reader::new(&tail[at..], "end of the ZIP archive");
        end.take(10)?;
        let (count, len, start) = (end.u16()?, end.u32()?, end.u32()?);
        let locator = at.checked_sub(LOCATOR_LEN).map(|start| &tail[start..at]);
        let locator = locator.filter(|locator| locator.starts_with(b"PK\x06\x07"));
        if let Some(locator) = locator {
            let found = Self::find64(&tail[..at - LOCATOR_LEN], tail_offset, locator)?;
            // Programs differ in when they go by which one of the records.
            let is_same = (count == u16::MAX || u64::from(count) == found.count)
                && (len == u32::MAX
                    || u64::from(len) == found.directory.end - found.directory.start)
                && (start == u32::MAX || u64::from(start) == found.directory.start);
            return is_same
                .then_some(found)
                .ok_or_else(|| end.malformed("it contradicts the ZIP64 one"));
        }
        Self::new(
            tail_offset + at as u64,
            u64::from(start),
            u64::from(len),
            u64::from(count),
        )
    }

    /// Reads the ZIP64 record, which holds what doesn't fit into the other one.
    fn find64(before: &[u8], before_offset: u64, locator: &[u8]) -> Result<Self> {
        const WHAT: &str = "ZIP64 end of the archive";
        let mut locator = Reader::new(locator, WHAT);
        locator.take(8)?;
        let offset = locator.u64()?;
        // The record normally ends where the locator begins.
        let record = offset
            .checked_sub(before_offset)
            .and_then(|at| before.get(usize::try_from(at).ok()?..))
            .ok_or_else(|| locator.malformed("it isn't where it must be"))?;
        let mut record = Reader::new(record, WHAT);
        if record.array()? != *b"PK\x06\x06" {
            return Err(record.malformed("wrong signature"));
        }
        record.take(28)?;
        let (count, len, start) = (record.u64()?, record.u64()?, record.u64()?);
        Ok(Self {
            is_zip64: true,
            ..Self::new(offset, start, len, count)?
        })
    }

    fn new(offset: u64, start: u64, len: u64, count: u64) -> Result<Self> {
        let end = start.checked_add(len).filter(|end| *end <= offset);
        let end = end.ok_or_else(|| {
            Error::Parse("the central directory of the ZIP archive is out of bounds".into())
        })?;
        if len > MAX_DIRECTORY {
            return Err(Error::Unsupported(format!(
                "a ZIP archive with a central directory of {len} bytes"
            )));
        }
        Ok(Self {
            offset,
            directory: start..end,
            is_zip64: false,
            count,
        })
    }

    /// Reads the central directory.
    pub(super) fn entries(&self, directory: &[u8]) -> Result<Vec<Entry>> {
        let mut reader = Reader::new(directory, "central directory of the ZIP archive");
        let mut entries = Vec::new();
        for _ in 0..self.count {
            entries.push(Entry::read(&mut reader)?);
        }
        if !reader.is_empty() {
            return Err(reader.malformed("it has more entries than it says"));
        }
        // Programs that take different ones of two entries see different files.
        let mut names = HashSet::with_capacity(entries.len());
        if let Some(entry) = entries.iter().find(|entry| !names.insert(&*entry.name)) {
            return Err(reader.malformed(&format!("two entries are named {:?}", entry.name)));
        }
        Ok(entries)
    }
}

/// Whether the record that ends an archive begins here: its comment has to end with the archive.
fn is_end(data: &[u8]) -> bool {
    let comment = data.len().checked_sub(END_LEN).map(u16::try_from);
    let Some(Ok(comment)) = comment else {
        return false;
    };
    data.starts_with(b"PK\x05\x06") && data[END_LEN - 2..END_LEN] == comment.to_le_bytes()
}

impl Entry {
    fn read(reader: &mut Reader<'_>) -> Result<Self> {
        if reader.array()? != *b"PK\x01\x02" {
            return Err(reader.malformed("wrong signature of an entry"));
        }
        reader.take(6)?;
        let method = reader.u16()?;
        reader.take(4)?;
        let crc32 = reader.u32()?;
        let compressed_size = reader.u32()?;
        let size = reader.u32()?;
        let name_len = reader.u16()?;
        let extra_len = reader.u16()?;
        let comment_len = reader.u16()?;
        reader.take(8)?;
        let header_offset = reader.u32()?;
        let name = str::from_utf8(reader.take(name_len.into())?)
            .map_err(|_| reader.malformed("the name of an entry isn't valid UTF-8"))?;
        let extra = reader.take(extra_len.into())?;
        reader.take(comment_len.into())?;

        let mut zip64 = if [size, compressed_size, header_offset].contains(&u32::MAX) {
            zip64_extra(extra)?
        } else {
            None
        };
        // The field has only the values that don't fit, in this order.
        let mut widen = |value: u32| match &mut zip64 {
            Some(zip64) if value == u32::MAX => zip64.u64(),
            _ => Ok(value.into()),
        };
        let size = widen(size)?;
        let compressed_size = widen(compressed_size)?;
        let header_offset = widen(header_offset)?;
        // Some programs would go by the one and some by the other.
        if method == STORED && size != compressed_size {
            return Err(reader.malformed("an entry without compression has two sizes"));
        }
        Ok(Self {
            name: name.to_owned(),
            method,
            crc32,
            compressed_size,
            size,
            header_offset,
        })
    }

    /// Where the local header is, without its variable last part.
    pub(super) fn header(&self, end: &End) -> Result<Range<u64>> {
        let len = (LOCAL_HEADER_LEN + self.name.len()) as u64;
        self.range(self.header_offset, len, end)
    }

    /// Where the data is, according to the local header.
    pub(super) fn data(&self, header: &[u8], end: &End) -> Result<Range<u64>> {
        let mut header = Reader::new(header, "local header in the ZIP archive");
        if header.take(LOCAL_HEADER.len())? != LOCAL_HEADER {
            return Err(header.malformed("wrong signature"));
        }
        header.take(2)?; // version
        let flags = header.u16()?;
        let method = header.u16()?;
        header.take(4)?; // time
        let (crc32, compressed_size, size) = (header.u32()?, header.u32()?, header.u32()?);
        let name_len = header.u16()?;
        let extra_len = header.u16()?;
        if usize::from(name_len) != self.name.len() || header.rest() != self.name.as_bytes() {
            return Err(header.malformed("it is about another file"));
        }
        // Programs that read an archive from its beginning go by this header.
        let is_size = |here: u32, listed: u64| here == u32::MAX || u64::from(here) == listed;
        let is_same = method == self.method
            && (flags & SIZES_FOLLOW != 0
                || crc32 == self.crc32
                    && is_size(compressed_size, self.compressed_size)
                    && is_size(size, self.size));
        if !is_same {
            return Err(header.malformed("it contradicts the central directory"));
        }
        let len = LOCAL_HEADER_LEN as u64 + u64::from(name_len) + u64::from(extra_len);
        let start = self.header_offset.checked_add(len);
        let start = start.ok_or_else(|| self.out_of_bounds())?;
        self.range(start, self.compressed_size, end)
    }

    fn range(&self, start: u64, len: u64, end: &End) -> Result<Range<u64>> {
        start
            .checked_add(len)
            .filter(|limit| *limit <= end.directory.start)
            .map(|limit| start..limit)
            .ok_or_else(|| self.out_of_bounds())
    }

    fn out_of_bounds(&self) -> Error {
        Error::Parse(format!(
            "{:?} is out of the bounds of the ZIP archive",
            self.name
        ))
    }
}

/// Finds the extra field with the values that don't fit into 32 bits.
fn zip64_extra(extra: &[u8]) -> Result<Option<Reader<'_>>> {
    let mut fields = Reader::new(extra, "extra field in the ZIP archive");
    while !fields.is_empty() {
        let (id, len) = (fields.u16()?, fields.u16()?);
        let data = fields.take(len.into())?;
        if id == 1 {
            return Ok(Some(Reader::new(data, "ZIP64 field in the ZIP archive")));
        }
    }
    Ok(None)
}
