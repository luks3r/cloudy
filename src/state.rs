//! Persistent state: run history + upload ledger (ADR-0005).
//! Single writer; atomic replace on save.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::remote::RcloneRemote;

const MAX_RUNS: usize = 500;
pub const DAY_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    /// Snapshot created, some files unreadable (restic exit 3).
    Partial,
    /// Provider refused uploads (e.g. Drive 750 GB/day).
    QuotaExhausted,
    /// Not started: local ledger says quota is spent.
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    #[default]
    Backup,
    Archive,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Run {
    #[serde(default)]
    pub job: Job,
    pub started: u64,
    pub finished: u64,
    /// rclone remote name.
    pub remote: String,
    pub outcome: Outcome,
    pub bytes_uploaded: u64,
    pub snapshot_id: Option<String>,
    pub message: Option<String>,
}

impl Run {
    pub fn skipped(job: Job, remote: &str, at: u64, message: String) -> Self {
        Self {
            job,
            started: at,
            finished: at,
            remote: remote.into(),
            outcome: Outcome::Skipped,
            bytes_uploaded: 0,
            snapshot_id: None,
            message: Some(message),
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct State {
    pub runs: Vec<Run>,
}

impl State {
    fn file(dir: &Path) -> PathBuf {
        dir.join("state.json")
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = Self::file(dir);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("corrupt state {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let path = Self::file(dir);
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, &path).with_context(|| format!("write {}", path.display()))
    }

    pub fn push(&mut self, run: Run) {
        self.runs.push(run);
        let excess = self.runs.len().saturating_sub(MAX_RUNS);
        self.runs.drain(..excess);
    }

    /// Bytes uploaded to `remote` by runs finished at or after `since`.
    pub fn uploaded_since(&self, remote: &str, since: u64) -> u64 {
        self.runs
            .iter()
            .filter(|r| r.remote == remote && r.finished >= since)
            .map(|r| r.bytes_uploaded)
            .sum()
    }

    /// `Some(reason)` when the provider's daily upload cap is spent (all jobs).
    pub fn quota_spent(&self, remote: &RcloneRemote, now: u64) -> Option<String> {
        let limit = remote.profile.limits().daily_upload_bytes?;
        let used = self.uploaded_since(remote.name, now.saturating_sub(DAY_SECS));
        (used >= limit)
            .then(|| format!("daily upload quota spent: {used}/{limit} bytes in last 24h"))
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(remote: &str, finished: u64, bytes: u64) -> Run {
        Run {
            job: Job::Backup,
            started: finished,
            finished,
            remote: remote.into(),
            outcome: Outcome::Success,
            bytes_uploaded: bytes,
            snapshot_id: None,
            message: None,
        }
    }

    #[test]
    fn ledger_counts_window_and_remote() {
        let mut s = State::default();
        s.push(run("gdrive", 100, 1));
        s.push(run("gdrive", 200, 2));
        s.push(run("proton", 200, 4));
        assert_eq!(s.uploaded_since("gdrive", 150), 2);
    }

    #[test]
    fn history_capped() {
        let mut s = State::default();
        (0..MAX_RUNS as u64 + 10).for_each(|i| s.push(run("r", i, 0)));
        assert_eq!(s.runs.len(), MAX_RUNS);
        assert_eq!(s.runs[0].finished, 10);
    }
}
