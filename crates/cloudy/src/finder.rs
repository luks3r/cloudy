//! Tell the Finder extension (`macos/Cloudy`, ADR-0020) that the archive
//! changed, so new items show at once. Best effort: without the app, or if
//! it fails, Finder catches up on its next look.

use std::{
    io,
    path::PathBuf,
    process::{Command, Stdio},
};

use cloudy_core::ports::{Event, Progress};

/// Passes events on, and signals Finder when an item starts: the run has
/// just recorded it as uploading.
pub struct Signaling<'a, P>(pub &'a P);

impl<P: Progress> Progress for Signaling<'_, P> {
    fn event(&self, e: Event<'_>) {
        self.0.event(e);
        if let Event::Item { .. } = e {
            signal();
        }
    }
}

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

pub fn signal() {
    let Ok(home) = home() else {
        return;
    };
    let app = home.join(HOST);
    if !app.exists() {
        return;
    }
    let ok = Command::new(&app)
        .arg("signal")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("note: could not refresh Finder ({} signal)", app.display());
    }
}
