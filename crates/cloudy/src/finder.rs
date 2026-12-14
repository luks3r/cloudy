//! Tell the Finder extension (`macos/Cloudy`, ADR-0020) that the archive
//! changed, so new items show at once. Best effort: without the app, or if
//! it fails, Finder catches up on its next look.

use std::process::{Command, Stdio};

/// Where `macos/Cloudy/build.sh install` puts the host app.
const HOST: &str = "Applications/Cloudy.app/Contents/MacOS/Cloudy";

pub fn signal() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let app = std::path::Path::new(&home).join(HOST);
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
