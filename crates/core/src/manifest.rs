//! Archive manifest: JSONL, one entry per archived or deduplicated file,
//! the source of truth for what the archive holds (crypt hides remote
//! hashes). Each machine keeps a local journal per archive id and mirrors
//! it to `.cloudy/manifests/<writer-id>.jsonl` in the store (ADR-0006).

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

use crate::{
    ports::Uploading,
    types::{ArchivePath, Sha256},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub archived_at: u64,
    /// Display only; mirrors are keyed by writer id.
    pub host: String,
    /// Original local path.
    pub source: PathBuf,
    /// Path inside the archive holding the content.
    pub dest: ArchivePath,
    pub sha256: Sha256,
    pub size: u64,
    /// The local file duplicated content already at `dest`.
    #[serde(default)]
    pub dedup: bool,
    /// A whole folder; `sha256` is its tree hash (ADR-0015).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    /// The local file's own times (ADR-0022); older entries lack them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
}

impl Entry {
    /// Last change of the content; archive time for older entries.
    pub fn modified(&self) -> u64 {
        self.modified.unwrap_or(self.archived_at)
    }

    pub fn created(&self) -> u64 {
        self.created.unwrap_or_else(|| self.modified())
    }

    /// One JSONL line, newline included.
    pub fn to_line(&self) -> String {
        // Serializing this plain struct cannot fail.
        serde_json::to_string(self).map_or_else(|_| String::new(), |s| s + "\n")
    }
}

#[derive(Debug, Default, Clone)]
pub struct Manifest {
    entries: Vec<Entry>,
    by_sha: HashMap<Sha256, ArchivePath>,
    by_dest: HashMap<ArchivePath, Sha256>,
    malformed: usize,
    /// An item a running job uploads; its entry here is provisional.
    uploading: Option<ArchivePath>,
}

impl Manifest {
    /// Parse JSONL documents (local journal, each machine's mirror) one by
    /// one, so a document missing its final newline cannot merge into the
    /// next. Lines seen twice (journal + own mirror) count once; lines that
    /// do not parse are counted in `malformed`, not dropped silently.
    pub fn from_documents<'a>(docs: impl IntoIterator<Item = &'a str>) -> Self {
        let mut m = Self::default();
        let mut seen = HashSet::new();
        for line in docs.into_iter().flat_map(str::lines) {
            if line.trim().is_empty() || !seen.insert(line) {
                continue;
            }
            match serde_json::from_str(line) {
                Ok(e) => m.insert(e),
                Err(_) => m.malformed += 1,
            }
        }
        m
    }

    /// First entry for a hash or a path wins.
    pub fn insert(&mut self, e: Entry) {
        self.by_sha
            .entry(e.sha256)
            .or_insert_with(|| e.dest.clone());
        self.by_dest.entry(e.dest.clone()).or_insert(e.sha256);
        self.entries.push(e);
    }

    /// Show `u` as an item on its way up (ADR-0021), or, once verified, as
    /// archived (ADR-0023); never over a path already archived.
    pub fn mark_uploading(&mut self, u: &Uploading) {
        if self.by_dest.contains_key(&u.dest) {
            return;
        }
        self.insert(Entry {
            archived_at: u.since,
            host: String::new(),
            source: PathBuf::new(),
            dest: u.dest.clone(),
            sha256: u.verified.unwrap_or_else(|| Sha256::from_bytes([0; 32])),
            size: u.size,
            dedup: false,
            folder: u.folder,
            modified: Some(u.modified),
            created: u.created,
        });
        if u.verified.is_none() {
            self.uploading = Some(u.dest.clone());
        }
    }

    pub fn uploading(&self) -> Option<&ArchivePath> {
        self.uploading.as_ref()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn malformed(&self) -> usize {
        self.malformed
    }

    /// Where this content already lives in the archive.
    pub fn dest_of(&self, sha256: &Sha256) -> Option<&ArchivePath> {
        self.by_sha.get(sha256)
    }

    /// Content hash stored at `dest`.
    pub fn sha_at(&self, dest: &ArchivePath) -> Option<&Sha256> {
        self.by_dest.get(dest)
    }

    /// `dest` holds content, or lies inside an archived folder or under a
    /// folder of the layout.
    pub fn occupies(&self, dest: &ArchivePath) -> bool {
        if self.by_dest.contains_key(dest) {
            return true;
        }
        let dir = format!("{}/", dest.as_str());
        self.by_dest.keys().any(|d| {
            let d = d.as_str();
            d.starts_with(&dir) || dest.as_str().starts_with(&format!("{d}/"))
        })
    }

    /// The first entry that put content at `dest`.
    pub fn entry_at(&self, dest: &ArchivePath) -> Option<&Entry> {
        let sha = self.by_dest.get(dest)?;
        self.entries
            .iter()
            .find(|e| &e.dest == dest && &e.sha256 == sha)
    }

    /// Entries whose source name or archive path contains `query`
    /// (case-insensitive).
    pub fn find(&self, query: &str) -> Vec<&Entry> {
        let q = query.to_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                e.dest.as_str().to_lowercase().contains(&q)
                    || e.source.to_string_lossy().to_lowercase().contains(&q)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(c: char) -> Sha256 {
        c.to_string().repeat(64).parse().unwrap()
    }

    fn entry(dest: &str, s: Sha256) -> Entry {
        Entry {
            archived_at: 0,
            host: "h".into(),
            source: "/x".into(),
            dest: dest.parse().unwrap(),
            sha256: s,
            size: 1,
            dedup: false,
            folder: false,
            modified: None,
            created: None,
        }
    }

    #[test]
    fn first_entry_wins_and_bad_lines_counted() {
        let text = format!(
            "{}not json\n{}{}",
            entry("a/1", sha('a')).to_line(),
            entry("a/2", sha('a')).to_line(),
            entry("a/1", sha('a')).to_line(),
        );
        let m = Manifest::from_documents([text.as_str()]);
        assert_eq!(m.entries().len(), 2);
        assert_eq!(m.malformed(), 1);
        assert_eq!(m.dest_of(&sha('a')).map(ArchivePath::as_str), Some("a/1"));
        assert_eq!(m.sha_at(&"a/2".parse().unwrap()), Some(&sha('a')));
    }

    #[test]
    fn unterminated_document_does_not_eat_the_next() {
        let one = entry("a/1", sha('a')).to_line();
        let two = entry("b/1", sha('b')).to_line();
        let cut = one.trim_end(); // mirror uploaded without its final newline
        let m = Manifest::from_documents([cut, two.as_str()]);
        assert_eq!(m.entries().len(), 2);
        assert_eq!(m.malformed(), 0);
    }
}
