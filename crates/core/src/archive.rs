//! Archive use cases (ADR-0006): move settled top-level files and folders
//! (ADR-0015) from source dirs into the store as `<Category>/<name>` (ADR-0022),
//! and bring them back in place of their links (ADR-0024).
//!
//! Invariant: a local file reaches the OS trash only after its remote copy
//! compared equal, the planned version was claimed and its manifest entry
//! was synced. The order is enforced by types (`ports::Verified`,
//! `ports::Recorded`), not by convention. `plan` never mutates; `run`
//! executes a fresh plan.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::{
    category,
    config::ArchiveConfig,
    error::{Error, IoContext},
    manifest::{Entry, Manifest},
    ports::{
        ArchiveStore, Clock, Comparison, EntryKind, Event, Fingerprint, LocalFiles, Progress,
        Recorded, Scanned, StateStore, StoreError, Uploading, Verified,
    },
    rules::{self, Decision},
    state::{Job, Outcome, Run},
    types::{ArchiveId, ArchivePath, DAY_SECS, Host, Sha256},
};

/// Folder prefix of in-flight claims. A leftover one means an interrupted
/// run; its file is intact inside and never deleted automatically.
pub const CLAIM_DIR_PREFIX: &str = ".cloudy-claim-";

#[derive(Debug, Serialize)]
pub struct Item {
    pub src: PathBuf,
    pub size: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
    #[serde(flatten)]
    pub action: Action,
    /// Identity at scan time; `None` unless the item is acted on.
    #[serde(skip)]
    fingerprint: Option<Fingerprint>,
    /// The item's own times (a folder's own mtime, not its newest entry's),
    /// kept in the manifest (ADR-0022).
    #[serde(skip)]
    modified: u64,
    #[serde(skip)]
    born: Option<u64>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Archive {
        dest: ArchivePath,
        sha256: Sha256,
    },
    /// Content already archived (or planned) at `dest`; only trash locally.
    Dedup {
        dest: ArchivePath,
        sha256: Sha256,
    },
    Skip {
        reason: String,
    },
    /// Left by an interrupted claim: move its file back by hand.
    Orphan,
}

/// Plan every source directory. Reads and hashes, changes nothing.
/// A non-empty `only` limits the plan to those top-level items; each must
/// be one.
pub fn plan<L: LocalFiles>(
    cfg: &ArchiveConfig,
    files: &L,
    known: &Manifest,
    now: u64,
    only: &[PathBuf],
) -> Result<Vec<Item>, Error> {
    let mut planner = Planner {
        cfg,
        files,
        known,
        now,
        planned_sha: HashMap::new(),
        planned_dest: HashSet::new(),
    };
    let mut items = Vec::new();
    let mut found = HashSet::new();
    for dir in cfg.sources.iter() {
        let mut entries = files.scan(dir).ctx(|| format!("read {}", dir.display()))?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        for e in entries {
            if !only.is_empty() {
                if !only.contains(&e.path) {
                    continue;
                }
                found.insert(e.path.clone());
            }
            items.extend(planner.entry(e)?);
        }
    }
    if let Some(p) = only.iter().find(|p| !found.contains(*p)) {
        return Err(Error::Other(format!(
            "{}: not a top-level item of an archive source",
            p.display()
        )));
    }
    Ok(items)
}

struct Planner<'a, L> {
    cfg: &'a ArchiveConfig,
    files: &'a L,
    known: &'a Manifest,
    now: u64,
    planned_sha: HashMap<Sha256, ArchivePath>,
    planned_dest: HashSet<ArchivePath>,
}

impl<L: LocalFiles> Planner<'_, L> {
    fn entry(&mut self, e: Scanned) -> Result<Option<Item>, Error> {
        let folder = matches!(e.kind, EntryKind::Dir { .. });
        let item = |action| {
            Some(Item {
                src: e.path.clone(),
                size: e.size,
                folder,
                action,
                fingerprint: None,
                modified: e.modified,
                born: e.born,
            })
        };
        let skip = |reason: &str| {
            item(Action::Skip {
                reason: reason.into(),
            })
        };
        let Some(name) = e.name.as_deref() else {
            return Ok(skip("non-UTF-8 name"));
        };
        if name.starts_with(CLAIM_DIR_PREFIX) {
            return Ok(item(Action::Orphan));
        }
        if name.starts_with('.') {
            return Ok(None);
        }
        let decision = rules::decide(&self.cfg.rules, self.cfg.min_age_days, name, |rel| {
            self.files.contains(&e.path, rel)
        });
        let min_age = match decision {
            Decision::Skip(reason) => return Ok(skip(&reason)),
            Decision::Archive { min_age } => min_age,
        };
        match e.kind {
            EntryKind::Dir {
                only_regular: false,
                ..
            } => return Ok(skip("folder holds symlinks, special or unreadable files")),
            EntryKind::Dir { files: 0, .. } => return Ok(skip("folder without files")),
            EntryKind::Other => return Ok(skip("not a regular file")),
            EntryKind::Link => return Ok(None),
            EntryKind::Dir { .. } | EntryKind::File => {}
        }
        if e.size == 0 && !folder {
            return Ok(skip("empty file"));
        }
        if self
            .cfg
            .partial_suffixes
            .iter()
            .any(|s| name.ends_with(s.as_str()))
        {
            return Ok(skip("download in progress"));
        }
        let settled = e.born.map_or(e.modified, |b| b.max(e.modified));
        let age = self.now.saturating_sub(settled);
        if age < min_age.secs() {
            return Ok(skip(&format!("too new ({}d < {min_age})", age / DAY_SECS)));
        }
        if let Some(back) = e.returned.map(|r| self.now.saturating_sub(r))
            && back < min_age.secs()
        {
            return Ok(skip(&format!(
                "brought back {}d ago (< {min_age})",
                back / DAY_SECS
            )));
        }

        let sha256 = self
            .files
            .sha256(&e.path)
            .ctx(|| format!("hash {}", e.path.display()))?;
        let existing = self
            .known
            .dest_of(&sha256)
            .or_else(|| self.planned_sha.get(&sha256))
            .cloned();
        let action = match existing {
            Some(dest) => Action::Dedup { dest, sha256 },
            None => {
                let cat = if folder {
                    category::FOLDERS
                } else {
                    category::category(name)
                };
                let dest = self.free_dest(cat, name, folder)?;
                self.planned_sha.insert(sha256, dest.clone());
                self.planned_dest.insert(dest.clone());
                Action::Archive { dest, sha256 }
            }
        };
        Ok(Some(Item {
            src: e.path,
            size: e.size,
            folder,
            action,
            modified: u64::try_from(e.fingerprint.mtime.0).unwrap_or(e.modified),
            fingerprint: Some(e.fingerprint),
            born: e.born,
        }))
    }

    /// `<cat>/<name>`, or Finder-style `<stem> 2.<ext>`, `<stem> 3.<ext>`…
    /// when that path holds other content (ADR-0022).
    fn free_dest(&self, cat: &str, name: &str, folder: bool) -> Result<ArchivePath, Error> {
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !folder && !s.is_empty() => (s, Some(e)),
            _ => (name, None),
        };
        for n in 1u32.. {
            let candidate = match (n, ext) {
                (1, _) => name.to_owned(),
                (_, Some(ext)) => format!("{stem} {n}.{ext}"),
                (_, None) => format!("{stem} {n}"),
            };
            let dest = ArchivePath::from_segments([cat, candidate.as_str()])?;
            if !self.planned_dest.contains(&dest) && !self.known.occupies(&dest) {
                return Ok(dest);
            }
        }
        Err(Error::Other(format!("no free name for {name}")))
    }
}

pub struct Opened {
    /// `None` while the archive is uninitialized.
    pub id: Option<ArchiveId>,
    /// All machines' entries for this archive.
    pub manifest: Manifest,
}

/// Identify the archive and load its manifests (local journal + every
/// machine's mirror). `create` initializes an empty archive.
pub fn open<S: ArchiveStore, St: StateStore>(
    store: &S,
    state: &St,
    create: bool,
) -> Result<Opened, Error> {
    let Some(id) = store.identify(create)? else {
        return Ok(Opened {
            id: None,
            manifest: Manifest::default(),
        });
    };
    let local = state.journal(&id).ctx(|| "read local manifest".into())?;
    let manifest = merged(&local, &store.mirrors()?);
    Ok(Opened {
        id: Some(id),
        manifest,
    })
}

/// This machine's journal plus every machine's mirror, as one manifest.
pub fn merged(local: &str, mirrors: &[String]) -> Manifest {
    Manifest::from_documents(std::iter::once(local).chain(mirrors.iter().map(String::as_str)))
}

/// The ports `run` drives.
pub struct Ports<'a, S, L, St, C, P> {
    pub store: &'a S,
    pub files: &'a L,
    pub state: &'a St,
    pub clock: &'a C,
    pub progress: &'a P,
}

/// A finished run plus every per-file error, for the CLI to print.
#[derive(Debug)]
pub struct Report {
    pub run: Run,
    pub errors: Vec<String>,
}

#[derive(Default)]
struct Tally {
    archived: u64,
    deduped: u64,
    failed: u64,
    uploaded: u64,
    freed: u64,
    errors: Vec<String>,
}

impl Tally {
    fn error(&mut self, src: &Path, e: impl fmt::Display) {
        self.errors.push(format!("{}: {e}", src.display()));
    }

    fn fail(&mut self, src: &Path, e: impl fmt::Display) {
        self.failed += 1;
        self.error(src, e);
    }
}

pub fn run<S, L, St, C, P>(
    cfg: &ArchiveConfig,
    host: &Host,
    p: &Ports<'_, S, L, St, C, P>,
    only: &[PathBuf],
) -> Result<Report, Error>
where
    S: ArchiveStore,
    L: LocalFiles,
    St: StateStore,
    C: Clock,
    P: Progress,
{
    let guard = p.state.lock().ctx(|| "acquire job lock".into())?;
    let mut st = p.state.load(&guard).ctx(|| "load state".into())?;
    let started = p.clock.now();
    let remote = &cfg.remote;

    if let Some(msg) = st.quota_check(remote, started) {
        let run = Run::skipped(Job::Archive, remote, started, msg);
        st.push(run.clone());
        p.state.save(&guard, &st).ctx(|| "save state".into())?;
        return Ok(Report {
            run,
            errors: Vec::new(),
        });
    }

    p.progress.event(Event::Step("opening archive"));
    let Opened {
        id,
        manifest: mut known,
    } = open(p.store, p.state, true)?;
    let id = id.ok_or_else(|| Error::Other("archive not initialized".into()))?;
    let writer = p.state.writer_id().ctx(|| "read writer id".into())?;
    p.progress
        .event(Event::Step("planning (hashing new files)"));
    let items = plan(cfg, p.files, &known, started, only)?;
    let count = |want: fn(&Action) -> bool| items.iter().filter(|i| want(&i.action)).count();
    let n_upload = count(|a| matches!(a, Action::Archive { .. }));
    let n_dedup = count(|a| matches!(a, Action::Dedup { .. }));
    let mut t = Tally::default();
    let mut quota_hit = false;
    let mut have: HashSet<ArchivePath> = known.entries().iter().map(|e| e.dest.clone()).collect();
    let mut commit = Committer {
        files: p.files,
        state: p.state,
        guard: &guard,
        id: &id,
        host,
        clock: p.clock,
        links: cfg.links,
    };
    // Badges only: a failure to record them never stops a run.
    let _ = p.state.set_uploading(&guard, None);

    let orphans = items.iter().filter(|i| i.action == Action::Orphan).count();
    for item in items.iter().filter(|i| i.action == Action::Orphan) {
        t.error(
            &item.src,
            "interrupted claim: its file is inside; move it back or delete it",
        );
    }

    // Originals first: a duplicate is trashed only once its content is safe remotely.
    let mut n = 0;
    for item in &items {
        let (Action::Archive { dest, sha256 }, Some(fp)) = (&item.action, item.fingerprint) else {
            continue;
        };
        n += 1;
        let _ = p.state.set_uploading(
            &guard,
            Some(&Uploading {
                dest: dest.clone(),
                size: item.size,
                folder: item.folder,
                since: p.clock.now(),
                modified: item.modified,
                created: item.born,
                verified: None,
            }),
        );
        p.progress.event(Event::Item {
            verb: "archiving",
            n,
            of: n_upload,
            path: &item.src,
            size: item.size,
        });
        if !p.files.unchanged(&item.src, &fp) {
            t.error(&item.src, "changed since plan; skipped");
            continue;
        }
        match p.store.upload(&item.src, dest) {
            Ok(()) => {}
            Err(StoreError::QuotaExhausted(msg)) => {
                quota_hit = true;
                t.error(&item.src, msg);
                break;
            }
            // Keep going: an identical copy from an interrupted run still verifies.
            Err(e @ (StoreError::WrongKey(_) | StoreError::Failed(_))) => t.error(&item.src, e),
        }
        match verify(p.store, &item.src, fp, dest, *sha256) {
            Ok(Some(proof)) => {
                // Uploaded bytes count toward the quota even if the commit refuses.
                t.uploaded += item.size;
                have.insert(dest.clone());
                // Finder shows the archived item before the local one goes, so
                // a link left in its place opens at once (ADR-0023).
                let _ = p.state.set_uploading(
                    &guard,
                    Some(&Uploading {
                        dest: dest.clone(),
                        size: item.size,
                        folder: item.folder,
                        since: p.clock.now(),
                        modified: item.modified,
                        created: item.born,
                        verified: Some(*sha256),
                    }),
                );
                p.progress.event(Event::Verified);
                if commit.commit(proof, dest, item, false, &mut known, &mut t)? {
                    t.archived += 1;
                }
            }
            Ok(None) => t.fail(&item.src, "remote copy does not match; kept local"),
            Err(e) => t.fail(&item.src, format!("verify: {e}")),
        }
        let _ = p.state.set_uploading(&guard, None);
    }
    let _ = p.state.set_uploading(&guard, None);
    n = 0;
    for item in &items {
        let (Action::Dedup { dest, sha256 }, Some(fp)) = (&item.action, item.fingerprint) else {
            continue;
        };
        n += 1;
        if !have.contains(dest) {
            continue; // its original failed this run
        }
        p.progress.event(Event::Item {
            verb: "checking duplicate",
            n,
            of: n_dedup,
            path: &item.src,
            size: item.size,
        });
        // The manifest may be stale (remote object deleted): check the real copy.
        match verify(p.store, &item.src, fp, dest, *sha256) {
            Ok(Some(proof)) => {
                if commit.commit(proof, dest, item, true, &mut known, &mut t)? {
                    t.deduped += 1;
                }
            }
            Ok(None) => t.fail(
                &item.src,
                format!("archived copy {dest} missing or differs; kept local"),
            ),
            Err(e) => t.fail(&item.src, format!("verify: {e}")),
        }
    }

    let mut journal = p.state.journal(&id).ctx(|| "read local manifest".into())?;
    if !journal.is_empty() {
        p.progress.event(Event::Step("syncing manifest"));
        if !journal.ends_with('\n') {
            journal.push('\n');
        }
        if let Err(e) = p.store.put_mirror(&writer, &journal) {
            t.errors.push(format!("manifest sync: {e}"));
        }
    }

    let finished = p.clock.now();
    let outcome = if quota_hit {
        st.record_quota_hit(remote, finished);
        Outcome::QuotaExhausted
    } else if t.failed == 0 && t.errors.is_empty() {
        Outcome::Success
    } else if t.failed > 0 && t.archived + t.deduped == 0 {
        Outcome::Failed
    } else {
        Outcome::Partial
    };
    let mut message = format!(
        "archived {}, deduped {}, failed {}, freed {} bytes",
        t.archived, t.deduped, t.failed, t.freed
    );
    if orphans > 0 {
        message += &format!("; {orphans} interrupted claim(s) need a look");
    }
    if known.malformed() > 0 {
        message += &format!("; {} unreadable manifest line(s)", known.malformed());
    }
    if let Some(last) = t.errors.last() {
        message += &format!("; last error: {last}");
    }
    let run = Run {
        job: Job::Archive,
        started,
        finished,
        remote: remote.rclone_remote.clone(),
        outcome,
        bytes_uploaded: t.uploaded,
        snapshot_id: None,
        message: Some(message),
    };
    st.push(run.clone());
    p.state.save(&guard, &st).ctx(|| "save state".into())?;
    Ok(Report {
        run,
        errors: t.errors,
    })
}

/// Check a planned item's archived copy: `Some` proof if it matches,
/// `None` if it differs or is missing (or the item is not acted on).
pub fn verify_item<S: ArchiveStore>(
    store: &S,
    item: &Item,
) -> Result<Option<Verified>, StoreError> {
    match (&item.action, item.fingerprint) {
        (Action::Archive { dest, sha256 } | Action::Dedup { dest, sha256 }, Some(fp)) => {
            verify(store, &item.src, fp, dest, *sha256)
        }
        (
            Action::Archive { .. } | Action::Dedup { .. } | Action::Skip { .. } | Action::Orphan,
            _,
        ) => Ok(None),
    }
}

/// The only place a `Verified` is made: the store says the copy matches.
fn verify<S: ArchiveStore>(
    store: &S,
    src: &Path,
    fingerprint: Fingerprint,
    dest: &ArchivePath,
    sha256: Sha256,
) -> Result<Option<Verified>, StoreError> {
    Ok(match store.compare(src, dest)? {
        Comparison::Match => Some(Verified::new(src.to_path_buf(), fingerprint, sha256)),
        Comparison::Differ | Comparison::Missing => None,
    })
}

struct Committer<'a, L, St: StateStore, C> {
    files: &'a L,
    state: &'a St,
    guard: &'a St::Guard,
    id: &'a ArchiveId,
    host: &'a Host,
    clock: &'a C,
    links: bool,
}

impl<L: LocalFiles, St: StateStore, C: Clock> Committer<'_, L, St, C> {
    /// Claim, journal, trash. `Ok(false)` = kept local (counted as failed);
    /// `Err` = the journal could not be written (file restored, run stops).
    fn commit(
        &mut self,
        proof: Verified,
        dest: &ArchivePath,
        item: &Item,
        dedup: bool,
        known: &mut Manifest,
        t: &mut Tally,
    ) -> Result<bool, Error> {
        let src = proof.src().to_path_buf();
        let size = item.size;
        let claim = match self.files.claim(&proof) {
            Ok(Some(c)) => c,
            Ok(None) => {
                t.fail(&src, "changed since plan; kept local");
                return Ok(false);
            }
            Err(e) => {
                t.fail(&src, format!("claim: {e}"));
                return Ok(false);
            }
        };
        let entry = Entry {
            archived_at: self.clock.now(),
            host: self.host.to_string(),
            source: src.clone(),
            dest: dest.clone(),
            sha256: *proof.sha256(),
            size,
            dedup,
            folder: item.folder,
            modified: Some(item.modified),
            created: item.born,
        };
        if let Err(source) = self.state.append_journal(self.guard, self.id, &entry) {
            self.files
                .restore(claim, &src)
                .ctx(|| format!("restore {} after journal failure", src.display()))?;
            return Err(Error::Io {
                context: "append local manifest".into(),
                source,
            });
        }
        known.insert(entry);
        match self.files.trash(Recorded::new(claim, src.clone())) {
            Ok(()) => {
                t.freed += size;
                let mtime = item.fingerprint.map_or((0, 0), |f| f.mtime);
                if self.links
                    && let Err(e) = self.files.leave_link(&src, dest, mtime)
                {
                    t.error(&src, format!("link: {e}"));
                }
            }
            // Back at src; the next run sees a duplicate and retries.
            Err(e) => t.error(&src, format!("trash: {e}")),
        }
        Ok(true)
    }
}

/// Download `dest` (file or folder) into `to_dir`, checked against the
/// manifest hash; never replaces anything existing.
pub fn get<S: ArchiveStore, L: LocalFiles>(
    store: &S,
    files: &L,
    known: &Manifest,
    dest: &ArchivePath,
    to_dir: &Path,
) -> Result<PathBuf, Error> {
    let entry = in_manifest(known, dest)?;
    files.receive(to_dir, dest.file_name(), &mut |tmp| {
        fetch_checked(store, files, entry, tmp)
    })
}

/// Put the archived item back in place of the link a run left at `at`
/// (ADR-0021), checked against the manifest hash; the archive keeps its
/// copy. Runs count the item's age from `now` again (ADR-0024).
pub fn bring_back<S: ArchiveStore, L: LocalFiles>(
    store: &S,
    files: &L,
    known: &Manifest,
    at: &Path,
    now: u64,
) -> Result<ArchivePath, Error> {
    let dest = files
        .link_dest(at)
        .ctx(|| format!("read {}", at.display()))?
        .ok_or_else(|| Error::Other("not a link into the archive".into()))?;
    let entry = in_manifest(known, &dest)?;
    files.replace_link(at, &dest, entry.modified, now, &mut |tmp| {
        fetch_checked(store, files, entry, tmp)
    })?;
    Ok(dest)
}

fn in_manifest<'a>(known: &'a Manifest, dest: &ArchivePath) -> Result<&'a Entry, Error> {
    known.entry_at(dest).ok_or_else(|| {
        Error::Other(format!(
            "`{dest}` not in manifest; use `cloudy archive find`"
        ))
    })
}

/// Download `entry` to `tmp` and check it against the manifest hash.
fn fetch_checked<S: ArchiveStore, L: LocalFiles>(
    store: &S,
    files: &L,
    entry: &Entry,
    tmp: &Path,
) -> Result<(), Error> {
    store.download(&entry.dest, tmp, entry.folder)?;
    let got = files.sha256(tmp).ctx(|| "hash download".into())?;
    if got == entry.sha256 {
        Ok(())
    } else {
        Err(Error::Other(format!(
            "downloaded {} does not match manifest hash",
            entry.dest
        )))
    }
}

#[cfg(test)]
mod tests {
    //! Use-case tests against in-memory ports: no rclone, no disk.
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        io,
    };

    use super::*;
    use crate::{
        config::Encryption,
        fakes::Mem,
        remote::{Profile, Remote},
        types::{AbsPath, Days, NonEmpty, RelPath, WriterId},
    };

    const NOW: u64 = 100 * DAY_SECS;

    fn sha_of(body: &[u8]) -> Sha256 {
        let mut b = [0u8; 32];
        for (o, c) in b.iter_mut().zip(body) {
            *o = *c;
        }
        Sha256::from_bytes(b)
    }

    #[derive(Default)]
    struct Files {
        files: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
        dirs: Vec<PathBuf>,
        trashed: RefCell<Vec<PathBuf>>,
        links: RefCell<Vec<(PathBuf, ArchivePath)>>,
        /// Brought back: when, and the mtime given.
        returned: RefCell<BTreeMap<PathBuf, (u64, Option<u64>)>>,
    }

    impl Files {
        fn with(names: &[(&str, &str)]) -> Self {
            let f = Self::default();
            for (n, body) in names {
                f.files
                    .borrow_mut()
                    .insert(PathBuf::from("/src").join(n), body.as_bytes().to_vec());
            }
            f
        }
        fn fp(size: usize) -> Fingerprint {
            Fingerprint {
                dev: 1,
                ino: 1,
                size: size as u64,
                mtime: (7, 0),
                ctime: (0, 0),
                tree: None,
            }
        }
    }

    impl LocalFiles for Files {
        type Claim = (PathBuf, Vec<u8>);
        fn scan(&self, _: &Path) -> io::Result<Vec<Scanned>> {
            let scanned = |path: &PathBuf, size: usize, kind| Scanned {
                path: path.clone(),
                name: path.file_name().and_then(|n| n.to_str()).map(String::from),
                kind,
                size: size as u64,
                born: Some(5),
                modified: 7,
                returned: self.returned.borrow().get(path).map(|r| r.0),
                fingerprint: Self::fp(size),
            };
            let mut v: Vec<_> = self
                .files
                .borrow()
                .iter()
                .map(|(p, b)| scanned(p, b.len(), EntryKind::File))
                .collect();
            v.extend(self.dirs.iter().map(|p| {
                scanned(
                    p,
                    0,
                    EntryKind::Dir {
                        files: 0,
                        only_regular: true,
                    },
                )
            }));
            Ok(v)
        }
        fn contains(&self, _: &Path, _: &RelPath) -> bool {
            false
        }
        fn sha256(&self, path: &Path) -> io::Result<Sha256> {
            self.files
                .borrow()
                .get(path)
                .map(|b| sha_of(b))
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn unchanged(&self, path: &Path, _: &Fingerprint) -> bool {
            self.files.borrow().contains_key(path)
        }
        fn claim(&self, file: &Verified) -> io::Result<Option<Self::Claim>> {
            Ok(self
                .files
                .borrow_mut()
                .remove(file.src())
                .map(|b| (file.src().to_path_buf(), b)))
        }
        fn restore(&self, (path, body): Self::Claim, _: &Path) -> io::Result<()> {
            self.files.borrow_mut().insert(path, body);
            Ok(())
        }
        fn trash(&self, file: Recorded<Self::Claim>) -> io::Result<()> {
            let ((path, _), _) = file.into_parts();
            self.trashed.borrow_mut().push(path);
            Ok(())
        }
        fn leave_link(&self, at: &Path, dest: &ArchivePath, _: (i64, i64)) -> io::Result<()> {
            self.links
                .borrow_mut()
                .push((at.to_path_buf(), dest.clone()));
            Ok(())
        }
        fn link_dest(&self, at: &Path) -> io::Result<Option<ArchivePath>> {
            Ok(self
                .links
                .borrow()
                .iter()
                .find(|(p, _)| p == at)
                .map(|(_, d)| d.clone()))
        }
        fn replace_link(
            &self,
            at: &Path,
            _: &ArchivePath,
            modified: Option<u64>,
            now: u64,
            fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
        ) -> Result<(), Error> {
            let tmp = at.with_extension("tmp");
            let filled = fill(&tmp);
            let body = self.files.borrow_mut().remove(&tmp);
            filled?;
            self.links.borrow_mut().retain(|(p, _)| p != at);
            self.files
                .borrow_mut()
                .insert(at.to_path_buf(), body.unwrap_or_default());
            self.returned
                .borrow_mut()
                .insert(at.to_path_buf(), (now, modified));
            Ok(())
        }
        fn receive(
            &self,
            _: &Path,
            _: &str,
            _: &mut dyn FnMut(&Path) -> Result<(), Error>,
        ) -> Result<PathBuf, Error> {
            Err(Error::Other("not used".into()))
        }
    }

    struct Store<'a> {
        files: &'a Files,
        objects: RefCell<BTreeMap<ArchivePath, Vec<u8>>>,
        refuse_uploads: Cell<bool>,
        corrupt_uploads: Cell<bool>,
    }

    impl<'a> Store<'a> {
        fn new(files: &'a Files) -> Self {
            Self {
                files,
                objects: RefCell::default(),
                refuse_uploads: Cell::new(false),
                corrupt_uploads: Cell::new(false),
            }
        }
    }

    impl ArchiveStore for Store<'_> {
        fn identify(&self, _: bool) -> Result<Option<ArchiveId>, StoreError> {
            Ok(Some("ab12".parse().unwrap()))
        }
        fn upload(&self, local: &Path, dest: &ArchivePath) -> Result<(), StoreError> {
            if self.refuse_uploads.get() {
                return Err(StoreError::QuotaExhausted("403 upload limit".into()));
            }
            let mut body = self
                .files
                .files
                .borrow()
                .get(local)
                .cloned()
                .unwrap_or_default();
            if self.corrupt_uploads.get() {
                body.push(b'!');
            }
            self.objects.borrow_mut().insert(dest.clone(), body);
            Ok(())
        }
        fn compare(&self, local: &Path, dest: &ArchivePath) -> Result<Comparison, StoreError> {
            let objects = self.objects.borrow();
            Ok(
                match (objects.get(dest), self.files.files.borrow().get(local)) {
                    (None, _) => Comparison::Missing,
                    (Some(o), Some(l)) if o == l => Comparison::Match,
                    (Some(_), _) => Comparison::Differ,
                },
            )
        }
        fn download(&self, dest: &ArchivePath, local: &Path, _: bool) -> Result<(), StoreError> {
            let body = self.objects.borrow().get(dest).cloned();
            let body = body.ok_or_else(|| StoreError::Failed(format!("no {dest}")))?;
            self.files
                .files
                .borrow_mut()
                .insert(local.to_path_buf(), body);
            Ok(())
        }
        fn list(&self, _: &ArchivePath) -> Result<Vec<crate::ports::Listed>, StoreError> {
            Ok(Vec::new())
        }
        fn read(&self, _: &ArchivePath, _: &mut dyn io::Write) -> Result<Sha256, StoreError> {
            Err(StoreError::Failed("not in archive tests".into()))
        }
        fn mirrors(&self) -> Result<Vec<String>, StoreError> {
            Ok(Vec::new())
        }
        fn put_mirror(&self, _: &WriterId, _: &str) -> Result<(), StoreError> {
            Ok(())
        }
    }

    fn cfg() -> ArchiveConfig {
        ArchiveConfig {
            remote: Remote {
                key: "g".into(),
                rclone_remote: "gdrive".into(),
                profile: Profile::Gdrive,
            },
            path: "Archive".parse().unwrap(),
            encryption: Encryption::Plain,
            prefix: None,
            mount: None,
            sources: NonEmpty::try_from(vec![AbsPath::try_from(PathBuf::from("/src")).unwrap()])
                .unwrap(),
            min_age_days: Days(7),
            partial_suffixes: vec![".part".into()],
            rules: Vec::new(),
            links: false,
        }
    }

    fn go(files: &Files, store: &Store, state: &Mem) -> Result<Report, Error> {
        go_with(&cfg(), files, store, state)
    }

    fn go_with(
        cfg: &ArchiveConfig,
        files: &Files,
        store: &Store,
        state: &Mem,
    ) -> Result<Report, Error> {
        let clock = || NOW;
        let host = "test".parse().unwrap();
        run(
            cfg,
            &host,
            &Ports {
                store,
                files,
                state,
                clock: &clock,
                progress: &(),
            },
            &[],
        )
    }

    #[test]
    fn archives_dedups_and_trashes_after_verify() {
        let files = Files::with(&[("a.pdf", "same"), ("b.pdf", "same"), ("c.zip.part", "x")]);
        let (store, state) = (Store::new(&files), Mem::default());
        let r = go(&files, &store, &state).unwrap();
        assert_eq!(r.run.outcome, Outcome::Success, "{:?}", r.errors);
        assert_eq!(files.trashed.borrow().len(), 2);
        assert_eq!(store.objects.borrow().len(), 1, "duplicate uploaded once");
        assert_eq!(state.journal.borrow().lines().count(), 2);
        assert!(
            files
                .files
                .borrow()
                .contains_key(Path::new("/src/c.zip.part"))
        );
    }

    #[test]
    fn marks_uploads_and_leaves_links() {
        let files = Files::with(&[("a.pdf", "same"), ("b.pdf", "same")]);
        let (store, state) = (Store::new(&files), Mem::default());
        let r = go_with(
            &ArchiveConfig {
                links: true,
                ..cfg()
            },
            &files,
            &store,
            &state,
        )
        .unwrap();
        assert_eq!(r.run.outcome, Outcome::Success, "{:?}", r.errors);
        // Cleared, then set for the one upload (the dedup needs none): first
        // uploading, then verified before the swap; then cleared.
        let marks = state.uploading_log.borrow();
        let set: Vec<_> = marks.iter().flatten().collect();
        assert_eq!(set.len(), 2);
        assert!(set[0].dest.as_str().ends_with("/a.pdf"), "{set:?}");
        assert_eq!(
            (set[0].verified, set[1].verified),
            (None, Some(sha_of(b"same")))
        );
        assert_eq!(set[0].dest, set[1].dest);
        assert_eq!(marks.last(), Some(&None));
        let set = [set[0].dest.as_str()];
        // A link for the original and for the duplicate, both to the one copy.
        let links = files.links.borrow();
        assert_eq!(links.len(), 2);
        assert!(links.iter().all(|(_, d)| d.as_str() == set[0]));
    }

    /// Archive `a.pdf` with a link left in its place; the manifest after.
    fn archived_with_link(files: &Files, store: &Store, state: &Mem) -> Manifest {
        let cfg = ArchiveConfig {
            links: true,
            ..cfg()
        };
        let r = go_with(&cfg, files, store, state).unwrap();
        assert_eq!(r.run.outcome, Outcome::Success, "{:?}", r.errors);
        Manifest::from_documents([state.journal.borrow().as_str()])
    }

    #[test]
    fn bring_back_puts_the_item_back_and_runs_leave_it_for_min_age() {
        let files = Files::with(&[("a.pdf", "v1")]);
        let (store, state) = (Store::new(&files), Mem::default());
        let known = archived_with_link(&files, &store, &state);
        let at = Path::new("/src/a.pdf");
        assert!(!files.files.borrow().contains_key(at));

        let dest = bring_back(&store, &files, &known, at, NOW).unwrap();
        assert_eq!(dest.as_str(), "Documents/a.pdf");
        assert_eq!(files.files.borrow().get(at).unwrap(), b"v1");
        assert!(files.links.borrow().is_empty());
        // The file's own mtime from the manifest.
        assert_eq!(files.returned.borrow().get(at), Some(&(NOW, Some(7))));

        let plan_at = |now| {
            plan(&cfg(), &files, &known, now, &[])
                .unwrap()
                .remove(0)
                .action
        };
        assert!(matches!(
            plan_at(NOW + DAY_SECS),
            Action::Skip { reason } if reason == "brought back 1d ago (< 7d)"
        ));
        // Later it goes again, as a duplicate of the copy still archived.
        assert!(matches!(plan_at(NOW + 7 * DAY_SECS), Action::Dedup { .. }));
    }

    #[test]
    fn bring_back_keeps_the_link_when_the_download_differs() {
        let files = Files::with(&[("a.pdf", "v1")]);
        let (store, state) = (Store::new(&files), Mem::default());
        let known = archived_with_link(&files, &store, &state);
        let dest: ArchivePath = "Documents/a.pdf".parse().unwrap();
        store.objects.borrow_mut().insert(dest, b"v2".to_vec());
        let at = Path::new("/src/a.pdf");
        let e = bring_back(&store, &files, &known, at, NOW).unwrap_err();
        assert!(e.to_string().contains("does not match"), "{e}");
        assert_eq!(files.links.borrow().len(), 1);
        assert!(!files.files.borrow().contains_key(at));
    }

    #[test]
    fn bring_back_refuses_anything_but_an_archive_link() {
        let files = Files::with(&[("a.pdf", "v1")]);
        let store = Store::new(&files);
        let at = Path::new("/src/a.pdf");
        let e = bring_back(&store, &files, &Manifest::default(), at, NOW).unwrap_err();
        assert!(e.to_string().contains("not a link into the archive"), "{e}");
        assert_eq!(files.files.borrow().get(at).unwrap(), b"v1");
    }

    #[test]
    fn mismatch_keeps_file_and_trashes_nothing() {
        let files = Files::with(&[("a.pdf", "v1")]);
        let (store, state) = (Store::new(&files), Mem::default());
        store.corrupt_uploads.set(true);
        let r = go(&files, &store, &state).unwrap();
        assert_eq!(r.run.outcome, Outcome::Failed);
        assert!(files.trashed.borrow().is_empty());
        assert!(files.files.borrow().contains_key(Path::new("/src/a.pdf")));
        assert!(state.journal.borrow().is_empty());
    }

    #[test]
    fn journal_failure_restores_and_stops() {
        let files = Files::with(&[("a.pdf", "v1")]);
        let (store, state) = (Store::new(&files), Mem::default());
        state.fail_append.set(true);
        assert!(go(&files, &store, &state).is_err());
        assert!(files.trashed.borrow().is_empty());
        assert!(
            files.files.borrow().contains_key(Path::new("/src/a.pdf")),
            "restored"
        );
    }

    #[test]
    fn refused_upload_stops_and_waits_a_day() {
        let files = Files::with(&[("a.pdf", "v1"), ("b.pdf", "v2")]);
        let (store, state) = (Store::new(&files), Mem::default());
        store.refuse_uploads.set(true);
        let r = go(&files, &store, &state).unwrap();
        assert_eq!(r.run.outcome, Outcome::QuotaExhausted);
        assert_eq!(r.errors.len(), 1, "stopped at the first refusal");
        store.refuse_uploads.set(false);
        assert_eq!(
            go(&files, &store, &state).unwrap().run.outcome,
            Outcome::Skipped
        );
    }

    #[test]
    fn orphaned_claim_is_reported() {
        let mut files = Files::with(&[]);
        files
            .dirs
            .push(PathBuf::from(format!("/src/{CLAIM_DIR_PREFIX}x1")));
        let (store, state) = (Store::new(&files), Mem::default());
        let r = go(&files, &store, &state).unwrap();
        assert_eq!(r.run.outcome, Outcome::Partial);
        assert!(r.run.message.unwrap().contains("interrupted claim"));
    }

    #[test]
    fn plan_skips_by_rule_size_and_age() {
        let files = Files::with(&[("app.dmg", "x"), ("empty.txt", ""), ("a.pdf", "x")]);
        let items = plan(&cfg(), &files, &Manifest::default(), 3 * DAY_SECS + 7, &[]).unwrap();
        let reason = |n: &str| match &items.iter().find(|i| i.src.ends_with(n)).unwrap().action {
            Action::Skip { reason } => reason.clone(),
            a @ (Action::Archive { .. } | Action::Dedup { .. } | Action::Orphan) => {
                format!("{a:?}")
            }
        };
        assert_eq!(reason("app.dmg"), "rule: name *.dmg");
        assert_eq!(reason("empty.txt"), "empty file");
        assert_eq!(reason("a.pdf"), "too new (3d < 7d)");
    }

    #[test]
    fn plan_skips_folders_without_files() {
        let mut files = Files::with(&[]);
        files.dirs.push(PathBuf::from("/src/empty-dir"));
        let items = plan(&cfg(), &files, &Manifest::default(), NOW, &[]).unwrap();
        assert!(items[0].folder);
        assert_eq!(
            items[0].action,
            Action::Skip {
                reason: "folder without files".into()
            }
        );
    }

    fn dests(items: &[Item]) -> Vec<&str> {
        items
            .iter()
            .filter_map(|i| {
                if let Action::Archive { dest, .. } = &i.action {
                    Some(dest.as_str())
                } else {
                    None
                }
            })
            .collect()
    }

    fn taken(dest: &str, body: &[u8], folder: bool) -> String {
        Entry {
            archived_at: 0,
            host: "h".into(),
            source: "/x".into(),
            dest: dest.parse().unwrap(),
            sha256: sha_of(body),
            size: 1,
            dedup: false,
            folder,
            modified: None,
            created: None,
        }
        .to_line()
    }

    #[test]
    fn plan_files_flat_by_category_and_numbers_taken_names() {
        let files = Files::with(&[("a.pdf", "new"), ("notes", "n")]);
        let first = plan(&cfg(), &files, &Manifest::default(), NOW, &[]).unwrap();
        assert_eq!(dests(&first), ["Documents/a.pdf", "Other/notes"]);

        let known = Manifest::from_documents(
            [
                taken("Documents/a.pdf", b"other", false),
                taken("Documents/a 2.pdf", b"third", false),
                taken("Other/notes/inner.txt", b"x", false),
            ]
            .iter()
            .map(String::as_str),
        );
        let again = plan(&cfg(), &files, &known, NOW, &[]).unwrap();
        assert_eq!(dests(&again), ["Documents/a 3.pdf", "Other/notes 2"]);
    }

    #[test]
    fn plan_only_takes_the_named_items() {
        let files = Files::with(&[("a.pdf", "a"), ("b.pdf", "b")]);
        let only = [PathBuf::from("/src/b.pdf")];
        let items = plan(&cfg(), &files, &Manifest::default(), NOW, &only).unwrap();
        assert_eq!(dests(&items), ["Documents/b.pdf"]);

        let err = plan(
            &cfg(),
            &files,
            &Manifest::default(),
            NOW,
            &[PathBuf::from("/src/c")],
        );
        assert!(
            err.unwrap_err()
                .to_string()
                .contains("not a top-level item")
        );
    }

    #[test]
    fn manifest_keeps_the_files_own_dates() {
        let files = Files::with(&[("a.pdf", "a")]);
        let (store, state) = (Store::new(&files), Mem::default());
        go(&files, &store, &state).unwrap();
        let m = Manifest::from_documents([state.journal.borrow().as_str()]);
        let e = &m.entries()[0];
        assert_eq!((e.modified(), e.created()), (7, 5));
    }
}
