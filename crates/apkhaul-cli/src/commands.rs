//! The subcommands.

pub mod auth;
pub mod download;
mod packages;
pub mod verify;

use apkhaul_core::model::Abi;

/// ABIs for people, or `-` if nobody says which.
fn shown_abis(abis: Vec<Abi>) -> String {
    let names: Vec<_> = abis.into_iter().map(Abi::as_str).collect();
    if names.is_empty() {
        return "-".to_owned();
    }
    names.join(", ")
}
