//! Writes protobuf messages.

use std::collections::BTreeMap;

/// Fields of a message, each one encoded with its key.
#[derive(Clone, Default)]
pub(crate) struct Fields(BTreeMap<u64, Vec<u8>>);

impl Fields {
    pub(crate) fn number(mut self, number: u64, value: u64) -> Self {
        let field = [varint(number << 3), varint(value)].concat();
        self.0.insert(number, field);
        self
    }

    pub(crate) fn bytes(mut self, number: u64, content: impl AsRef<[u8]>) -> Self {
        self.0.insert(number, bytes(number, content));
        self
    }

    pub(crate) fn fixed64(mut self, number: u64, value: f64) -> Self {
        let field = [varint(number << 3 | 1), value.to_le_bytes().to_vec()].concat();
        self.0.insert(number, field);
        self
    }

    pub(crate) fn without(mut self, number: u64) -> Self {
        self.0.remove(&number).unwrap();
        self
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        self.0.values().flatten().copied().collect()
    }
}

/// A field with text or a message.
pub(crate) fn bytes(number: u64, content: impl AsRef<[u8]>) -> Vec<u8> {
    let content = content.as_ref();
    let mut field = varint(number << 3 | 2);
    field.extend(varint(content.len() as u64));
    field.extend(content);
    field
}

pub(crate) fn varint(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}
