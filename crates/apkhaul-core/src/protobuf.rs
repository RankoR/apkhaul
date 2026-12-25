//! Reads and writes protobuf messages without generated code.
//!
//! <https://protobuf.dev/programming-guides/encoding/>

#[cfg(test)]
mod tests;

use crate::{Error, Result};

/// Largest field number.
const MAX_NUMBER: u64 = (1 << 29) - 1;

/// Types of the fields that begin and end a group, the old way to nest messages.
const GROUP: u64 = 3;
const END_OF_GROUP: u64 = 4;

/// An encoded message.
///
/// Every call looks for its field anew. Nothing is copied or allocated, so a message that decodes to
/// something much larger than itself does no harm.
#[derive(Clone, Copy)]
pub(crate) struct Message<'a>(&'a [u8]);

#[derive(Clone, Copy)]
enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed64(u64),
    /// A number with 32 bits or a group. No field that is needed is one.
    Other,
}

struct Fields<'a>(&'a [u8]);

impl<'a> Message<'a> {
    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    /// Text of a field, or an empty one if the field is absent.
    pub(crate) fn text(self, number: u64) -> Result<&'a str> {
        match self.single(number)? {
            None => Ok(""),
            Some(Value::Bytes(text)) => {
                std::str::from_utf8(text).map_err(|_| malformed(number, "isn't valid UTF-8"))
            }
            Some(_) => Err(malformed(number, "isn't text")),
        }
    }

    /// Number in a field, or 0 if the field is absent.
    pub(crate) fn number(self, number: u64) -> Result<u64> {
        match self.single(number)? {
            None => Ok(0),
            Some(Value::Varint(value)) => Ok(value),
            Some(_) => Err(malformed(number, "isn't an integer")),
        }
    }

    /// Number in a field of the type `fixed64`, or 0 if the field is absent.
    pub(crate) fn fixed64(self, number: u64) -> Result<u64> {
        match self.single(number)? {
            None => Ok(0),
            Some(Value::Fixed64(value)) => Ok(value),
            Some(_) => Err(malformed(number, "isn't a number with 64 bits")),
        }
    }

    /// Whether a field is there, even if it has the default value.
    pub(crate) fn has(self, number: u64) -> Result<bool> {
        Ok(self.single(number)?.is_some())
    }

    /// Message in a field that must be there.
    pub(crate) fn message(self, number: u64) -> Result<Self> {
        self.single(number)?
            .ok_or_else(|| malformed(number, "is missing"))?
            .message(number)
    }

    /// All messages in a repeated field.
    pub(crate) fn messages(self, number: u64) -> impl Iterator<Item = Result<Self>> {
        Fields(self.0).filter_map(move |field| match field {
            Ok((found, value)) => (found == number).then(|| value.message(number)),
            Err(error) => Some(Err(error)),
        })
    }

    /// All texts in a repeated field.
    pub(crate) fn texts(self, number: u64) -> impl Iterator<Item = Result<&'a str>> {
        self.messages(number).map(move |text| {
            std::str::from_utf8(text?.0).map_err(|_| malformed(number, "isn't valid UTF-8"))
        })
    }

    /// Value of a field that isn't repeated.
    ///
    /// Protobuf lets the last value win, but no encoder writes more than one. If there are several,
    /// the field isn't what it is taken for.
    fn single(self, number: u64) -> Result<Option<Value<'a>>> {
        let mut single = None;
        for field in Fields(self.0) {
            let (found, value) = field?;
            if found == number && single.replace(value).is_some() {
                return Err(malformed(number, "occurs more than once"));
            }
        }
        Ok(single)
    }
}

impl<'a> Value<'a> {
    fn message(self, number: u64) -> Result<Message<'a>> {
        match self {
            Self::Bytes(data) => Ok(Message(data)),
            _ => Err(malformed(number, "isn't a message")),
        }
    }
}

impl<'a> Fields<'a> {
    fn read(&mut self) -> Result<(u64, Value<'a>)> {
        let (number, kind) = self.key()?;
        let value = if kind == GROUP {
            self.skip_group(number)?;
            Value::Other
        } else {
            self.value(kind)?
        };
        Ok((number, value))
    }

    /// Number and type of the next field.
    fn key(&mut self) -> Result<(u64, u64)> {
        let key = self.varint()?;
        let number = key >> 3;
        if number == 0 || number > MAX_NUMBER {
            return Err(broken("invalid field number"));
        }
        Ok((number, key & 7))
    }

    fn value(&mut self, kind: u64) -> Result<Value<'a>> {
        Ok(match kind {
            0 => Value::Varint(self.varint()?),
            1 => {
                let mut value = [0; 8];
                value.copy_from_slice(self.take(8)?);
                Value::Fixed64(u64::from_le_bytes(value))
            }
            2 => {
                let len = self.varint()?;
                Value::Bytes(self.take(usize::try_from(len).unwrap_or(usize::MAX))?)
            }
            5 => self.take(4).map(|_| Value::Other)?,
            _ => return Err(broken("invalid field type")),
        })
    }

    /// Skips the rest of a group. This doesn't recurse, so groups in it can be nested in any depth.
    fn skip_group(&mut self, number: u64) -> Result<()> {
        let mut depth = 0_usize;
        while !self.0.is_empty() {
            match self.key()? {
                (_, GROUP) => depth += 1,
                (_, END_OF_GROUP) if depth > 0 => depth -= 1,
                (end, END_OF_GROUP) if end == number => return Ok(()),
                (_, kind) => {
                    self.value(kind)?;
                }
            }
        }
        Err(broken("invalid field type or a group without an end"))
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0;
        for shift in (0..u64::BITS).step_by(7) {
            let byte = self.take(1)?.first().copied().unwrap_or_default();
            let bits = u64::from(byte & 0x7f);
            if (bits << shift) >> shift != bits {
                break;
            }
            value |= bits << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(broken("a number has more than 64 bits"))
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| broken("it ends too early"))?;
        self.0 = rest;
        Ok(taken)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u64, Value<'a>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.read();
        if field.is_err() {
            // Where the next field begins is unknown.
            self.0 = &[];
        }
        Some(field)
    }
}

/// Writes a message. Every call adds a field.
#[derive(Default)]
pub(crate) struct Writer(Vec<u8>);

impl Writer {
    pub(crate) fn number(&mut self, number: u64, value: u64) {
        self.varint(number << 3);
        self.varint(value);
    }

    pub(crate) fn fixed64(&mut self, number: u64, value: u64) {
        self.varint(number << 3 | 1);
        self.0.extend(value.to_le_bytes());
    }

    /// Adds a text or an encoded message.
    pub(crate) fn bytes(&mut self, number: u64, content: &[u8]) {
        self.varint(number << 3 | 2);
        self.varint(content.len() as u64);
        self.0.extend(content);
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.0
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }
}

fn malformed(number: u64, why: &str) -> Error {
    broken(&format!("field {number} {why}"))
}

fn broken(why: &str) -> Error {
    Error::Parse(format!("malformed protobuf message: {why}"))
}
