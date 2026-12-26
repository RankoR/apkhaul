//! The `apkhaul` command.

mod args;
mod commands;
mod logging;
mod output;
mod progress;

use std::process::ExitCode;

use clap::Parser;

use args::{AuthCommand, Cli, Command, SignersCommand};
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
    let output = cli.global.output();
    let format = output.format;
    // Also for a command that needs nothing from it, because a mistake in it should never go unnoticed.
    let config = cli.global.config(cli.command.sources())?;
    match cli.command {
        Command::Download(args) => {
            return commands::download::download(&config, &args, output).await;
        }
        Command::Versions { packages, search } => {
            return commands::versions::versions(&config, packages, &search, output).await;
        }
        Command::Search(args) => {
            return commands::search::search(&config, &args, output).await;
        }
        Command::Sources => format.print(&commands::sources::sources(&config)?)?,
        Command::Auth(AuthCommand::GooglePlay { email }) => {
            format.print(&commands::auth::google_play(&config, &email).await?)?;
        }
        Command::Signers(SignersCommand::Update) => {
            format.print(&commands::signers::update(&config, output).await?)?;
        }
        Command::Verify { file, signer } => {
            let signer = signer.pin().await?;
            format.print(&commands::verify::verify(&file, signer.as_ref()).await?)?;
        }
    }
    Ok(Exit::Success)
}
