//! `apkhaul auth`

use std::io::{self, BufRead, IsTerminal, Read, Write};

use apkhaul_core::Error;
use apkhaul_core::config::{Config, Secret};
use apkhaul_core::stores::google_play::exchange_oauth_token;
use console::Term;
#[cfg(unix)]
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
use serde::{Serialize, Serializer};

use crate::output::{Failure, Text};

#[cfg(test)]
mod tests;

/// What a shell reports for a program that Ctrl-C has ended.
const INTERRUPTED: i32 = 130;
/// Longest line that is read as a token.
const MAX_TOKEN: u64 = 64 << 10;

/// The credential that the command is for. This is the only place that prints one.
#[derive(Serialize)]
pub struct AasToken {
    #[serde(serialize_with = "exposed")]
    aas_token: Secret,
}

fn exposed<S: Serializer>(token: &Secret, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(token.expose())
}

impl Text for AasToken {
    fn lines(&self) -> Vec<String> {
        vec![self.aas_token.expose().to_owned()]
    }
}

pub async fn google_play(config: &Config, email: &str) -> Result<AasToken, Failure> {
    let exchange = async {
        let oauth_token = read_token().await?;
        let aas_token = exchange_oauth_token(config, email, &oauth_token).await?;
        Ok(AasToken { aas_token })
    };
    // Without a question, Ctrl-C needs no help to end the program.
    if !io::stdin().is_terminal() {
        return exchange.await;
    }
    #[cfg(unix)]
    let modes = tcgetattr(io::stdin()).map_err(|error| unreadable(error.into()))?;
    tokio::select! {
        // It has to be ready before the question changes the terminal. From then on, nothing else ends the
        // program on Ctrl-C, so it covers the request too.
        biased;
        Ok(()) = tokio::signal::ctrl_c() => {
            // A script that started the program would otherwise go on with a terminal that shows nothing.
            #[cfg(unix)]
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &modes);
            // Returning would wait for the answer.
            std::process::exit(INTERRUPTED)
        }
        token = exchange => token,
    }
}

/// Others can see the arguments of a program, so the token isn't one.
async fn read_token() -> Result<Secret, Failure> {
    let token = if io::stdin().is_terminal() {
        prompt("OAuth token: ").await?
    } else {
        let mut line = String::new();
        let mut stdin = io::stdin().lock().take(MAX_TOKEN + 1);
        stdin.read_line(&mut line).map_err(unreadable)?;
        if line.len() as u64 > MAX_TOKEN {
            return Err(Failure::usage("the OAuth token is too long"));
        }
        line
    };
    let token = token.trim().parse();
    token.map_err(|error| Failure::usage(format!("the OAuth token is malformed: {error}")))
}

/// Asks for something that must not be visible on the screen.
async fn prompt(question: &'static str) -> Result<String, Failure> {
    let mut terminal = Term::stderr();
    if !terminal.is_term() {
        return Err(Failure::usage(
            "can't ask for the OAuth token if stderr isn't a terminal; pass the token to stdin",
        ));
    }
    let ask = move || {
        terminal.write_all(question.as_bytes())?;
        terminal.read_secure_line()
    };
    let answer = tokio::task::spawn_blocking(ask).await;
    answer
        .map_err(io::Error::from)
        .flatten()
        .map_err(unreadable)
}

fn unreadable(source: io::Error) -> Failure {
    let context = "can't read the OAuth token".to_owned();
    Error::Io { context, source }.into()
}
