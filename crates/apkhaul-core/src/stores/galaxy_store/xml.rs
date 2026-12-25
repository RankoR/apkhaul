//! A reader for the XML that the store answers with: one element with a flat list of elements that
//! have nothing but text.
//!
//! It accepts only that, so that an answer in another format is an error instead of being understood
//! halfway. The errors don't repeat what the answer says, because it could be a signed URL.

use crate::{Error, Result};

/// Most elements in the list. The store sends 13.
const MAX_ELEMENTS: usize = 64;
const MAX_NAME: usize = 64;
/// Longest text of an element. The longest one seen has 1,347 bytes.
const MAX_TEXT: usize = 16 << 10;

/// The elements of a list with their texts, each name only once.
#[derive(Debug)]
pub(super) struct Elements<'a>(Vec<(&'a str, String)>);

enum Tag<'a> {
    Start(&'a str),
    End(&'a str),
    /// `<name/>`
    Empty(&'a str),
}

struct Reader<'a> {
    len: usize,
    rest: &'a str,
}

impl<'a> Elements<'a> {
    /// Reads the list in the element `root`.
    pub(super) fn read(xml: &'a [u8], root: &str) -> Result<Self> {
        let xml = str::from_utf8(xml).map_err(|_| Error::Parse("it isn't valid UTF-8".into()))?;
        let mut reader = Reader {
            len: xml.len(),
            rest: xml,
        };
        if reader.skip("<?xml ") {
            reader.until("?>")?;
        }
        reader.skip_space();
        if !matches!(reader.tag()?, Tag::Start(name) if name == root) {
            return Err(reader.error("this isn't the expected element"));
        }
        let mut elements = Self(Vec::new());
        loop {
            reader.skip_space();
            let (name, text) = match reader.tag()? {
                Tag::Start(name) => (name, reader.text_of(name)?),
                Tag::Empty(name) => (name, String::new()),
                Tag::End(name) if name == root => break,
                Tag::End(_) => return Err(reader.error("this element wasn't open")),
            };
            if elements.0.len() == MAX_ELEMENTS {
                return Err(reader.error("there are too many elements"));
            }
            if elements.get(name).is_some() {
                return Err(reader.error("this element was there already"));
            }
            elements.0.push((name, text));
        }
        reader.skip_space();
        if !reader.rest.is_empty() {
            return Err(reader.error("something follows the last element"));
        }
        Ok(elements)
    }

    pub(super) fn get(&self, name: &str) -> Option<&str> {
        let mut elements = self.0.iter();
        elements
            .find(|(it, _)| *it == name)
            .map(|(_, text)| text.as_str())
    }
}

impl<'a> Reader<'a> {
    fn error(&self, why: &str) -> Error {
        let position = self.len - self.rest.len();
        Error::Parse(format!("malformed XML before byte {position}: {why}"))
    }

    fn skip(&mut self, prefix: &str) -> bool {
        let rest = self.rest.strip_prefix(prefix);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn skip_space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    /// What comes before `end`, which is skipped too.
    fn until(&mut self, end: &str) -> Result<&'a str> {
        let (before, rest) = self
            .rest
            .split_once(end)
            .ok_or_else(|| self.error("the end is missing"))?;
        self.rest = rest;
        Ok(before)
    }

    /// A tag without attributes. Comments, processing instructions, and a `DOCTYPE` have no name in
    /// this place, so they are errors.
    fn tag(&mut self) -> Result<Tag<'a>> {
        if !self.skip("<") {
            return Err(self.error("a tag is missing"));
        }
        let is_end = self.skip("/");
        let is_name = |byte: &u8| byte.is_ascii_alphanumeric() || b"_-.".contains(byte);
        let len = self.rest.bytes().take_while(is_name).count();
        let (name, rest) = self.rest.split_at(len);
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(self.error("this isn't the name of an element"));
        }
        self.rest = rest;
        match (is_end, self.skip(">")) {
            (true, true) => Ok(Tag::End(name)),
            (false, true) => Ok(Tag::Start(name)),
            (false, false) if self.skip("/>") => Ok(Tag::Empty(name)),
            _ => Err(self.error("there is more than a name in a tag")),
        }
    }

    /// The text up to the end of the element `name`, which is open.
    fn text_of(&mut self, name: &str) -> Result<String> {
        let mut text = String::new();
        loop {
            let len = self.rest.find(['<', '&']);
            let len = len.ok_or_else(|| self.error("the end of an element is missing"))?;
            let (plain, rest) = self.rest.split_at(len);
            text.push_str(plain);
            self.rest = rest;
            if self.skip("<![CDATA[") {
                text.push_str(self.until("]]>")?);
            } else if self.skip("&") {
                let reference = self.until(";")?;
                let character = character(reference);
                text.push(character.ok_or_else(|| self.error("this character is unknown"))?);
            } else {
                break;
            }
        }
        if !matches!(self.tag()?, Tag::End(it) if it == name) {
            return Err(self.error("an element has more than text"));
        }
        if text.len() > MAX_TEXT {
            return Err(self.error("the text of an element is too long"));
        }
        if text.contains(|it: char| it.is_control() && !matches!(it, '\t' | '\r' | '\n')) {
            return Err(self.error("a text has control characters"));
        }
        Ok(text)
    }
}

/// The character that `&reference;` stands for.
fn character(reference: &str) -> Option<char> {
    let (digits, radix) = match reference {
        "amp" => return Some('&'),
        "apos" => return Some('\''),
        "gt" => return Some('>'),
        "lt" => return Some('<'),
        "quot" => return Some('"'),
        _ => match (reference.strip_prefix("#x"), reference.strip_prefix('#')) {
            (Some(digits), _) => (digits, 16),
            (None, digits) => (digits?, 10),
        },
    };
    // Otherwise a sign would be accepted too.
    let is_number = digits.chars().all(|digit| digit.is_digit(radix));
    let code = u32::from_str_radix(digits, radix).ok();
    code.filter(|_| is_number).and_then(char::from_u32)
}
