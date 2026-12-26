//! The subcommands.

pub mod auth;
pub mod download;
mod packages;
pub mod search;
pub mod signers;
pub mod sources;
pub mod verify;
pub mod versions;

use apkhaul_core::model::Abi;

#[cfg(test)]
mod tests;

/// ABIs for people, or `-` if nobody says which.
fn shown_abis(abis: Vec<Abi>) -> String {
    let names: Vec<_> = abis.into_iter().map(Abi::as_str).collect();
    if names.is_empty() {
        return "-".to_owned();
    }
    names.join(", ")
}

/// Widest column. A single long value would otherwise stretch all lines, and `format!` even panics if a
/// width needs more than 16 bits.
const MAX_WIDTH: usize = 80;

/// Lines with columns that are as wide as their longest value, up to a limit. Longer values stay whole.
///
/// What a store can choose freely belongs into the last column. It could look like other columns otherwise.
fn table<const COLUMNS: usize>(rows: Vec<[String; COLUMNS]>) -> Vec<String> {
    let width = |column: usize| {
        let values = rows.iter().map(|row| row[column].chars().count());
        values.max().unwrap_or_default().min(MAX_WIDTH)
    };
    let widths: [usize; COLUMNS] = std::array::from_fn(width);
    let line = |row: &[String; COLUMNS]| {
        let cells = row
            .iter()
            .zip(widths)
            .map(|(value, width)| format!("{value:width$}"));
        cells.collect::<Vec<_>>().join("  ").trim_end().to_owned()
    };
    rows.iter().map(line).collect()
}
