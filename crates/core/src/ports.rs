//! Ports: everything the use cases need from the outside world (ADR-0010).
//! Adapters in `crates/cloudy` implement them; tests use in-memory fakes.
//! Calls are statically dispatched (generics), so no trait objects.
//!
//! `Verified` and `Recorded` are proof tokens with crate-private
//! constructors: an adapter can receive them but never make one. That puts
//! the archive invariant (ADR-0006) in the type system: `LocalFiles::claim`
//! needs a `Verified` (the remote copy compared equal) and
//! `LocalFiles::trash` needs a `Recorded` (claimed and journaled).
//!
//! ```compile_fail
//! // Adapters cannot forge a proof token:
//! let r = cloudy_core::ports::Recorded { claim: (), src: std::path::PathBuf::new() };
//! ```

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    error::Error,
    manifest::Entry,
    state::State,
    types::{ArchiveId, ArchivePath, RelPath, Sha256, WriterId},
};

// --- progress ---------------------------------------------------------------------

/// What a run is doing, for whoever watches (ADR-0017). Byte-level transfer
/// progress stays inside the adapters that see it (restic, rclone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    /// A phase starts: "probing repository", "pruning".
    Step(&'a str),
    /// Work on one archive item starts: `n` of `of` with the same `verb`.
    Item {
        verb: &'a str,
        n: usize,
        of: usize,
        path: &'a Path,
        size: u64,
    },
    /// The remote copy of the current item checked equal: it is published
    /// as archived (`Uploading::verified`) and about to replace the local
    /// one. Finder should show it now (ADR-0023).
    Verified,
}

/// Receives `Event`s. Reporting never fails or slows a run; `()` ignores them.
pub trait Progress {
    fn event(&self, e: Event<'_>);
}

impl Progress for () {
    fn event(&self, _: Event<'_>) {}
}

// --- time -------------------------------------------------------------------------

pub trait Clock {
    /// Unix seconds.
    fn now(&self) -> u64;
}

impl<F: Fn() -> u64> Clock for F {
    fn now(&self) -> u64 {
        self()
    }
}

// --- archive store ------------------------------------------------------------------

/// Result of comparing a local file with an archived object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Match,
    Differ,
    Missing,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The provider refused uploads (daily cap).
    #[error("provider refused uploads: {0}")]
    QuotaExhausted(String),
    /// The archive has data but its id marker does not decrypt.
    #[error("{0} has data but no readable archive id: wrong password, or not a cloudy archive")]
    WrongKey(String),
    #[error("{0}")]
    Failed(String),
}

/// One entry inside an archived folder, as the store lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
}

/// The archive file store (ADR-0006). Encryption is the adapter's business.
/// An archived item is a file or a whole folder (ADR-0015).
pub trait ArchiveStore {
    /// The archive's id; doubles as the key check. With `create`, an empty
    /// archive is initialized; without, it yields `None`.
    fn identify(&self, create: bool) -> Result<Option<ArchiveId>, StoreError>;
    /// Upload a file or folder; never overwrites a different existing object.
    fn upload(&self, local: &Path, dest: &ArchivePath) -> Result<(), StoreError>;
    /// Compare content (names may differ: dedup). A folder matches when
    /// every local file has an equal copy under `dest`.
    fn compare(&self, local: &Path, dest: &ArchivePath) -> Result<Comparison, StoreError>;
    fn download(&self, dest: &ArchivePath, local: &Path, folder: bool) -> Result<(), StoreError>;
    /// Entries directly inside `dir`: an archived folder or a folder in one.
    fn list(&self, dir: &ArchivePath) -> Result<Vec<Listed>, StoreError>;
    /// Stream a file's content into `out`; returns the SHA-256 of what was
    /// written.
    fn read(&self, path: &ArchivePath, out: &mut dyn io::Write) -> Result<Sha256, StoreError>;
    /// Every machine's manifest mirror, one document each.
    fn mirrors(&self) -> Result<Vec<String>, StoreError>;
    fn put_mirror(&self, writer: &WriterId, jsonl: &str) -> Result<(), StoreError>;
}

// --- local files ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir {
        /// Regular files anywhere inside.
        files: u64,
        /// Nothing inside but regular files and folders (no symlink,
        /// device, socket or unreadable entry).
        only_regular: bool,
    },
    /// A symbolic link: never archived, not even listed (links left by
    /// `archive.links` live here too).
    Link,
    Other,
}

/// File identity and version as of a scan. Any content or metadata write
/// changes it (ctime cannot be set by users). For a folder, `tree` digests
/// the same fields of everything inside, so any change below shows too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
    pub tree: Option<Sha256>,
}

impl Fingerprint {
    /// Same inode and content state; the top entry's ctime is ignored
    /// because a rename (the claim itself) bumps it. Entries inside a folder
    /// keep theirs, so `tree` compares them in full.
    pub fn same_version(&self, other: &Self) -> bool {
        match (self.tree, other.tree) {
            // A moved folder's own times may change (its `..` entry);
            // what it holds is in `tree`.
            (Some(a), Some(b)) => (self.dev, self.ino, a) == (other.dev, other.ino, b),
            (None, None) => {
                (self.dev, self.ino, self.size, self.mtime)
                    == (other.dev, other.ino, other.size, other.mtime)
            }
            (Some(_), None) | (None, Some(_)) => false,
        }
    }
}

/// One top-level entry of a source directory.
#[derive(Debug, Clone)]
pub struct Scanned {
    pub path: PathBuf,
    /// `None` for names that are not UTF-8.
    pub name: Option<String>,
    pub kind: EntryKind,
    pub size: u64,
    /// Birth time, where the filesystem has one.
    pub born: Option<u64>,
    pub modified: u64,
    /// When the item was brought back from the archive (ADR-0024).
    pub returned: Option<u64>,
    pub fingerprint: Fingerprint,
}

/// Proof that the archived copy of `src` (as planned and hashed) compared
/// equal. Only the core creates one.
#[derive(Debug)]
pub struct Verified {
    src: PathBuf,
    fingerprint: Fingerprint,
    sha256: Sha256,
}

impl Verified {
    pub(crate) fn new(src: PathBuf, fingerprint: Fingerprint, sha256: Sha256) -> Self {
        Self {
            src,
            fingerprint,
            sha256,
        }
    }

    pub fn src(&self) -> &Path {
        &self.src
    }

    pub fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    pub fn sha256(&self) -> &Sha256 {
        &self.sha256
    }
}

/// Proof that a claimed file is verified remotely and its manifest entry is
/// on disk: the only thing `LocalFiles::trash` accepts. Only the core
/// creates one.
#[derive(Debug)]
pub struct Recorded<C> {
    claim: C,
    src: PathBuf,
}

impl<C> Recorded<C> {
    pub(crate) fn new(claim: C, src: PathBuf) -> Self {
        Self { claim, src }
    }

    /// The claim and the path it came from (for restoring on failure).
    pub fn into_parts(self) -> (C, PathBuf) {
        (self.claim, self.src)
    }
}

/// Source directories and the claim/trash protocol (ADR-0006).
pub trait LocalFiles {
    /// A file moved out of its source path, awaiting trash or restore.
    type Claim;

    fn scan(&self, dir: &Path) -> io::Result<Vec<Scanned>>;
    /// Whether `rel` exists inside `entry` (rules' `contains`).
    fn contains(&self, entry: &Path, rel: &RelPath) -> bool;
    fn sha256(&self, path: &Path) -> io::Result<Sha256>;
    /// The path still holds exactly the scanned version.
    fn unchanged(&self, path: &Path, fingerprint: &Fingerprint) -> bool;
    /// Take the verified version away from its path atomically, then check
    /// identity and hash. `None` (with the file put back) if it changed.
    /// Never deletes: an interrupted claim stays behind as an orphan.
    fn claim(&self, file: &Verified) -> io::Result<Option<Self::Claim>>;
    /// Put a claim back without replacing anything at `src`.
    fn restore(&self, claim: Self::Claim, src: &Path) -> io::Result<()>;
    /// Move to the OS trash; on failure, restore and report.
    fn trash(&self, file: Recorded<Self::Claim>) -> io::Result<()>;
    /// Put a symlink at `at` (now free) to `dest` where the archive is
    /// browsable (`archive.links`, ADR-0021), carrying the original's
    /// `mtime` (seconds, nanoseconds) so it sorts where the item did;
    /// never replaces anything.
    fn leave_link(&self, at: &Path, dest: &ArchivePath, mtime: (i64, i64)) -> io::Result<()>;
    /// Where the link at `at` points in the archive; `None` unless it is a
    /// link `leave_link` made.
    fn link_dest(&self, at: &Path) -> io::Result<Option<ArchivePath>>;
    /// Put the item `fill` writes and checks into a temp path beside `at`
    /// in place of the link there, atomically and only while `at` is still
    /// a link to `dest`; with mtime `modified` if given (else as downloaded),
    /// marked as brought back at `now` (ADR-0024). Leaves nothing behind
    /// on failure, except what it cannot prove is its own.
    fn replace_link(
        &self,
        at: &Path,
        dest: &ArchivePath,
        modified: Option<u64>,
        now: u64,
        fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
    ) -> Result<(), Error>;
    /// Create `dir/name` from a temp file that `fill` writes and checks;
    /// never replaces an existing file; leaves nothing behind on failure.
    fn receive(
        &self,
        dir: &Path,
        name: &str,
        fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
    ) -> Result<PathBuf, Error>;
}

// --- state ------------------------------------------------------------------------------

/// Run history, journal and job lock. Mutating calls take the lock guard,
/// so they cannot run unlocked.
pub trait StateStore {
    /// Held while a job runs; serializes jobs across processes.
    type Guard;

    fn lock(&self) -> io::Result<Self::Guard>;
    fn load(&self, held: &Self::Guard) -> io::Result<State>;
    fn save(&self, held: &Self::Guard, state: &State) -> io::Result<()>;
    /// Read-only view for `status` (atomic replace keeps it consistent).
    fn peek(&self) -> io::Result<State>;
    fn writer_id(&self) -> io::Result<WriterId>;
    /// This machine's journal of an archive (JSONL; empty if none).
    fn journal(&self, archive: &ArchiveId) -> io::Result<String>;
    /// Append and fsync before the file may be trashed.
    fn append_journal(
        &self,
        held: &Self::Guard,
        archive: &ArchiveId,
        entry: &Entry,
    ) -> io::Result<()>;
    /// What the running job uploads now, for Finder badges (ADR-0021);
    /// `None` clears it.
    fn set_uploading(&self, held: &Self::Guard, item: Option<&Uploading>) -> io::Result<()>;
    /// The item a running job uploads; `None` when no job holds the lock.
    fn uploading(&self) -> io::Result<Option<Uploading>>;
}

/// An archive item on its way up: shown in Finder with an upload badge
/// until its manifest entry exists.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Uploading {
    pub dest: ArchivePath,
    pub size: u64,
    pub folder: bool,
    /// Unix seconds.
    pub since: u64,
    /// The item's own times, shown while it is on its way.
    pub modified: u64,
    #[serde(default)]
    pub created: Option<u64>,
    /// Set once the remote copy checked equal: Finder shows it as archived
    /// and readable before the local one is replaced (ADR-0023).
    #[serde(default)]
    pub verified: Option<Sha256>,
}

// --- backup -------------------------------------------------------------------------------

/// How a restic run ended, as the adapter classified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResticExit {
    Success,
    /// Snapshot written, some files unreadable.
    Partial,
    NoRepository,
    QuotaExhausted,
    Failed(Option<i32>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    pub exit: ResticExit,
    pub snapshot_id: Option<String>,
    pub bytes_added: u64,
    /// Last stderr line, for the run record.
    pub last_error: Option<String>,
}

/// Whether a backup can start, from a cheap repository read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Ready,
    NoRepository,
    /// The password opens no key of the repository.
    WrongPassword,
    /// Password command failed (keychain locked, not logged in).
    PasswordUnavailable(String),
    /// Repository unreachable (offline, provider down).
    Unreachable(String),
}

/// The restic repository of this machine (ADR-0002).
pub trait Snapshots {
    fn init(&self) -> Result<(), Error>;
    fn probe(&self) -> Probe;
    /// Back up the configured paths plus a canary file holding `canary`.
    fn backup(&self, dry_run: bool, canary: &str) -> Result<BackupReport, Error>;
    /// Remove locks of dead restic processes; snapshots stay untouched.
    fn unlock_stale(&self) -> Result<(), Error>;
    /// Apply the retention policy to this host's snapshots and prune.
    fn forget_and_prune(&self) -> Result<(), Error>;
    /// Integrity check of the structure and a sample of the data.
    fn check(&self) -> Result<(), Error>;
    /// Canary content in this host's latest snapshot (a real restore).
    fn read_canary(&self) -> Result<String, Error>;
}
