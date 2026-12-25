//! The `apkhaul` command.

use clap::Parser;

/// Download free Android packages from multiple stores.
#[derive(Debug, Parser)]
#[command(name = "apkhaul", version, arg_required_else_help = true)]
struct Cli {}

fn main() {
    Cli::parse();
}
