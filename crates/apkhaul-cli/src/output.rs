//! What the program prints, and the exit code.

use std::io::{self, Write};
use std::process::ExitCode;

use apkhaul_core::error::describe;
use apkhaul_core::text::is_printable;
use clap::ValueEnum;
use serde::Serialize;

#[cfg(test)]
mod tests;

/// Format of the result on stdout.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum Format {
    /// For people
    #[default]
    Text,
    /// One JSON document, also if the command fails
    Json,
}

/// How the program ends. The help of the program explains the codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    Success = 0,
    Fatal = 1,
    /// Nothing succeeded, but not because something was broken.
    Rejected = 3,
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit as u8)
    }
}

/// Why a command has no result.
#[derive(Debug, Serialize)]
pub struct Failure {
    #[serde(skip)]
    pub exit: Exit,
    kind: &'static str,
    message: String,
}

impl Failure {
    /// The command line or stdin has something wrong.
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            exit: Exit::Fatal,
            kind: "usage",
            message: message.into(),
        }
    }

    /// Stdout can't be written to.
    pub fn unwritable(source: io::Error) -> Self {
        let context = "can't write to stdout".to_owned();
        apkhaul_core::Error::Io { context, source }.into()
    }

    /// The same failure with the place of what is wrong.
    pub fn in_context(self, context: &str) -> Self {
        Self {
            message: format!("{context}: {}", self.message),
            ..self
        }
    }

    /// The same failure for something that works, but has nothing good to say.
    pub fn rejected(self) -> Self {
        Self {
            exit: Exit::Rejected,
            ..self
        }
    }
}

impl From<apkhaul_core::Error> for Failure {
    fn from(error: apkhaul_core::Error) -> Self {
        Self {
            exit: Exit::Fatal,
            kind: error.kind(),
            message: describe(&error),
        }
    }
}

/// A result in the format for people.
pub trait Text {
    /// The lines without their ends. They may have text from a store as it is.
    fn lines(&self) -> Vec<String>;
}

impl Format {
    /// Prints the result of a command. It is the only thing on stdout.
    pub fn print(self, result: &(impl Serialize + Text)) -> Result<(), Failure> {
        let text = match self {
            Self::Text => {
                let lines = result.lines().into_iter();
                Ok(lines.map(|line| printable(&line) + "\n").collect())
            }
            Self::Json => json(result),
        };
        text.and_then(|text| write_stdout(&text))
            .map_err(Failure::unwritable)
    }

    /// Reports why there is no result.
    pub fn fail(self, failure: &Failure) {
        diagnose("error", &failure.message);
        self.fail_silently(failure);
    }

    /// Like [`fail`](Self::fail) if the message is on stderr already.
    pub fn fail_silently(self, failure: &Failure) {
        #[derive(Serialize)]
        struct Document<'a> {
            error: &'a Failure,
        }

        if self == Self::Json {
            // Stderr has the message too, and the exit code says the rest.
            let _ = json(&Document { error: failure }).and_then(|text| write_stdout(&text));
        }
    }
}

/// Writes a line to stderr.
pub fn diagnose(label: &str, message: &str) {
    let line = format!("{label}: {}\n", printable(message));
    // There is no other place to report it to.
    let _ = io::stderr().write_all(line.as_bytes());
}

fn write_stdout(text: &str) -> io::Result<()> {
    unless_closed(io::stdout().write_all(text.as_bytes()))
}

/// Completes writing to stdout. Whoever reads it may have seen enough and close it, which is not an
/// error.
pub fn unless_closed(written: io::Result<()>) -> io::Result<()> {
    match written.and_then(|()| io::stdout().flush()) {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

/// Replaces what could drive the terminal or look like another line.
fn printable(text: &str) -> String {
    text.replace(|char| !is_printable(char), "\u{fffd}")
}

/// One line of JSON that is safe to look at in a terminal.
pub fn json(value: &impl Serialize) -> io::Result<String> {
    let mut text = String::new();
    for char in serde_json::to_string(value)?.chars() {
        if is_printable(char) {
            text.push(char);
        } else {
            // It can only be in a string, where this stands for the same character. None of them needs
            // more than four digits.
            text.push_str(&format!("\\u{:04x}", u32::from(char)));
        }
    }
    Ok(text + "\n")
}
