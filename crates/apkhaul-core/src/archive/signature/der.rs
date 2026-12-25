//! The parts of DER and X.509 that signatures need.

use crate::archive::bytes::Reader;
use crate::model::Checksum;
use crate::{Error, Result};

use super::key::{Hash, digest};

pub(super) const INTEGER: u8 = 0x02;
pub(super) const BIT_STRING: u8 = 0x03;
pub(super) const OCTET_STRING: u8 = 0x04;
pub(super) const OID: u8 = 0x06;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;
pub(super) const CONTEXT_0: u8 = 0xa0;

/// Reads a sequence of DER values.
#[derive(Clone)]
pub(super) struct Der<'a>(Reader<'a>);

/// A DER value.
#[derive(Clone, Copy)]
pub(super) struct Value<'a> {
    pub(super) tag: u8,
    pub(super) content: &'a [u8],
    /// The value with its tag and length.
    pub(super) whole: &'a [u8],
}

impl<'a> Der<'a> {
    pub(super) const fn new(data: &'a [u8]) -> Self {
        Self(Reader::new(data, "DER structure in the signature"))
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn next(&mut self) -> Result<Value<'a>> {
        let mut reader = self.0.clone();
        let tag = reader.u8()?;
        let len = match reader.u8()? {
            len @ ..=0x7f => usize::from(len),
            0x81 => reader.u8()?.into(),
            0x82 => u16::from_be_bytes(reader.array()?).into(),
            0x83 => {
                let [high, middle, low] = reader.array()?;
                usize::from(high) << 16 | usize::from(middle) << 8 | usize::from(low)
            }
            _ => return Err(self.0.malformed("unsupported length")),
        };
        reader.take(len)?;
        let whole = self.0.take(self.0.rest().len() - reader.rest().len())?;
        Ok(Value {
            tag,
            content: &whole[whole.len() - len..],
            whole,
        })
    }

    pub(super) fn expect(&mut self, tag: u8) -> Result<Value<'a>> {
        let value = self.next()?;
        if value.tag == tag {
            Ok(value)
        } else {
            Err(self.unexpected())
        }
    }

    /// Skips the next value if it has this tag.
    pub(super) fn optional(&mut self, tag: u8) -> Result<Option<Value<'a>>> {
        if self.0.rest().first() == Some(&tag) {
            self.next().map(Some)
        } else {
            Ok(None)
        }
    }

    /// Content of a value with this tag as a sequence of its own.
    pub(super) fn enter(&mut self, tag: u8) -> Result<Self> {
        self.expect(tag).map(|value| Self::new(value.content))
    }

    pub(super) fn unexpected(&self) -> Error {
        self.0.malformed("unexpected value")
    }
}

/// An X.509 certificate. Its own signature and its dates don't matter for an APK.
#[derive(Clone, Copy)]
pub(super) struct Certificate<'a> {
    /// The certificate as it is.
    pub(super) whole: &'a [u8],
    /// Serial number and issuer, which identify the certificate in a PKCS #7 structure.
    pub(super) serial: &'a [u8],
    pub(super) issuer: &'a [u8],
    /// `SubjectPublicKeyInfo` with its tag and length.
    pub(super) public_key: &'a [u8],
}

impl<'a> Certificate<'a> {
    pub(super) fn parse(whole: &'a [u8]) -> Result<Self> {
        let mut outer = Der::new(whole);
        let mut fields = outer.enter(SEQUENCE)?.enter(SEQUENCE)?;
        if !outer.is_empty() {
            return Err(outer.unexpected());
        }
        fields.optional(CONTEXT_0)?; // version
        let serial = fields.expect(INTEGER)?.whole;
        fields.expect(SEQUENCE)?; // signature algorithm
        let issuer = fields.expect(SEQUENCE)?.whole;
        fields.expect(SEQUENCE)?; // validity
        fields.expect(SEQUENCE)?; // subject
        let public_key = fields.expect(SEQUENCE)?.whole;
        Ok(Self {
            whole,
            serial,
            issuer,
            public_key,
        })
    }

    pub(super) fn sha256(&self) -> Checksum {
        let mut sha256 = [0; 32];
        sha256.copy_from_slice(digest(Hash::Sha256, self.whole).as_ref());
        Checksum::Sha256(sha256)
    }
}
