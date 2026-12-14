//! Tell the Finder extension (`macos/Cloudy`, ADR-0020) that the archive
//! changed, so new items show at once. Best effort: without the app, or if
//! it fails, Finder catches up on its next look.

use std::{
    io,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use cloudy_core::ports::{Event, Progress};

/// Passes events on and signals Finder: when an item starts (the run has
/// just recorded it as uploading), and when it verified, then waits until
/// Finder shows it archived, so its link opens at once (ADR-0023).
pub struct Signaling<'a, P>(pub &'a P);

impl<P: Progress> Progress for Signaling<'_, P> {
    fn event(&self, e: Event<'_>) {
        self.0.event(e);
        match e {
            Event::Item { .. } => signal(&[]),
            Event::Verified => signal(&["--wait"]),
            Event::Step(_) => {}
        }
    }
}

/// Longest wait for Finder before the local item is replaced anyway.
const SETTLE: Duration = Duration::from_secs(30);

/// Where `macos/Cloudy/build.sh install` puts the host app.
const HOST: &str = "Applications/Cloudy.app/Contents/MacOS/Cloudy";
/// Where macOS shows the app's "Archive" domain.
const DOMAIN: &str = "Library/CloudStorage/Cloudy-Archive";

fn home() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME not set"))
}

/// The archive root as Finder shows it (`archive.links` point here).
pub fn domain_root() -> io::Result<PathBuf> {
    Ok(home()?.join(DOMAIN))
}

/// `Cloudy signal [--wait]`; `--wait` returns once Finder has caught up,
/// or after `SETTLE`.
pub fn signal(args: &[&str]) {
    let Ok(home) = home() else {
        return;
    };
    let app = home.join(HOST);
    if !app.exists() {
        return;
    }
    if !run_for(Command::new(&app).arg("signal").args(args), SETTLE) {
        eprintln!("note: could not refresh Finder ({} signal)", app.display());
    }
}

fn run_for(cmd: &mut Command, limit: Duration) -> bool {
    let Ok(mut child) = cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < limit => thread::sleep(Duration::from_millis(50)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}
