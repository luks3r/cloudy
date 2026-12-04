//! Backup via restic over rclone (ADR-0002). Builds the restic command,
//! streams stderr, parses the JSON summary, classifies the outcome.

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    thread,
};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::{
    config::Config,
    state::{self, DAY_SECS, Outcome, Run, State},
};

/// restic exit code: snapshot written but some source files were unreadable.
const RESTIC_PARTIAL: i32 = 3;
/// restic exit code: repository does not exist.
const RESTIC_NO_REPO: i32 = 10;
const STDERR_TAIL: usize = 20;

/// restic invocation preconfigured with repo, rclone args and password.
fn restic(cfg: &Config) -> Command {
    let remote = cfg.backup_remote();
    let mut cmd = Command::new("restic");
    cmd.arg("--repo")
        .arg(remote.restic_repo(&cfg.backup.repo_path))
        .arg("--option")
        .arg(format!("rclone.args={}", remote.restic_rclone_args()))
        .arg("--password-command")
        .arg(&cfg.backup.password_command);
    cmd
}

pub fn init(cfg: &Config) -> Result<()> {
    let status = restic(cfg).arg("init").status().context("spawn restic")?;
    anyhow::ensure!(status.success(), "restic init failed: {status}");
    Ok(())
}

#[derive(Deserialize)]
struct Message {
    message_type: String,
    snapshot_id: Option<String>,
    data_added_packed: Option<u64>,
}

pub fn run(cfg: &Config, dry_run: bool) -> Result<Run> {
    let remote = cfg.backup_remote();
    let state_dir = crate::paths::state_dir();
    let mut st = State::load(&state_dir)?;
    let started = state::now();

    if let Some(limit) = remote.profile.limits().daily_upload_bytes {
        let used = st.uploaded_since(remote.name, started.saturating_sub(DAY_SECS));
        if used >= limit {
            let run = Run {
                started,
                finished: started,
                remote: remote.name.into(),
                outcome: Outcome::Skipped,
                bytes_uploaded: 0,
                snapshot_id: None,
                message: Some(format!(
                    "daily upload quota spent: {used}/{limit} bytes in last 24h"
                )),
            };
            return record(&mut st, run, dry_run);
        }
    }

    let mut cmd = restic(cfg);
    cmd.arg("backup")
        .arg("--json")
        .arg("--exclude-caches")
        .arg("--pack-size")
        .arg(cfg.backup.pack_size_mib.to_string());
    for e in &cfg.backup.excludes {
        cmd.arg("--exclude").arg(e);
    }
    for t in &cfg.backup.tags {
        cmd.arg("--tag").arg(t);
    }
    if dry_run {
        cmd.arg("--dry-run");
    }
    cmd.args(&cfg.backup.paths);

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawn restic (is it on PATH?)")?;

    // Echo stderr live, keep a tail for the run record.
    let stderr = child.stderr.take().expect("piped");
    let err_reader = thread::spawn(move || {
        let mut tail = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("{line}");
            tail.push(line);
            if tail.len() > STDERR_TAIL {
                tail.remove(0);
            }
        }
        tail
    });

    let mut snapshot_id = None;
    let mut bytes = 0;
    let stdout = child.stdout.take().expect("piped");
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Ok(m) = serde_json::from_str::<Message>(&line)
            && m.message_type == "summary"
        {
            snapshot_id = m.snapshot_id;
            bytes = m.data_added_packed.unwrap_or(0);
        }
    }

    let status = child.wait().context("wait restic")?;
    let tail = err_reader.join().unwrap_or_default();
    let tail_text = tail.join("\n");

    let outcome = match status.code() {
        Some(0) => Outcome::Success,
        Some(RESTIC_PARTIAL) => Outcome::Partial,
        _ if is_upload_limit(&tail_text) => Outcome::QuotaExhausted,
        _ => Outcome::Failed,
    };
    let message = match (outcome, status.code()) {
        (Outcome::Success, _) => None,
        (_, Some(RESTIC_NO_REPO)) => Some("repository missing; run `cloudy init`".into()),
        _ => Some(format!(
            "restic {status}: {}",
            tail.last().map_or("", String::as_str)
        )),
    };

    let run = Run {
        started,
        finished: state::now(),
        remote: remote.name.into(),
        outcome,
        bytes_uploaded: if dry_run { 0 } else { bytes },
        snapshot_id,
        message,
    };
    record(&mut st, run, dry_run)
}

fn record(st: &mut State, run: Run, dry_run: bool) -> Result<Run> {
    if !dry_run {
        st.push(run.clone());
        st.save(&crate::paths::state_dir())?;
    }
    Ok(run)
}

/// Heuristic: rclone surfaces Drive's daily cap as a 403 rate-limit error
/// mentioning upload limits.
fn is_upload_limit(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("upload limit") || s.contains("uploadlimitexceeded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_drive_upload_limit() {
        assert!(is_upload_limit(
            "Fatal error: googleapi: Error 403: User rate limit exceeded, Upload limit reached"
        ));
        assert!(!is_upload_limit("connection reset by peer"));
    }

    #[test]
    fn restic_command_shape() {
        let cfg = Config::parse(include_str!("../examples/config.toml")).unwrap();
        let cmd = restic(&cfg);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[1], "rclone:gdrive:restic");
        assert!(args[3].starts_with("rclone.args=serve restic --stdio"));
    }
}
