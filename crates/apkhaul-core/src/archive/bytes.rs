use crate::{Error, Result};

/// Reads little-endian values and never beyond the end.
#[derive(Clone)]
pub(super) struct Reader<'a> {
    rest: &'a [u8],
    /// What the data is, for error messages.
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub(super) const fn new(data: &'a [u8], what: &'static str) -> Self {
        Self { rest: data, what }
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    pub(super) const fn rest(&self) -> &'a [u8] {
        self.rest
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self
            .rest
            .split_at_checked(len)
            .ok_or_else(|| self.malformed("it ends too early"))?;
        self.rest = rest;
        Ok(taken)
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (taken, rest) = self
            .rest
            .split_first_chunk()
            .ok_or_else(|| self.malformed("it ends too early"))?;
        self.rest = rest;
        Ok(*taken)
    }

    pub(super) fn u8(&mut self) -> Result<u8> {
        self.array().map(u8::from_le_bytes)
    }

    pub(super) fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub(super) fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub(super) fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    /// Next bytes after their length in 32 bits.
    pub(super) fn prefixed(&mut self) -> Result<Self> {
        let len = self.u32()?;
        let len = usize::try_from(len).map_err(|_| self.malformed("it ends too early"))?;
        self.take(len).map(|data| Self::new(data, self.what))
    }

    pub(super) fn malformed(&self, why: &str) -> Error {
        Error::Parse(format!("malformed {}: {why}", self.what))
    }
}
