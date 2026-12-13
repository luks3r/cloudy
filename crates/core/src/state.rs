//! Run history, upload ledger and provider refusals (ADR-0005). Stored by
//! `ports::StateStore`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{remote::Remote, types::DAY_SECS};

const MAX_RUNS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    /// Some files failed (archive) or were unreadable (restic exit 3).
    Partial,
    /// Provider refused uploads (e.g. Drive 750 GB/day).
    QuotaExhausted,
    /// Not started: the provider refused uploads recently, or the ledger
    /// says the cap is spent.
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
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
    pub fn skipped(job: Job, remote: &Remote, at: u64, message: String) -> Self {
        Self {
            job,
            started: at,
            finished: at,
            remote: remote.rclone_remote.clone(),
            outcome: Outcome::Skipped,
            bytes_uploaded: 0,
            snapshot_id: None,
            message: Some(message),
        }
    }
}

/// When backup upkeep last happened on this machine (unix seconds).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct BackupMarks {
    /// Last snapshot written (restic exit 0 or 3).
    pub last_success: Option<u64>,
    pub last_prune: Option<u64>,
    /// Last integrity check and restore test that passed.
    pub last_check: Option<u64>,
    /// Canary content in the latest snapshot; the restore test reads it back.
    pub canary: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct State {
    pub runs: Vec<Run>,
    /// When each rclone remote last refused uploads. The refused run
    /// uploaded nothing countable, so the ledger alone would not stop the
    /// next run from hitting the cap again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quota_hits: BTreeMap<String, u64>,
    #[serde(default)]
    pub backup: BackupMarks,
}

impl State {
    pub fn push(&mut self, run: Run) {
        self.runs.push(run);
        let excess = self.runs.len().saturating_sub(MAX_RUNS);
        self.runs.drain(..excess);
    }

    /// The latest run of `job`.
    pub fn last(&self, job: Job) -> Option<&Run> {
        self.runs.iter().rev().find(|r| r.job == job)
    }

    pub fn recent(&self, limit: usize) -> &[Run] {
        self.runs
            .get(self.runs.len().saturating_sub(limit)..)
            .unwrap_or_default()
    }

    /// Bytes this machine uploaded to `remote` in runs finished at or after
    /// `since`.
    pub fn uploaded_since(&self, remote: &str, since: u64) -> u64 {
        self.runs
            .iter()
            .filter(|r| r.remote == remote && r.finished >= since)
            .map(|r| r.bytes_uploaded)
            .sum()
    }

    pub fn record_quota_hit(&mut self, remote: &Remote, at: u64) {
        self.quota_hits.insert(remote.rclone_remote.clone(), at);
    }

    /// `Some(reason)` while uploads to `remote` should wait: it refused
    /// uploads in the last 24 h, or this machine's ledger reached the cap.
    /// The ledger cannot see other machines on the same account; the
    /// refusal record catches those.
    pub fn quota_check(&self, remote: &Remote, now: u64) -> Option<String> {
        let limit = remote.profile.daily_upload_bytes()?;
        let name = &remote.rclone_remote;
        if let Some(&at) = self.quota_hits.get(name)
            && now.saturating_sub(at) < DAY_SECS
        {
            return Some(format!(
                "{name} refused uploads {}h ago; waiting 24h",
                now.saturating_sub(at) / 3600
            ));
        }
        let used = self.uploaded_since(name, now.saturating_sub(DAY_SECS));
        (used >= limit)
            .then(|| format!("daily upload quota spent: {used}/{limit} bytes in last 24h"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Profile;

    fn remote(name: &str) -> Remote {
        Remote {
            key: name.into(),
            rclone_remote: name.into(),
            profile: Profile::Gdrive,
        }
    }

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
        assert_eq!(s.recent(2).len(), 2);
    }

    #[test]
    fn refusal_blocks_for_a_day() {
        let g = remote("gdrive");
        let mut s = State::default();
        assert!(s.quota_check(&g, 1000).is_none());
        s.record_quota_hit(&g, 1000);
        assert!(s.quota_check(&g, 1000 + DAY_SECS - 1).is_some());
        assert!(s.quota_check(&g, 1000 + DAY_SECS).is_none());
    }

    #[test]
    fn old_state_files_still_load() {
        let s: State = serde_json::from_str(r#"{"runs":[]}"#).unwrap();
        assert!(s.quota_hits.is_empty());
    }
}
