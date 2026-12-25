//! Store adapters, downloader, verifier, and resolver behind the `apkhaul` CLI.
//!
//! The library never prints and never exits the process. It returns typed errors and reports
//! what it is doing through `tracing` and progress callbacks.

#![deny(
    clippy::dbg_macro,
    clippy::exit,
    clippy::print_stderr,
    clippy::print_stdout
)]
