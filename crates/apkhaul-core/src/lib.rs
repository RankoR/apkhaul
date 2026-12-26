//! Store adapters, downloader, verifier, and resolver behind the `apkhaul` CLI.
//!
//! The library never prints and never exits the process. It returns typed errors and reports
//! what it is doing through `tracing` and progress callbacks.

#![warn(missing_docs)]
#![deny(
    clippy::dbg_macro,
    clippy::exit,
    clippy::print_stderr,
    clippy::print_stdout
)]

pub mod archive;
pub mod batch;
pub mod config;
pub mod download;
pub mod error;
pub mod filename;
pub mod http;
mod json;
pub mod model;
mod play_website;
mod protobuf;
pub mod registry;
pub mod resolver;
pub mod search;
pub mod signers;
pub mod store;
pub mod stores;
pub mod text;

#[cfg(test)]
mod tests;

pub use error::{Error, Result};
