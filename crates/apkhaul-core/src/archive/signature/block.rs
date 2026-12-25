use crate::archive::bytes::Reader;
use crate::archive::file::Archive;
use crate::{Error, Result};

const MAGIC: &[u8] = b"APK Sig Block 42";
const FOOTER_LEN: u64 = 24;
const MAX_LEN: u64 = 64 << 20;
const WHAT: &str = "APK Signing Block";

/// The block before the central directory that holds the signatures since v2.
pub(super) struct SigningBlock {
    /// Where it begins.
    pub(super) offset: u64,
    /// Pairs of an ID and a value.
    pairs: Vec<u8>,
}

impl SigningBlock {
    pub(super) fn find(apk: &Archive) -> Result<Option<Self>> {
        let malformed = |why: &str| Error::Parse(format!("malformed {WHAT}: {why}"));
        let end = apk.end().directory.start;
        let Some(footer) = end.checked_sub(FOOTER_LEN) else {
            return Ok(None);
        };
        let data = apk.section().read(footer..end)?;
        let mut data = Reader::new(&data, WHAT);
        let len = data.u64()?;
        if data.rest() != MAGIC {
            return Ok(None);
        }
        if apk.end().directory.end != apk.end().offset {
            return Err(malformed(
                "there is unsigned data after the central directory",
            ));
        }
        if len > MAX_LEN {
            return Err(malformed("it is too long"));
        }
        // The length doesn't count itself.
        let offset = end.checked_sub(len + 8).filter(|_| len >= FOOTER_LEN);
        let offset = offset.ok_or_else(|| malformed("wrong length"))?;
        let mut pairs = apk.section().read(offset..footer)?;
        if Reader::new(&pairs, WHAT).u64()? != len {
            return Err(malformed("the lengths at both ends differ"));
        }
        pairs.drain(..8);
        Ok(Some(Self { offset, pairs }))
    }

    /// Value of the first pair with this ID.
    pub(super) fn get(&self, wanted: u32) -> Result<Option<Reader<'_>>> {
        let mut pairs = Reader::new(&self.pairs, WHAT);
        while !pairs.is_empty() {
            let len = pairs.u64()?;
            let len = usize::try_from(len).map_err(|_| pairs.malformed("a pair is too long"))?;
            let mut pair = Reader::new(pairs.take(len)?, WHAT);
            if pair.u32()? == wanted {
                return Ok(Some(pair));
            }
        }
        Ok(None)
    }
}
