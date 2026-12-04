//! Archive manifest: JSONL, one entry per archived or deduplicated file.
//! Source of truth for what the archive holds (crypt hides remote hashes).
//! Each host appends locally and mirrors its file to
//! `.cloudy/manifests/<host>.jsonl` in the store (ADR-0006).

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const REMOTE_DIR: &str = ".cloudy/manifests";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub archived_at: u64,
    pub host: String,
    /// Original local path.
    pub source: PathBuf,
    /// Path inside the archive holding the content.
    pub dest: String,
    pub sha256: String,
    pub size: u64,
    /// Local file was a duplicate of content already at `dest`.
    #[serde(default)]
    pub dedup: bool,
}

#[derive(Debug, Default)]
pub struct Manifest {
    pub entries: Vec<Entry>,
    by_sha: HashMap<String, String>,
    by_dest: HashMap<String, String>,
}

impl Manifest {
    /// Parse JSONL; malformed and exact duplicate lines (local file + its
    /// remote mirror) are skipped.
    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        let mut seen = HashSet::new();
        text.lines()
            .filter(|l| seen.insert(*l))
            .filter_map(|l| serde_json::from_str(l).ok())
            .for_each(|e| m.insert(e));
        m
    }

    pub fn insert(&mut self, e: Entry) {
        self.by_sha
            .entry(e.sha256.clone())
            .or_insert_with(|| e.dest.clone());
        self.by_dest
            .entry(e.dest.clone())
            .or_insert_with(|| e.sha256.clone());
        self.entries.push(e);
    }

    /// Where this content already lives in the archive.
    pub fn dest_of(&self, sha256: &str) -> Option<&str> {
        self.by_sha.get(sha256).map(String::as_str)
    }

    /// Content hash stored at `dest`.
    pub fn sha_at(&self, dest: &str) -> Option<&str> {
        self.by_dest.get(dest).map(String::as_str)
    }

    pub fn local_file(state_dir: &Path) -> PathBuf {
        state_dir.join("archive-manifest.jsonl")
    }

    pub fn read_local(state_dir: &Path) -> Result<String> {
        match fs::read_to_string(Self::local_file(state_dir)) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e).context("read local manifest"),
        }
    }

    /// Append + fsync before the local file is trashed.
    pub fn append_local(state_dir: &Path, e: &Entry) -> Result<()> {
        fs::create_dir_all(state_dir)?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(Self::local_file(state_dir))
            .context("open local manifest")?;
        writeln!(f, "{}", serde_json::to_string(e)?)?;
        f.sync_data().context("sync local manifest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_entry_wins_and_bad_lines_skipped() {
        let line = |dest: &str, sha: &str| {
            serde_json::to_string(&Entry {
                archived_at: 0,
                host: "h".into(),
                source: "/x".into(),
                dest: dest.into(),
                sha256: sha.into(),
                size: 1,
                dedup: false,
            })
            .unwrap()
        };
        let text = format!(
            "{}\nnot json\n{}\n{}\n",
            line("a/1", "s1"),
            line("a/2", "s1"),
            line("a/1", "s1")
        );
        let m = Manifest::parse(&text);
        assert_eq!(m.entries.len(), 2);
        assert_eq!(m.dest_of("s1"), Some("a/1"));
        assert_eq!(m.sha_at("a/2"), Some("s1"));
    }
}
