//! Reads protobuf messages without generated code.
//!
//! <https://protobuf.dev/programming-guides/encoding/>

#[cfg(test)]
mod tests;

use crate::{Error, Result};

/// Largest field number.
const MAX_NUMBER: u64 = (1 << 29) - 1;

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
    /// A number with a fixed length. No field that is needed has one.
    Fixed,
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
        let key = self.varint()?;
        let number = key >> 3;
        if number == 0 || number > MAX_NUMBER {
            return Err(broken("invalid field number"));
        }
        let value = match key & 7 {
            0 => Value::Varint(self.varint()?),
            1 => self.take(8).map(|_| Value::Fixed)?,
            2 => {
                let len = self.varint()?;
                Value::Bytes(self.take(usize::try_from(len).unwrap_or(usize::MAX))?)
            }
            5 => self.take(4).map(|_| Value::Fixed)?,
            _ => return Err(broken("invalid field type")),
        };
        Ok((number, value))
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

fn malformed(number: u64, why: &str) -> Error {
    broken(&format!("field {number} {why}"))
}

fn broken(why: &str) -> Error {
    Error::Parse(format!("malformed protobuf message: {why}"))
}
