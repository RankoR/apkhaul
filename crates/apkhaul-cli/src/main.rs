//! The `apkhaul` command.

mod args;
mod commands;
mod logging;
mod output;

use std::process::ExitCode;

use clap::Parser;

use args::{AuthCommand, Cli, Command};
use output::{Exit, Failure};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return args::report(&error).into(),
    };
    logging::start(cli.global.verbose);
    let format = cli.global.format;
    let exit = run(cli).await.unwrap_or_else(|failure| {
        format.fail(&failure);
        failure.exit
    });
    exit.into()
}

async fn run(cli: Cli) -> Result<Exit, Failure> {
    let format = cli.global.format;
    // Also for a command that needs nothing from it, because a mistake in it should never go unnoticed.
    let config = cli.global.config()?;
    match cli.command {
        Command::Auth(AuthCommand::GooglePlay { email }) => {
            format.print(&commands::auth::google_play(&config, &email).await?)?;
        }
        Command::Verify { file, signer } => {
            let signer = signer.pin().await?;
            format.print(&commands::verify::verify(&file, signer.as_ref()).await?)?;
        }
    }
    Ok(Exit::Success)
}
