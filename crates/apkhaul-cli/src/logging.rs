//! Shows on stderr what the library logs.

use std::fmt::{Debug, Write};

use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::{Registry, filter::Targets};

use crate::output::diagnose;

#[cfg(test)]
mod tests;

/// Shows warnings, and more if `verbose` isn't 0.
///
/// Only the crates of this project are shown. What the HTTP crates log has URLs and headers, and they
/// can contain credentials.
pub fn start(verbose: u8) {
    // It fails only if there is a subscriber already.
    let _ = tracing::subscriber::set_global_default(subscriber(verbose, diagnose));
}

fn subscriber(
    verbose: u8,
    show: impl Fn(&str, &str) + Send + Sync + 'static,
) -> impl Subscriber + Send + Sync {
    let level = match verbose {
        0 => LevelFilter::WARN,
        1 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    };
    let ours = Targets::new().with_target("apkhaul", level);
    Registry::default().with(ours).with(Lines(show))
}

/// Passes each event on as a label and a line.
struct Lines<F>(F);

impl<S: Subscriber, F: Fn(&str, &str) + 'static> Layer<S> for Lines<F> {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let label = match *event.metadata().level() {
            Level::ERROR => "error",
            Level::WARN => "warning",
            Level::INFO => "info",
            Level::DEBUG => "debug",
            Level::TRACE => "trace",
        };
        let mut line = Line::default();
        event.record(&mut line);
        (self.0)(label, &(line.message + &line.fields));
    }
}

#[derive(Default)]
struct Line {
    message: String,
    fields: String,
}

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        // Writing to a string can't fail.
        let _ = match field.name() {
            "message" => write!(self.message, "{value:?}"),
            name => write!(self.fields, " {name}={value:?}"),
        };
    }
}
