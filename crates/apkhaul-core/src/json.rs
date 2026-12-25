//! JSON in the answers of stores.

use serde::de::DeserializeOwned;

use crate::error::without_value;
use crate::{Error, Result};

#[cfg(test)]
mod tests;

/// Reads JSON that a server sent. `what` names it in the error.
///
/// The error says where the JSON is malformed and what was expected there, but not what was there
/// instead, because that could be a signed URL.
pub(crate) fn parse<T: DeserializeOwned>(what: &str, json: &[u8]) -> Result<T> {
    serde_json::from_slice(json).map_err(|error| {
        let message = error.to_string();
        let position = format!(" at line {} column {}", error.line(), error.column());
        // It is at the end, and there it could hide behind the value.
        let (message, position) = match message.strip_suffix(&position) {
            Some(message) => (message, position.as_str()),
            None => (message.as_str(), ""),
        };
        // Any other message is a fixed text of serde_json.
        let message = if error.is_data() {
            about_data(message)
        } else {
            message
        };
        Error::Parse(format!("malformed {what}: {message}{position}"))
    })
}

/// Lets only messages pass that are known to be harmless. Types such as `PackageId` repeat what
/// they can't read.
fn about_data(message: &str) -> &str {
    const HARMLESS: [&str; 3] = ["missing field `", "duplicate field `", "invalid length "];
    if HARMLESS.iter().any(|start| message.starts_with(start)) {
        return message;
    }
    match without_value(message) {
        same if same == message => "invalid value",
        shortened => shortened,
    }
}
