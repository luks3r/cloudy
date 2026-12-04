//! Archive manifest: JSONL, one entry per archived or deduplicated file.
//! Source of truth for what the archive holds (crypt hides remote hashes).
//! Local file is per archive id; each machine mirrors it to
//! `.cloudy/manifests/<writer-id>.jsonl` in the store (ADR-0006).

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const REMOTE_DIR: &str = ".cloudy/manifests";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub archived_at: u64,
    /// Display only; mirrors are keyed by writer id.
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

    /// Local manifest of one archive (id from the store's `.cloudy/archive-id`).
    pub fn local_file(state_dir: &Path, archive_id: &str) -> PathBuf {
        state_dir.join(format!("archive-{archive_id}.jsonl"))
    }

    pub fn read_local(path: &Path) -> Result<String> {
        match fs::read_to_string(path) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e).context("read local manifest"),
        }
    }

    /// Append + fsync before the local file is trashed. An unterminated tail
    /// (interrupted append) is closed first so the new entry stays parseable.
    pub fn append_local(path: &Path, e: &Entry) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)
            .context("open local manifest")?;
        let mut line = serde_json::to_string(e)? + "\n";
        if f.metadata()?.len() > 0 {
            let mut last = [0];
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert(0, '\n');
            }
        }
        f.write_all(line.as_bytes())?;
        f.sync_data().context("sync local manifest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(dest: &str, sha: &str) -> Entry {
        Entry {
            archived_at: 0,
            host: "h".into(),
            source: "/x".into(),
            dest: dest.into(),
            sha256: sha.into(),
            size: 1,
            dedup: false,
        }
    }

    #[test]
    fn append_repairs_unterminated_tail() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("m.jsonl");
        fs::write(&path, "{\"archived_at\":").unwrap();
        Manifest::append_local(&path, &entry("a/1", "s1")).unwrap();
        let m = Manifest::parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(m.dest_of("s1"), Some("a/1"));
    }

    #[test]
    fn first_entry_wins_and_bad_lines_skipped() {
        let line = |dest: &str, sha: &str| serde_json::to_string(&entry(dest, sha)).unwrap();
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
