//! Desktop notifications, best effort: macOS `osascript`, Linux
//! `notify-send`. The core decides when (`backup::alert`); a missing tool or
//! no desktop session never fails a job.

use std::process::{Command, Stdio};

pub fn send(text: &str) {
    eprintln!("notify: {text}");
    let mut cmd = if cfg!(target_os = "macos") {
        // Text as an argument, not spliced into the script: no quoting bugs.
        let mut c = Command::new("/usr/bin/osascript");
        c.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"cloudy\"",
            "-e",
            "end run",
            text,
        ]);
        c
    } else {
        let mut c = Command::new("notify-send");
        c.args(["--app-name=cloudy", "cloudy", text]);
        c
    };
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
