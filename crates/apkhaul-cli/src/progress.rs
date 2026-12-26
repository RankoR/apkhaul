//! The line at the bottom of the terminal that shows what is going on.

use std::sync::LazyLock;
use std::time::Duration;

use apkhaul_core::download;
use apkhaul_core::resolver::{Event, FileProgress};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::output::printable;

/// There is only one, because packages are downloaded one after another.
static BAR: LazyLock<ProgressBar> =
    LazyLock::new(|| ProgressBar::with_draw_target(None, ProgressDrawTarget::hidden()));

const WAITING: &str = "{spinner} {wide_msg}";

/// Writes something to the terminal without leaving parts of the bar in it.
pub fn without_bar<T>(write: impl FnOnce() -> T) -> T {
    BAR.suspend(write)
}

/// Shows the progress for one package, until it is dropped.
pub struct Progress {
    label: String,
}

impl Progress {
    /// Nothing is shown if stderr isn't a terminal.
    pub fn start(label: String) -> Self {
        // Before the target, because the first frame would have the style and text of an earlier use.
        BAR.set_style(style(WAITING));
        BAR.set_message(printable(&label));
        BAR.set_draw_target(ProgressDrawTarget::stderr());
        BAR.reset();
        Self { label }
    }

    pub fn show(&self, event: Event<'_>) {
        match event {
            Event::Source(source) => self.wait_for(source),
            Event::File(file) => self.show_file(&file),
        }
    }

    /// Shows that the answer of a store isn't there yet.
    pub fn wait_for(&self, source: &str) {
        BAR.set_style(style(WAITING));
        BAR.set_message(printable(&format!("{}: asking {source}", self.label)));
        BAR.enable_steady_tick(Duration::from_millis(100));
    }

    fn show_file(&self, file: &FileProgress<'_>) {
        let number = match file.count {
            1 => String::new(),
            count => format!(", file {} of {count}", file.number),
        };
        let message = format!("{} from {}{number}", self.label, file.source);
        BAR.set_message(printable(&message));
        self.show_download(file.progress);
    }

    /// Shows how far a download is.
    #[expect(
        clippy::unused_self,
        reason = "there is a bar only as long as this exists"
    )]
    pub fn show_download(&self, progress: download::Progress) {
        BAR.set_position(progress.downloaded);
        if let Some(total) = progress.total {
            BAR.set_length(total);
            BAR.set_style(style(
                "{spinner} {wide_msg} {bar:12} {bytes}/{total_bytes}, {bytes_per_sec}",
            ));
        } else {
            BAR.set_style(style("{spinner} {wide_msg} {bytes}, {bytes_per_sec}"));
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        BAR.finish_and_clear();
    }
}

fn style(template: &str) -> ProgressStyle {
    let default = ProgressStyle::default_bar();
    // Without a valid template, the default one is good enough.
    default
        .clone()
        .template(template)
        .unwrap_or(default)
        .progress_chars("=> ")
}
