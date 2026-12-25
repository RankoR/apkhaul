//! Builds ZIP archives.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

#[derive(Clone, Debug, Default)]
pub(crate) struct Zip {
    files: Vec<File>,
    comment: Vec<u8>,
    zip64: bool,
}

#[derive(Clone, Debug)]
struct File {
    name: Vec<u8>,
    method: u16,
    /// Content as it is stored.
    packed: Vec<u8>,
    size: usize,
    crc32: u32,
}

impl Zip {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn stored(self, name: impl AsRef<[u8]>, content: impl AsRef<[u8]>) -> Self {
        let packed = content.as_ref().to_vec();
        self.packed(name, 0, content, packed)
    }

    pub(crate) fn deflated(self, name: impl AsRef<[u8]>, content: impl AsRef<[u8]>) -> Self {
        let packed = deflate(content.as_ref());
        self.packed(name, 8, content, packed)
    }

    /// Adds a file that claims to be `content` compressed with `method`.
    pub(crate) fn packed(
        mut self,
        name: impl AsRef<[u8]>,
        method: u16,
        content: impl AsRef<[u8]>,
        packed: Vec<u8>,
    ) -> Self {
        let mut crc = Crc::new();
        crc.update(content.as_ref());
        self.files.push(File {
            name: name.as_ref().to_vec(),
            method,
            packed,
            size: content.as_ref().len(),
            crc32: crc.sum(),
        });
        self
    }

    pub(crate) fn comment(mut self, comment: impl AsRef<[u8]>) -> Self {
        self.comment = comment.as_ref().to_vec();
        self
    }

    /// Puts all sizes and offsets into the ZIP64 structures.
    pub(crate) fn zip64(mut self) -> Self {
        self.zip64 = true;
        self
    }

    pub(crate) fn build(&self) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut directory = Vec::new();
        for file in &self.files {
            let offset = archive.len();
            let fields = |size: [u32; 2], extra: usize| {
                let mut fields = le16(&[20, 0, file.method.into(), 0, 0]);
                fields.extend(le32(&[file.crc32, size[0], size[1]]));
                fields.extend(le16(&[file.name.len(), extra]));
                fields
            };
            let sizes = [file.packed.len() as u32, file.size as u32];
            // An extra field that only the local header has, as from an alignment tool
            let padding = [0; 5];
            archive.extend(b"PK\x03\x04");
            archive.extend(fields(sizes, padding.len()));
            archive.extend(&file.name);
            archive.extend(padding);
            archive.extend(&file.packed);

            let (sizes, listed_offset, extra) = if self.zip64 {
                // An unknown field comes first.
                let mut extra = le16(&[0x9999, 1]);
                extra.push(0);
                extra.extend(le16(&[1, 24]));
                extra.extend(le64(&[file.size, file.packed.len(), offset]));
                ([u32::MAX; 2], u32::MAX, extra)
            } else {
                (sizes, offset as u32, Vec::new())
            };
            directory.extend(b"PK\x01\x02");
            directory.extend(le16(&[20]));
            directory.extend(fields(sizes, extra.len()));
            directory.extend(le16(&[3, 0, 0, 0, 0]));
            directory.extend(le32(&[listed_offset]));
            directory.extend(&file.name);
            directory.extend(extra);
            directory.extend(b"abc");
        }

        let start = archive.len();
        archive.extend(&directory);
        let mut count = self.files.len();
        let mut place = [directory.len() as u32, start as u32];
        if self.zip64 {
            let end = archive.len();
            archive.extend(b"PK\x06\x06");
            archive.extend(le64(&[44]));
            archive.extend(le16(&[45, 45]));
            archive.extend(le32(&[0, 0]));
            archive.extend(le64(&[count, count, directory.len(), start]));
            archive.extend(b"PK\x06\x07");
            archive.extend(le32(&[0]));
            archive.extend(le64(&[end]));
            archive.extend(le32(&[1]));
            count = 0xffff;
            place = [u32::MAX; 2];
        }
        archive.extend(b"PK\x05\x06");
        archive.extend(le16(&[0, 0, count, count]));
        archive.extend(le32(&place));
        archive.extend(le16(&[self.comment.len()]));
        archive.extend(&self.comment);
        archive
    }
}

pub(crate) fn deflate(content: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(content).unwrap();
    encoder.finish().unwrap()
}

pub(crate) fn le16(values: &[usize]) -> Vec<u8> {
    let values = values.iter().map(|value| u16::try_from(*value).unwrap());
    values.flat_map(u16::to_le_bytes).collect()
}

pub(crate) fn le32(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn le64(values: &[usize]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| (*value as u64).to_le_bytes())
        .collect()
}
