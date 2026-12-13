//! `cloudy doctor`: read-only checks of everything a scheduled run needs,
//! one line each. Changes nothing (the archive is never created here).

use std::process::{Command, Stdio};

use cloudy_core::{
    config::{Config, Encryption},
    ports::{ArchiveStore, Probe, Snapshots},
    state::{Job, Outcome, State},
};

use crate::{
    rclone::{self, RcloneStore},
    restic::Restic,
    ui::{Tone, paint},
};

/// Prints the checks; `true` when all passed.
pub fn run(cfg: &Config, restic: Option<&Restic>, st: &State) -> bool {
    let mut all = true;
    let mut report = |ok: bool, what: &str, detail: String| {
        all &= ok;
        let mark = if ok {
            paint("ok  ", Tone::Good)
        } else {
            paint("FAIL", Tone::Bad)
        };
        println!("{mark} {what}: {detail}");
    };

    for tool in ["restic", "rclone", "fzf"] {
        let v = Command::new(tool)
            .arg(if tool == "fzf" {
                "--version"
            } else {
                "version"
            })
            .stderr(Stdio::null())
            .output();
        match v {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout);
                report(true, tool, text.lines().next().unwrap_or("").into());
            }
            Ok(_) | Err(_) => report(false, tool, "not on PATH".into()),
        }
    }

    let listed = Command::new("rclone").arg("listremotes").output();
    let remotes = listed.map_or_else(
        |_| String::new(),
        |o| String::from_utf8_lossy(&o.stdout).into_owned(),
    );
    for r in cfg.remotes() {
        let name = &r.rclone_remote;
        let ok = name.starts_with(':') || remotes.lines().any(|l| l == format!("{name}:"));
        report(
            ok,
            &format!("remote {name}"),
            if ok {
                "configured".into()
            } else {
                "missing: run `cloudy setup`".into()
            },
        );
    }

    if let (Some(b), Some(r)) = (&cfg.backup, restic) {
        let pw = rclone::password(&b.password_command);
        report(
            pw.is_ok(),
            "backup password",
            pw.map_or_else(|e| format!("{e:#}"), |_| "available".into()),
        );
        let (ok, detail) = match r.probe() {
            Probe::Ready => (true, "reachable, password matches".into()),
            Probe::NoRepository => (false, "missing: run `cloudy setup` or `cloudy init`".into()),
            Probe::WrongPassword => (false, "password does not open it".into()),
            Probe::PasswordUnavailable(e) | Probe::Unreachable(e) => (false, e),
        };
        report(ok, "backup repository", detail);
        let (ok, line) = cloudy_core::backup::health(b, st, crate::state_file::now());
        report(ok, "backup health", line);
        if cfg!(target_os = "macos")
            && st
                .last(Job::Backup)
                .is_some_and(|r| r.outcome == Outcome::Partial)
        {
            println!(
                "note last backup skipped unreadable files: protected folders need Full Disk Access for CloudyRunner.app"
            );
        }
    }

    if let Some(a) = &cfg.archive {
        if let Encryption::Crypt {
            password_command,
            salt_command,
        } = &a.encryption
        {
            for (what, c) in [
                ("archive password", Some(password_command)),
                ("archive salt", salt_command.as_ref()),
            ] {
                if let Some(c) = c {
                    let pw = rclone::password(c);
                    report(
                        pw.is_ok(),
                        what,
                        pw.map_or_else(|e| format!("{e:#}"), |_| "available".into()),
                    );
                }
            }
        }
        let (ok, detail) = match RcloneStore::open(a)
            .map_err(|e| format!("{e:#}"))
            .and_then(|s| s.identify(false).map_err(|e| e.to_string()))
        {
            Ok(Some(id)) => (true, format!("{id}, key matches")),
            Ok(None) => (true, "empty; the first archive run creates it".into()),
            Err(e) => (false, e),
        };
        report(ok, "archive", detail);
        for src in a.sources.iter() {
            let ok = std::fs::read_dir(src).is_ok();
            report(
                ok,
                &format!("source {}", src.display()),
                if ok {
                    "readable".into()
                } else {
                    "not readable (macOS: grant CloudyRunner.app access)".into()
                },
            );
        }
        if let Some(m) = &a.mount {
            let needle = format!(" on {} ", m.point.display());
            let mounted = Command::new("mount")
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&needle));
            report(
                mounted,
                &format!("mount {}", m.point.display()),
                if mounted {
                    "mounted".into()
                } else {
                    "not mounted (cloudy-mount service)".into()
                },
            );
        }
    }
    all
}
