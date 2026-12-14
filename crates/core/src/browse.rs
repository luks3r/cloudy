//! The archive as a read-only folder tree: what the macOS File Provider
//! extension shows (ADR-0018, ADR-0020). Folders above archived items come
//! from manifest paths, so browsing them needs no network; inside an
//! archived folder (ADR-0015) the store lists them.
//!
//! An item's id is its archive path; `""` is the root.

use std::io;

use serde::Serialize;

use crate::{
    error::Error,
    manifest::{Entry, Manifest},
    ports::{ArchiveStore, Listed},
    types::ArchivePath,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    pub id: String,
    pub parent: String,
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// Unix seconds: the file's own mtime for manifest entries (archive
    /// time for older ones; ADR-0022), newest inside for the folders above
    /// them, remote mtime inside archived folders.
    pub modified: u64,
    /// Birth time where known, else `modified`.
    pub created: u64,
    /// Changes when the content does: the manifest hash, or size and mtime
    /// inside archived folders; empty for folders.
    pub version: String,
    /// On its way up (ADR-0021): not readable yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub uploading: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum BrowseError {
    #[error("no such item: {0}")]
    NotFound(String),
    #[error("not a file: {0}")]
    NotAFile(String),
    #[error("not a folder: {0}")]
    NotAFolder(String),
    #[error(transparent)]
    Core(#[from] Error),
}

impl From<crate::ports::StoreError> for BrowseError {
    fn from(e: crate::ports::StoreError) -> Self {
        Self::Core(e.into())
    }
}

/// Changes whenever the tree may have: the archive only grows, so the
/// number of archived paths and the newest archive time cover it.
pub fn anchor(m: &Manifest) -> String {
    let newest = m.entries().iter().map(|e| e.archived_at).max();
    let up = m.uploading().map_or(String::new(), |d| format!("-up:{d}"));
    format!("{}-{}{up}", primaries(m).count(), newest.unwrap_or(0))
}

/// Where an id sits in the tree.
enum Place<'a> {
    /// The root or a folder made of manifest path segments.
    Dir,
    Entry(&'a Entry),
    /// Below an archived folder.
    Inside,
}

/// Entries that first put content at their path; dedups and repeats are
/// left out.
fn primaries(m: &Manifest) -> impl Iterator<Item = &Entry> {
    m.entries()
        .iter()
        .filter(move |e| m.entry_at(&e.dest).is_some_and(|f| std::ptr::eq(f, *e)))
}

/// `rest` of `path` below folder `dir` (`""` = root), if it is below it.
fn below<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return Some(path);
    }
    path.strip_prefix(dir)?.strip_prefix('/')
}

fn locate<'a>(m: &'a Manifest, id: &str) -> Option<Place<'a>> {
    if id.is_empty() {
        return Some(Place::Dir);
    }
    let path: ArchivePath = id.parse().ok()?;
    if let Some(e) = m.entry_at(&path) {
        return Some(Place::Entry(e));
    }
    for e in primaries(m) {
        if below(e.dest.as_str(), id).is_some() {
            return Some(Place::Dir);
        }
        if e.folder && below(id, e.dest.as_str()).is_some() {
            return Some(Place::Inside);
        }
    }
    None
}

fn parent_of(id: &str) -> &str {
    id.rsplit_once('/').map_or("", |(p, _)| p)
}

fn name_of(id: &str) -> &str {
    id.rsplit_once('/').map_or(id, |(_, n)| n)
}

fn dir_node(m: &Manifest, id: &str) -> Node {
    let modified = primaries(m)
        .filter(|e| below(e.dest.as_str(), id).is_some())
        .map(Entry::modified)
        .max()
        .unwrap_or(0);
    Node {
        id: id.to_owned(),
        parent: parent_of(id).to_owned(),
        name: name_of(id).to_owned(),
        folder: true,
        size: 0,
        modified,
        created: modified,
        version: String::new(),
        uploading: false,
    }
}

fn entry_node(m: &Manifest, e: &Entry) -> Node {
    let id = e.dest.as_str();
    let uploading = m.uploading() == Some(&e.dest);
    Node {
        id: id.to_owned(),
        parent: parent_of(id).to_owned(),
        name: name_of(id).to_owned(),
        folder: e.folder,
        size: e.size,
        modified: e.modified(),
        created: e.created(),
        version: if uploading {
            "uploading".into()
        } else if e.folder {
            String::new()
        } else {
            e.sha256.to_string()
        },
        uploading,
    }
}

fn listed_node(parent: &str, l: &Listed) -> Node {
    Node {
        id: format!("{parent}/{}", l.name),
        parent: parent.to_owned(),
        name: l.name.clone(),
        folder: l.folder,
        size: l.size,
        modified: l.modified,
        created: l.modified,
        version: if l.folder {
            String::new()
        } else {
            format!("{}-{}", l.size, l.modified)
        },
        uploading: false,
    }
}

fn path(id: &str) -> Result<ArchivePath, BrowseError> {
    id.parse().map_err(|_| BrowseError::NotFound(id.to_owned()))
}

pub fn item<S: ArchiveStore>(store: &S, m: &Manifest, id: &str) -> Result<Node, BrowseError> {
    match locate(m, id).ok_or_else(|| BrowseError::NotFound(id.to_owned()))? {
        Place::Dir => Ok(dir_node(m, id)),
        Place::Entry(e) => Ok(entry_node(m, e)),
        Place::Inside => {
            let parent = parent_of(id);
            store
                .list(&path(parent)?)?
                .iter()
                .find(|l| l.name == name_of(id))
                .map(|l| listed_node(parent, l))
                .ok_or_else(|| BrowseError::NotFound(id.to_owned()))
        }
    }
}

/// The items directly inside folder `id`, sorted by name.
pub fn children<S: ArchiveStore>(
    store: &S,
    m: &Manifest,
    id: &str,
) -> Result<Vec<Node>, BrowseError> {
    let mut nodes = match locate(m, id).ok_or_else(|| BrowseError::NotFound(id.to_owned()))? {
        Place::Entry(e) if !e.folder => return Err(BrowseError::NotAFolder(id.to_owned())),
        Place::Entry(e) if m.uploading() == Some(&e.dest) => Vec::new(),
        Place::Entry(_) | Place::Inside => store
            .list(&path(id)?)?
            .iter()
            .map(|l| listed_node(id, l))
            .collect(),
        Place::Dir => {
            let mut nodes: Vec<Node> = Vec::new();
            for e in primaries(m) {
                let Some(rest) = below(e.dest.as_str(), id) else {
                    continue;
                };
                match rest.split_once('/') {
                    None => nodes.push(entry_node(m, e)),
                    Some((dir, _)) => {
                        let sub = if id.is_empty() {
                            dir.to_owned()
                        } else {
                            format!("{id}/{dir}")
                        };
                        if !nodes.iter().any(|n| n.id == sub) {
                            nodes.push(dir_node(m, &sub));
                        }
                    }
                }
            }
            nodes
        }
    };
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(nodes)
}

/// Every item the manifest knows: archived items and the folders above
/// them, not what is inside archived folders (that needs the store, and an
/// archived folder never changes). The Finder working set (ADR-0020).
pub fn all(m: &Manifest) -> Vec<Node> {
    let mut dirs = std::collections::BTreeSet::new();
    let mut nodes = Vec::new();
    for e in primaries(m) {
        let id = e.dest.as_str();
        let mut at = 0;
        while let Some(i) = id.get(at..).and_then(|rest| rest.find('/')) {
            dirs.insert(id.get(..at + i).unwrap_or_default());
            at += i + 1;
        }
        nodes.push(entry_node(m, e));
    }
    nodes.extend(dirs.into_iter().map(|d| dir_node(m, d)));
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    nodes
}

/// Write file `id` into `out` and return its node. A top-level archived
/// file must match its manifest hash; a file inside an archived folder has
/// no hash of its own in the manifest (crypt authenticates its content).
pub fn fetch<S: ArchiveStore>(
    store: &S,
    m: &Manifest,
    id: &str,
    out: &mut dyn io::Write,
) -> Result<Node, BrowseError> {
    let node = item(store, m, id)?;
    if node.folder {
        return Err(BrowseError::NotAFile(id.to_owned()));
    }
    if node.uploading {
        return Err(Error::Other(format!("{id} is still uploading")).into());
    }
    let got = store.read(&path(id)?, out)?;
    if let Some(Place::Entry(e)) = locate(m, id)
        && got != e.sha256
    {
        return Err(Error::Other(format!("{id} does not match its manifest hash")).into());
    }
    Ok(node)
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::Path};

    use super::*;
    use crate::{
        ports::{Comparison, StoreError},
        types::{ArchiveId, Sha256, WriterId},
    };

    fn sha(body: &[u8]) -> Sha256 {
        let mut b = [0u8; 32];
        for (o, c) in b.iter_mut().zip(body) {
            *o = *c;
        }
        Sha256::from_bytes(b)
    }

    fn entry(dest: &str, at: u64, folder: bool, body: &[u8]) -> Entry {
        Entry {
            archived_at: at,
            host: "h".into(),
            source: "/x".into(),
            dest: dest.parse().unwrap(),
            sha256: sha(body),
            size: u64::try_from(body.len()).unwrap(),
            dedup: false,
            folder,
            modified: None,
            created: None,
        }
    }

    /// Objects by path; folders implied by paths below them.
    struct Store(BTreeMap<&'static str, &'static [u8]>);

    impl ArchiveStore for Store {
        fn identify(&self, _: bool) -> Result<Option<ArchiveId>, StoreError> {
            Ok(None)
        }
        fn upload(&self, _: &Path, _: &ArchivePath) -> Result<(), StoreError> {
            Ok(())
        }
        fn compare(&self, _: &Path, _: &ArchivePath) -> Result<Comparison, StoreError> {
            Ok(Comparison::Missing)
        }
        fn download(&self, _: &ArchivePath, _: &Path, _: bool) -> Result<(), StoreError> {
            Ok(())
        }
        fn list(&self, dir: &ArchivePath) -> Result<Vec<Listed>, StoreError> {
            let mut out: Vec<Listed> = Vec::new();
            for (p, body) in &self.0 {
                let Some(rest) = below(p, dir.as_str()) else {
                    continue;
                };
                let (name, folder) = rest
                    .split_once('/')
                    .map_or((rest, false), |(d, _)| (d, true));
                if !out.iter().any(|l| l.name == name) {
                    out.push(Listed {
                        name: name.into(),
                        folder,
                        size: if folder { 0 } else { body.len() as u64 },
                        modified: 7,
                    });
                }
            }
            Ok(out)
        }
        fn read(&self, path: &ArchivePath, out: &mut dyn io::Write) -> Result<Sha256, StoreError> {
            let body = self
                .0
                .get(path.as_str())
                .ok_or_else(|| StoreError::Failed("missing".into()))?;
            out.write_all(body)
                .map_err(|e| StoreError::Failed(e.to_string()))?;
            Ok(sha(body))
        }
        fn mirrors(&self) -> Result<Vec<String>, StoreError> {
            Ok(Vec::new())
        }
        fn put_mirror(&self, _: &WriterId, _: &str) -> Result<(), StoreError> {
            Ok(())
        }
    }

    fn fixture() -> (Store, Manifest) {
        let mut m = Manifest::default();
        m.insert(entry("Documents/2026-01/a.pdf", 10, false, b"pdf"));
        m.insert(entry("Documents/2026-02/b.txt", 20, false, b"bb"));
        // Dedup of a.pdf: same content, listed once.
        let mut dup = entry("Documents/2026-01/a.pdf", 30, false, b"pdf");
        dup.dedup = true;
        m.insert(dup);
        m.insert(entry("Folders/2026-01/proj", 15, true, b"tree"));
        let store = Store(BTreeMap::from([
            ("Documents/2026-01/a.pdf", &b"pdf"[..]),
            ("Documents/2026-02/b.txt", &b"bb"[..]),
            ("Folders/2026-01/proj/README", &b"hi"[..]),
            ("Folders/2026-01/proj/sub/n.txt", &b"n"[..]),
        ]));
        (store, m)
    }

    fn ids(nodes: &[Node]) -> Vec<&str> {
        nodes.iter().map(|n| n.id.as_str()).collect()
    }

    #[test]
    fn folders_come_from_manifest_paths() {
        let (s, m) = fixture();
        assert_eq!(
            ids(&children(&s, &m, "").unwrap()),
            ["Documents", "Folders"]
        );
        let docs = children(&s, &m, "Documents").unwrap();
        assert_eq!(ids(&docs), ["Documents/2026-01", "Documents/2026-02"]);
        assert_eq!(docs[0].modified, 10);
        let jan = children(&s, &m, "Documents/2026-01").unwrap();
        assert_eq!(jan.len(), 1);
        assert_eq!(jan[0].parent, "Documents/2026-01");
        assert_eq!(jan[0].version, sha(b"pdf").to_string());
        assert_eq!(item(&s, &m, "Documents").unwrap().modified, 20);
    }

    #[test]
    fn archived_folder_is_listed_by_the_store() {
        let (s, m) = fixture();
        let proj = children(&s, &m, "Folders/2026-01/proj").unwrap();
        assert_eq!(
            ids(&proj),
            ["Folders/2026-01/proj/README", "Folders/2026-01/proj/sub"]
        );
        assert!(proj[1].folder);
        let sub = children(&s, &m, "Folders/2026-01/proj/sub").unwrap();
        assert_eq!(ids(&sub), ["Folders/2026-01/proj/sub/n.txt"]);
        let n = item(&s, &m, "Folders/2026-01/proj/sub/n.txt").unwrap();
        assert_eq!((n.size, n.version.as_str()), (1, "1-7"));
    }

    #[test]
    fn unknown_and_wrong_kind() {
        let (s, m) = fixture();
        for id in ["Nope", "Documents/2026-01/zz", "/abs", "Documents/../x"] {
            assert!(
                matches!(item(&s, &m, id), Err(BrowseError::NotFound(_))),
                "{id}"
            );
        }
        assert!(matches!(
            children(&s, &m, "Documents/2026-01/a.pdf"),
            Err(BrowseError::NotAFolder(_))
        ));
        let mut out = Vec::new();
        assert!(matches!(
            fetch(&s, &m, "Documents", &mut out),
            Err(BrowseError::NotAFile(_))
        ));
    }

    #[test]
    fn fetch_checks_manifest_hash() {
        let (mut s, m) = fixture();
        let mut out = Vec::new();
        fetch(&s, &m, "Documents/2026-01/a.pdf", &mut out).unwrap();
        assert_eq!(out, b"pdf");
        let mut out = Vec::new();
        fetch(&s, &m, "Folders/2026-01/proj/sub/n.txt", &mut out).unwrap();
        assert_eq!(out, b"n");
        s.0.insert("Documents/2026-02/b.txt", b"changed");
        assert!(fetch(&s, &m, "Documents/2026-02/b.txt", &mut Vec::new()).is_err());
    }

    #[test]
    fn all_lists_manifest_items_and_their_folders() {
        let (_, m) = fixture();
        assert_eq!(
            ids(&all(&m)),
            [
                "Documents",
                "Documents/2026-01",
                "Documents/2026-01/a.pdf",
                "Documents/2026-02",
                "Documents/2026-02/b.txt",
                "Folders",
                "Folders/2026-01",
                "Folders/2026-01/proj",
            ]
        );
    }

    #[test]
    fn uploading_item_shows_but_is_not_readable() {
        let (s, mut m) = fixture();
        let before = anchor(&m);
        m.mark_uploading(&crate::ports::Uploading {
            dest: "Documents/2026-03/new.bin".parse().unwrap(),
            size: 9,
            folder: false,
            since: 50,
            modified: 40,
            created: None,
            verified: None,
        });
        let n = item(&s, &m, "Documents/2026-03/new.bin").unwrap();
        assert!(n.uploading);
        assert_eq!(n.version, "uploading");
        assert!(ids(&children(&s, &m, "Documents").unwrap()).contains(&"Documents/2026-03"));
        assert!(fetch(&s, &m, "Documents/2026-03/new.bin", &mut Vec::new()).is_err());
        assert_ne!(anchor(&m), before);
        // An already archived path is never shown as uploading.
        let (_, mut m) = fixture();
        m.mark_uploading(&crate::ports::Uploading {
            dest: "Documents/2026-01/a.pdf".parse().unwrap(),
            size: 3,
            folder: false,
            since: 50,
            modified: 40,
            created: None,
            verified: None,
        });
        assert!(!item(&s, &m, "Documents/2026-01/a.pdf").unwrap().uploading);
    }

    #[test]
    fn verified_item_reads_before_its_entry_exists() {
        let (mut s, mut m) = fixture();
        s.0.insert("Documents/new.bin", b"nine");
        let up = crate::ports::Uploading {
            dest: "Documents/new.bin".parse().unwrap(),
            size: 4,
            folder: false,
            since: 50,
            modified: 40,
            created: Some(30),
            verified: None,
        };
        let mut uploading = m.clone();
        uploading.mark_uploading(&up);
        m.mark_uploading(&crate::ports::Uploading {
            verified: Some(sha(b"nine")),
            ..up
        });
        assert_ne!(anchor(&m), anchor(&uploading));
        let n = item(&s, &m, "Documents/new.bin").unwrap();
        assert!(!n.uploading);
        assert_eq!((n.modified, n.created), (40, 30));
        let mut out = Vec::new();
        fetch(&s, &m, "Documents/new.bin", &mut out).unwrap();
        assert_eq!(out, b"nine");
    }

    #[test]
    fn anchor_moves_with_new_paths_only() {
        let (_, mut m) = fixture();
        let a = anchor(&m);
        assert_eq!(a, "3-30");
        m.insert(entry("Documents/2026-03/c.txt", 40, false, b"c"));
        assert_ne!(anchor(&m), a);
    }
}
