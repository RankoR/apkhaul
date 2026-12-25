//! The compiled `AndroidManifest.xml`.
//!
//! The format is defined in `ResourceTypes.h` of the Android platform.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use super::bytes::Reader;
use crate::model::PackageId;
use crate::{Error, Result};

const WHAT: &str = "AndroidManifest.xml";

const CHUNK_STRINGS: u16 = 0x0001;
const CHUNK_XML: u16 = 0x0003;
const CHUNK_START_ELEMENT: u16 = 0x0102;
/// Elements, namespaces, and texts
const CHUNK_NODES: RangeInclusive<u16> = 0x0100..=0x017f;
const CHUNK_RESOURCE_IDS: u16 = 0x0180;

const NONE: u32 = u32::MAX;
const UTF8: u32 = 1 << 8;

const TYPE_REFERENCE: u8 = 0x01;
const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;

/// Limits that keep a small file from causing much work: all attributes may share one long string.
const MAX_ATTRIBUTES: u16 = 1000;
const MAX_STRING: usize = 128 << 10;

const VERSION_CODE: u32 = 0x0101_021b;
const VERSION_NAME: u32 = 0x0101_021c;
const VERSION_CODE_MAJOR: u32 = 0x0101_0576;

/// What the root element of the manifest says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Manifest {
    pub(super) package_id: PackageId,
    pub(super) version_code: i64,
    pub(super) version_name: Option<String>,
    pub(super) split: Option<String>,
}

impl Manifest {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        let (kind, mut chunks) = chunk(&mut Reader::new(data, WHAT))?;
        if kind != CHUNK_XML {
            return Err(chunks.body.malformed("it isn't compiled"));
        }
        let mut strings = None;
        let mut resource_ids = None;
        let mut in_document = false;
        loop {
            let (kind, chunk) = chunk(&mut chunks.body)?;
            match kind {
                CHUNK_STRINGS if strings.is_none() && !in_document => {
                    strings = Some(Strings::new(chunk)?);
                }
                CHUNK_RESOURCE_IDS if resource_ids.is_none() && !in_document => {
                    resource_ids = Some(chunk.body);
                }
                // Android goes by the last ones before the document, other programs by the first.
                CHUNK_STRINGS | CHUNK_RESOURCE_IDS => {
                    return Err(chunks.body.malformed("ambiguous strings or resource IDs"));
                }
                CHUNK_START_ELEMENT => {
                    let strings = strings.ok_or_else(|| chunks.body.malformed("no strings"))?;
                    let resource_ids = resource_ids.unwrap_or(Reader::new(&[], WHAT));
                    return Self::from_root(chunk.body, &strings, &resource_ids);
                }
                kind if CHUNK_NODES.contains(&kind) => in_document = true,
                _ => {}
            }
        }
    }

    fn from_root(
        mut element: Reader<'_>,
        strings: &Strings<'_>,
        resource_ids: &Reader<'_>,
    ) -> Result<Self> {
        let start = element.clone();
        element.take(4)?;
        if strings.get(element.u32()?)? != "manifest" {
            return Err(element.malformed("the root element isn't <manifest>"));
        }
        let (attributes, len, count) = (element.u16()?, element.u16()?, element.u16()?);
        if count > MAX_ATTRIBUTES {
            return Err(element.malformed("too many attributes"));
        }
        let mut element = start;
        element.take(attributes.into())?;

        let mut values = HashMap::new();
        let mut last_id = 0;
        for _ in 0..count {
            let mut attribute = Reader::new(element.take(len.into())?, WHAT);
            let namespace = attribute.u32()?;
            let name = attribute.u32()?;
            let raw = attribute.u32()?;
            attribute.take(3)?; // size of the value
            let value = (attribute.u8()?, attribute.u32()?);

            // Android finds some attributes by their ID, whatever their names are. It expects them
            // in this order and overlooks others.
            let id = id_at(resource_ids, name);
            if id != 0 && id < last_id {
                return Err(element.malformed("the attributes aren't in order"));
            }
            last_id = last_id.max(id);
            let by_id = match id {
                VERSION_CODE => Some("versionCode"),
                VERSION_CODE_MAJOR => Some("versionCodeMajor"),
                VERSION_NAME => Some("versionName"),
                _ => None,
            };
            // It finds others by their names, whatever their IDs are.
            let by_name = if namespace == NONE {
                let name = strings.get(name)?;
                ["package", "split"].into_iter().find(|it| *it == name)
            } else {
                strings.get(namespace)?;
                None
            };
            // Of these, it takes the text from the source rather than the compiled value.
            if by_name.is_some()
                && raw != NONE
                && (value.0 != TYPE_STRING || strings.get(raw)? != strings.get(value.1)?)
            {
                return Err(element.malformed("an attribute has two values"));
            }
            for wanted in by_id.into_iter().chain(by_name) {
                // Which one of two counts would depend on the program that reads them.
                if values.insert(wanted, value).is_some() {
                    return Err(element.malformed(&format!("two attributes {wanted}")));
                }
            }
        }

        let number = |name| match values.get(name) {
            None => Ok(0),
            Some((TYPE_INT_DEC | TYPE_INT_HEX, value)) => Ok(*value),
            Some(_) => Err(element.malformed(&format!("{name} isn't a number"))),
        };
        let text = |name| match values.get(name) {
            None => Ok(None),
            Some((TYPE_STRING, value)) => strings.get(*value).map(Some),
            Some((TYPE_REFERENCE, _)) if name == "versionName" => Ok(None),
            Some(_) => Err(element.malformed(&format!("{name} isn't a text"))),
        };
        let package = text("package")?.ok_or_else(|| element.malformed("no package name"))?;
        let version_code =
            u64::from(number("versionCodeMajor")?) << 32 | u64::from(number("versionCode")?);
        Ok(Self {
            package_id: PackageId::new(package)?,
            version_code: version_code.cast_signed(),
            version_name: text("versionName")?,
            // To Android, an empty name is none.
            split: text("split")?.filter(|name| !name.is_empty()),
        })
    }
}

/// A chunk without the first eight bytes of its header.
struct Chunk<'a> {
    header: Reader<'a>,
    body: Reader<'a>,
}

/// Reads the next chunk and its type.
fn chunk<'a>(reader: &mut Reader<'a>) -> Result<(u16, Chunk<'a>)> {
    let kind = reader.u16()?;
    let header_len = usize::from(reader.u16()?);
    let len = reader.u32()?;
    let too_short = || reader.malformed("a chunk is shorter than its header");
    let header_len = header_len.checked_sub(8).ok_or_else(too_short)?;
    let len = usize::try_from(len).ok().and_then(|len| len.checked_sub(8));
    let body_len = len
        .and_then(|len| len.checked_sub(header_len))
        .ok_or_else(too_short)?;
    let chunk = Chunk {
        header: Reader::new(reader.take(header_len)?, WHAT),
        body: Reader::new(reader.take(body_len)?, WHAT),
    };
    Ok((kind, chunk))
}

/// Resource ID of the attribute whose name is the string with this index, or 0.
fn id_at(resource_ids: &Reader<'_>, index: u32) -> u32 {
    usize::try_from(index)
        .ok()
        .and_then(|index| resource_ids.rest().as_chunks::<4>().0.get(index))
        .map_or(0, |id| u32::from_le_bytes(*id))
}

/// The strings that the document refers to.
struct Strings<'a> {
    offsets: &'a [[u8; 4]],
    data: Reader<'a>,
    is_utf8: bool,
}

impl<'a> Strings<'a> {
    fn new(mut chunk: Chunk<'a>) -> Result<Self> {
        let header_len = chunk.header.rest().len() + 8;
        let out_of_bounds = |_| Error::Parse(format!("malformed {WHAT}: too many strings"));
        let count = usize::try_from(chunk.header.u32()?).map_err(out_of_bounds)?;
        let has_styles = chunk.header.u32()? > 0;
        let flags = chunk.header.u32()?;
        let start = usize::try_from(chunk.header.u32()?).map_err(out_of_bounds)?;
        let end = usize::try_from(chunk.header.u32()?).map_err(out_of_bounds)?;

        let mut data = chunk.body.clone();
        let before = start.checked_sub(header_len);
        data.take(before.ok_or_else(|| data.malformed("the strings begin in the header"))?)?;
        if has_styles {
            let len = end.checked_sub(start);
            let len = len.ok_or_else(|| data.malformed("the styles precede the strings"))?;
            data = Reader::new(data.take(len)?, WHAT);
        }
        let offsets = chunk.body.rest().as_chunks::<4>().0;
        let offsets = offsets.get(..count);
        Ok(Self {
            offsets: offsets.ok_or_else(|| data.malformed("too many strings"))?,
            data,
            is_utf8: flags & UTF8 != 0,
        })
    }

    fn get(&self, index: u32) -> Result<String> {
        let text = self.decode(index)?;
        // Android cuts it there.
        if text.contains('\0') {
            return Err(self.data.malformed("a string has a zero in it"));
        }
        Ok(text)
    }

    fn decode(&self, index: u32) -> Result<String> {
        let mut data = self.data.clone();
        let offset = usize::try_from(index)
            .ok()
            .and_then(|index| self.offsets.get(index))
            .and_then(|offset| usize::try_from(u32::from_le_bytes(*offset)).ok())
            .ok_or_else(|| data.malformed("no such string"))?;
        data.take(offset)?;
        let not_text = || self.data.malformed("a string isn't valid Unicode");
        // For Android, a string without a zero after it doesn't exist.
        let no_end = || self.data.malformed("a string has no end");
        if self.is_utf8 {
            // The length in UTF-16 comes first. Neither can be more than `MAX_STRING`.
            len8(&mut data)?;
            let len = len8(&mut data)?;
            let text = str::from_utf8(data.take(len)?);
            if data.u8()? != 0 {
                return Err(no_end());
            }
            text.map(str::to_owned).map_err(|_| not_text())
        } else {
            if offset % 2 != 0 {
                return Err(self.data.malformed("a string begins within a character"));
            }
            let len = len16(&mut data)?.checked_mul(2);
            let len = len.filter(|len| *len <= MAX_STRING);
            let len = len.ok_or_else(|| self.data.malformed("a string is too long"))?;
            let units = data.take(len)?.as_chunks().0;
            if data.u16()? != 0 {
                return Err(no_end());
            }
            let units: Vec<_> = units.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
            String::from_utf16(&units).map_err(|_| not_text())
        }
    }
}

/// Length in one byte, or in two if the highest bit is set.
fn len8(data: &mut Reader<'_>) -> Result<usize> {
    let first = data.u8()?;
    Ok(if first & 0x80 == 0 {
        first.into()
    } else {
        usize::from(first & 0x7f) << 8 | usize::from(data.u8()?)
    })
}

/// Length in 16 bits, or in 32 if the highest bit is set.
fn len16(data: &mut Reader<'_>) -> Result<usize> {
    let first = data.u16()?;
    Ok(if first & 0x8000 == 0 {
        first.into()
    } else {
        usize::from(first & 0x7fff) << 16 | usize::from(data.u16()?)
    })
}
