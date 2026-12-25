use std::sync::Arc;

use super::file::{Archive, Section};
use super::signature;
use crate::model::Checksum;
use crate::{Error, Result};

/// Reads one file from a JAR that has to be signed with this key and no other. The key is SHA-256 of
/// the certificate.
///
/// `jar_name` is for error messages. All files in the JAR together may unpack to `max_len` bytes.
pub(crate) fn read_signed_jar(
    jar_name: &str,
    jar: Arc<Vec<u8>>,
    key: Checksum,
    file: &str,
    max_len: u64,
) -> Result<Vec<u8>> {
    let mut budget = max_len;
    let jar = Archive::open(Section::of_bytes(jar_name, jar), &mut budget)?;
    let signers = signature::jar::verify(&jar)?.current;
    if signers != [key] {
        let signers: Vec<_> = signers.iter().map(Checksum::to_string).collect();
        return Err(Error::SignatureMismatch(format!(
            "{jar_name} is signed by {}, but the expected key is {key}",
            signers.join(" and ")
        )));
    }
    let entry = jar.entry(file);
    let entry = entry.ok_or_else(|| Error::Parse(format!("{jar_name} doesn't have {file:?}")))?;
    jar.read(entry, max_len)
}
