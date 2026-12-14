//! Terminal output (ADR-0017): progress while a run works, colour for
//! results. On a terminal, one live line on stderr (indicatif), and each
//! finished step stays as a line with its duration. Elsewhere (launchd,
//! systemd, pipes) plain lines: every step, transfer progress at most once a
//! minute, so logs stay short.

use std::{
    io::{IsTerminal, Write},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use cloudy_core::{
    ports::{Event, Progress},
    types::ago,
};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::human_bytes;

/// Bytes (and files, for restic) moved so far by the running step.
pub struct Transfer {
    pub done: u64,
    pub total: u64,
    pub files: Option<(u64, u64)>,
    /// Seconds left, as the tool estimates it.
    pub eta: Option<u64>,
}

const LOG_EVERY: Duration = Duration::from_secs(60);

/// Cheap to clone; clones draw on the same line.
#[derive(Clone)]
pub struct Ui {
    bar: Option<ProgressBar>,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    /// What runs now and since when; printed with its duration when done.
    task: Option<(String, Instant)>,
    last_log: Option<Instant>,
}

impl Ui {
    /// Live bar when stderr is a terminal indicatif can draw on (not
    /// `TERM=dumb`), plain lines otherwise.
    pub fn new() -> Self {
        let live = std::io::stderr().is_terminal() && !ProgressDrawTarget::stderr().is_hidden();
        // Hidden until the first event, so nothing flashes before a step.
        let bar = live.then(|| ProgressBar::with_draw_target(None, ProgressDrawTarget::hidden()));
        Self {
            bar,
            shared: Arc::default(),
        }
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A live bar is drawn: tool output would tear it, so capture it.
    pub const fn is_live(&self) -> bool {
        self.bar.is_some()
    }

    /// A line that must not break the live bar (warnings, tool stderr).
    pub fn println(&self, line: &str) {
        match &self.bar {
            Some(bar) => bar.println(line),
            None => plain(line),
        }
    }

    fn start(&self, task: String) {
        let previous = self.shared().task.replace((task.clone(), Instant::now()));
        if let Some(bar) = &self.bar {
            if let Some((what, since)) = &previous {
                bar.println(done_line(what, *since));
            }
            bar.set_style(spinner());
            bar.set_length(0);
            bar.set_position(0);
            bar.reset_elapsed();
            bar.reset_eta();
            bar.set_message(task);
            if previous.is_none() {
                bar.set_draw_target(ProgressDrawTarget::stderr());
                bar.enable_steady_tick(Duration::from_millis(120));
            }
        } else {
            plain(&task);
        }
    }

    pub fn transfer(&self, t: &Transfer) {
        let files = t
            .files
            .map(|(done, total)| format!(", {done}/{total} files"))
            .unwrap_or_default();
        if let Some(bar) = &self.bar {
            if t.total == 0 {
                return;
            }
            if bar.length() == Some(0) {
                bar.set_style(transfer());
            }
            bar.set_length(t.total);
            bar.set_position(t.done.min(t.total));
            if let Some((task, _)) = &self.shared().task {
                bar.set_message(format!("{task}{files}"));
            }
            return;
        }
        let mut s = self.shared();
        if s.last_log.is_some_and(|t| t.elapsed() < LOG_EVERY) {
            return;
        }
        s.last_log = Some(Instant::now());
        let eta = t
            .eta
            .map(|e| format!(", {} left", ago(e)))
            .unwrap_or_default();
        plain(&format!(
            "  {}% {} of {}{files}{eta}",
            percent(t.done, t.total),
            human_bytes(t.done),
            human_bytes(t.total)
        ));
    }

    /// Ends the live line; the last step stays as a line.
    pub fn finish(&self) {
        let last = self.shared().task.take();
        if let Some(bar) = &self.bar {
            if let Some((what, since)) = last {
                bar.println(done_line(&what, since));
            }
            bar.finish_and_clear();
        }
    }
}

impl Progress for Ui {
    fn event(&self, e: Event<'_>) {
        self.start(match e {
            Event::Verified => return,
            Event::Step(s) => s.to_string(),
            Event::Item {
                verb,
                n,
                of,
                path,
                size,
            } => format!("[{n}/{of}] {verb} {} ({})", name(path), human_bytes(size)),
        });
    }
}

/// Best effort, like all reporting: an unwritable stderr (`2>/dev/full`)
/// must not stop the run, and `eprintln!` would panic there.
fn plain(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// Only drawn under the live bar, so stderr is a terminal.
fn done_line(what: &str, since: Instant) -> String {
    let text = format!("› {what} ({})", ago(since.elapsed().as_secs()));
    colour(&text, Tone::Dim, colour_allowed())
}

fn percent(done: u64, total: u64) -> u64 {
    (u128::from(done) * 100)
        .checked_div(u128::from(total))
        .map_or(0, |p| u64::try_from(p).unwrap_or(u64::MAX))
}

fn spinner() -> ProgressStyle {
    ProgressStyle::with_template("{spinner:.cyan} {msg} {elapsed:.dim}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner())
}

fn transfer() -> ProgressStyle {
    ProgressStyle::with_template(
        "{spinner:.cyan} {msg}\n  [{bar:30.cyan/blue}] {percent:>3}% {bytes}/{total_bytes} {bytes_per_sec} eta {eta}",
    )
    .unwrap_or_else(|_| ProgressStyle::default_bar())
    .progress_chars("=> ")
}

#[derive(Clone, Copy)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Dim,
}

fn colour_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none()
}

/// ANSI colour for stdout: only on a terminal, and not with `NO_COLOR`.
pub fn paint(text: &str, tone: Tone) -> String {
    colour(
        text,
        tone,
        std::io::stdout().is_terminal() && colour_allowed(),
    )
}

fn colour(text: &str, tone: Tone, on: bool) -> String {
    if !on {
        return text.into();
    }
    let code = match tone {
        Tone::Good => "32",
        Tone::Warn => "33",
        Tone::Bad => "31",
        Tone::Dim => "2",
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_zero_total() {
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(50, 200), 25);
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
    }
}
