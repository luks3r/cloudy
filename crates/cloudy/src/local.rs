//! Source directories on the local disk (`LocalFiles`): scanning, hashing
//! and the claim/trash protocol of ADR-0006, for files and whole folders
//! (ADR-0015: tree fingerprint and tree hash).

use std::{
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use cloudy_core::{
    Error,
    archive::CLAIM_DIR_PREFIX,
    ports::{EntryKind, Fingerprint, LocalFiles, Recorded, Scanned, Verified},
    types::{ArchivePath, RelPath, Sha256},
};
use sha2::Digest;

pub struct LocalFs;

/// A file or folder moved out of its source path into its own
/// `.cloudy-claim-*` dir.
#[derive(Debug)]
pub struct Claimed {
    dir: PathBuf,
    path: PathBuf,
}

fn fingerprint(m: &fs::Metadata) -> Fingerprint {
    Fingerprint {
        dev: m.dev(),
        ino: m.ino(),
        size: m.size(),
        mtime: (m.mtime(), m.mtime_nsec()),
        ctime: (m.ctime(), m.ctime_nsec()),
        tree: None,
    }
}

/// Everything below a folder, in path order.
struct Tree {
    /// Regular files: relative path and absolute path.
    files: Vec<(String, PathBuf)>,
    only_regular: bool,
    bytes: u64,
    newest_mtime: u64,
    /// Identity and version of every entry inside (with ctime).
    digest: Sha256,
}

fn walk(root: &Path) -> io::Result<Tree> {
    let mut entries: Vec<(String, fs::Metadata, PathBuf)> = Vec::new();
    let mut only_regular = true;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            only_regular = false;
            continue;
        };
        for e in read {
            let Ok(e) = e else {
                only_regular = false;
                continue;
            };
            let path = e.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                only_regular = false;
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if meta.is_dir() {
                stack.push(path.clone());
            } else if !meta.is_file() {
                only_regular = false;
            }
            entries.push((rel, meta, path));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = sha2::Sha256::new();
    let (mut files, mut bytes, mut newest) = (Vec::new(), 0, 0);
    for (rel, m, path) in entries {
        let kind = if m.is_dir() {
            'd'
        } else if m.is_file() {
            'f'
        } else {
            'o'
        };
        h.update(format!(
            "{rel}\0{kind} {} {} {} {}.{} {}.{}\n",
            m.dev(),
            m.ino(),
            m.size(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec()
        ));
        newest = newest.max(m.modified().map_or(0, secs));
        if m.is_file() {
            bytes += m.size();
            files.push((rel, path));
        }
    }
    Ok(Tree {
        files,
        only_regular,
        bytes,
        newest_mtime: newest,
        digest: Sha256::from_bytes(h.finalize().into()),
    })
}

/// A folder's content hash: SHA-256 over `<relative path>\0<file sha256>\n`
/// for every file in path order. Equal trees hash equal wherever they are.
fn tree_hash(tree: &Tree) -> io::Result<Sha256> {
    let mut h = sha2::Sha256::new();
    for (rel, path) in &tree.files {
        h.update(format!("{rel}\0{}\n", hash(path)?));
    }
    Ok(Sha256::from_bytes(h.finalize().into()))
}

/// Fingerprint of whatever is at `path` now; folders include their tree.
fn current(path: &Path) -> io::Result<Fingerprint> {
    let meta = fs::symlink_metadata(path)?;
    let mut fp = fingerprint(&meta);
    if meta.is_dir() {
        fp.tree = Some(walk(path)?.digest);
    }
    Ok(fp)
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn hash(path: &Path) -> io::Result<Sha256> {
    let mut f = fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => break,
            n => h.update(buf.get(..n).unwrap_or_default()),
        }
    }
    Ok(Sha256::from_bytes(h.finalize().into()))
}

/// Extended attribute holding when an item was brought back from the
/// archive: unix seconds, decimal (ADR-0024).
#[cfg(target_os = "macos")]
const RETURNED: &str = "dev.cloudy.returned";

fn returned(path: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 20];
        let n = rustix::fs::lgetxattr(path, RETURNED, &mut buf[..]).ok()?;
        std::str::from_utf8(buf.get(..n)?).ok()?.parse().ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Download beside the link at `at`, then swap the two in one rename, so
/// `at` is never missing; put back whatever turns out to have replaced the
/// link meanwhile.
#[cfg(target_os = "macos")]
fn swap_in(
    at: &Path,
    dest: &ArchivePath,
    modified: Option<u64>,
    now: u64,
    fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
) -> Result<(), Error> {
    use rustix::fs::{
        AtFlags, CWD, RenameFlags, Timespec, Timestamps, XattrFlags, lsetxattr, renameat_with,
        utimensat,
    };
    let fail = |what: &str| {
        let context = format!("{what} {}", at.display());
        move |e: rustix::io::Errno| Error::Io {
            context,
            source: e.into(),
        }
    };
    let (Some(dir), Some(name)) = (at.parent(), at.file_name()) else {
        return Err(Error::Other(format!("bad path {}", at.display())));
    };
    let tmp_dir = tempfile::Builder::new()
        .prefix(".cloudy-get-")
        .tempdir_in(dir)
        .map_err(|source| Error::Io {
            context: "create temp dir".into(),
            source,
        })?;
    let tmp = tmp_dir.path().join(name);
    fill(&tmp)?;
    // Older entries lack the time: rclone already set the remote one.
    if let Some(m) = modified {
        let t = Timespec {
            tv_sec: i64::try_from(m).unwrap_or(i64::MAX),
            tv_nsec: 0,
        };
        let times = Timestamps {
            last_access: t,
            last_modification: t,
        };
        utimensat(CWD, &tmp, &times, AtFlags::SYMLINK_NOFOLLOW).map_err(fail("set times of"))?;
    }
    lsetxattr(
        &tmp,
        RETURNED,
        now.to_string().as_bytes(),
        XattrFlags::empty(),
    )
    .map_err(fail("mark"))?;
    let ours = inode(&tmp).map_err(|source| Error::Io {
        context: format!("stat {}", tmp.display()),
        source,
    })?;
    renameat_with(CWD, &tmp, CWD, at, RenameFlags::EXCHANGE).map_err(fail("swap in"))?;
    // `tmp` now holds what was at `at`: the link to `dest`, unless it changed.
    if archive_link(&tmp).ok().flatten().as_ref() == Some(dest) {
        return fs::remove_file(&tmp).map_err(|source| Error::Io {
            context: format!("remove old link of {}", at.display()),
            source,
        });
    }
    match renameat_with(CWD, &tmp, CWD, at, RenameFlags::EXCHANGE) {
        // Delete only our own download: `at` may have changed again.
        Ok(()) if inode(&tmp).is_ok_and(|i| i == ours) => Err(Error::Other(format!(
            "{} changed meanwhile; left as it is",
            at.display()
        ))),
        Ok(()) => {
            let kept = tmp_dir.keep();
            Err(Error::Other(format!(
                "{} changed meanwhile, twice; what was displaced is in {}",
                at.display(),
                kept.display()
            )))
        }
        Err(e) => {
            let kept = tmp_dir.keep();
            Err(Error::Other(format!(
                "{} changed meanwhile and could not be put back ({e}); it is in {}",
                at.display(),
                kept.display()
            )))
        }
    }
}

#[cfg(target_os = "macos")]
fn inode(path: &Path) -> io::Result<(u64, u64)> {
    let m = fs::symlink_metadata(path)?;
    Ok((m.dev(), m.ino()))
}

/// Where the link at `at` points in the archive; `None` unless it is a
/// link `leave_link` made.
#[cfg(target_os = "macos")]
fn archive_link(at: &Path) -> io::Result<Option<ArchivePath>> {
    if !fs::symlink_metadata(at)?.file_type().is_symlink() {
        return Ok(None);
    }
    let target = fs::read_link(at)?;
    let root = crate::finder::domain_root()?;
    Ok(target
        .strip_prefix(&root)
        .ok()
        .and_then(Path::to_str)
        .and_then(|rel| rel.parse().ok()))
}

fn other(msg: String) -> io::Error {
    io::Error::other(msg)
}

impl Claimed {
    /// Put back at `src` without replacing anything that appeared there.
    fn restore(self, src: &Path) -> io::Result<()> {
        if self.path.is_dir() {
            // No hard links for folders. rename would replace only an empty
            // folder created in the instant between check and rename.
            if src.symlink_metadata().is_ok() {
                return Err(other(format!(
                    "{} reappeared; claimed folder left at {}",
                    src.display(),
                    self.path.display()
                )));
            }
            fs::rename(&self.path, src)?;
            let _ = fs::remove_dir(&self.dir);
            return Ok(());
        }
        fs::hard_link(&self.path, src).map_err(|e| {
            other(format!(
                "{} reappeared ({e}); claimed file left at {}",
                src.display(),
                self.path.display()
            ))
        })?;
        fs::remove_file(&self.path)?;
        let _ = fs::remove_dir(&self.dir);
        Ok(())
    }
}

impl LocalFiles for LocalFs {
    type Claim = Claimed;

    fn scan(&self, dir: &Path) -> io::Result<Vec<Scanned>> {
        let mut out = Vec::new();
        for e in fs::read_dir(dir)? {
            let e = e?;
            let path = e.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                // Gone since read_dir: nothing to plan.
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            let ft = meta.file_type();
            let name = e.file_name().to_str().map(String::from);
            let mut fp = fingerprint(&meta);
            let scanned = if ft.is_dir() {
                // Settled by its newest entry; filed by that month too.
                let tree = walk(&path)?;
                fp.tree = Some(tree.digest);
                Scanned {
                    name,
                    kind: EntryKind::Dir {
                        files: tree.files.len() as u64,
                        only_regular: tree.only_regular,
                    },
                    size: tree.bytes,
                    born: None,
                    modified: tree.newest_mtime.max(meta.modified().map_or(0, secs)),
                    returned: returned(&path),
                    fingerprint: fp,
                    path,
                }
            } else {
                Scanned {
                    name,
                    kind: if ft.is_file() {
                        EntryKind::File
                    } else if ft.is_symlink() {
                        EntryKind::Link
                    } else {
                        EntryKind::Other
                    },
                    size: meta.len(),
                    born: meta.created().ok().map(secs),
                    modified: meta.modified().map_or(0, secs),
                    returned: returned(&path),
                    fingerprint: fp,
                    path,
                }
            };
            out.push(scanned);
        }
        Ok(out)
    }

    fn contains(&self, entry: &Path, rel: &RelPath) -> bool {
        entry.join(rel.as_path()).try_exists().unwrap_or(false)
    }

    fn sha256(&self, path: &Path) -> io::Result<Sha256> {
        if fs::symlink_metadata(path)?.is_dir() {
            tree_hash(&walk(path)?)
        } else {
            hash(path)
        }
    }

    fn unchanged(&self, path: &Path, fp: &Fingerprint) -> bool {
        current(path).is_ok_and(|now| now == *fp)
    }

    /// Atomic rename into a fresh exclusive dir on the same filesystem, then
    /// identity and content check. Whatever was moved is put back if it is
    /// not the verified version.
    fn claim(&self, file: &Verified) -> io::Result<Option<Claimed>> {
        let src = file.src();
        let (Some(parent), Some(name)) = (src.parent(), src.file_name()) else {
            return Err(other(format!("bad path {}", src.display())));
        };
        let dir = tempfile::Builder::new()
            .prefix(CLAIM_DIR_PREFIX)
            .tempdir_in(parent)?
            .keep();
        let claimed = Claimed {
            path: dir.join(name),
            dir,
        };
        if let Err(e) = fs::rename(src, &claimed.path) {
            let _ = fs::remove_dir(&claimed.dir);
            return Err(e);
        }
        let now = current(&claimed.path)?;
        // Files: hash too, since same_version ignores ctime and a same-size
        // write with mtime restored would otherwise pass. Folders: `tree`
        // keeps every inner ctime, so any write inside already shows.
        let same = now.same_version(file.fingerprint())
            && (now.tree.is_some() || hash(&claimed.path)? == *file.sha256());
        if same {
            return Ok(Some(claimed));
        }
        claimed.restore(src)?;
        Ok(None)
    }

    fn restore(&self, claim: Claimed, src: &Path) -> io::Result<()> {
        claim.restore(src)
    }

    fn trash(&self, file: Recorded<Claimed>) -> io::Result<()> {
        let (claim, src) = file.into_parts();
        match os_trash(&claim.path) {
            Ok(()) => {
                let _ = fs::remove_dir(&claim.dir);
                Ok(())
            }
            Err(e) => {
                claim.restore(&src)?;
                Err(e)
            }
        }
    }

    /// macOS: to the item in the Finder domain. `symlink` fails if `at`
    /// exists, so nothing is replaced. The link takes the original's times
    /// (macOS moves its birth time back along), so Finder sorts it as before.
    fn leave_link(&self, at: &Path, dest: &ArchivePath, mtime: (i64, i64)) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            use rustix::fs::{AtFlags, CWD, Timespec, Timestamps, utimensat};
            std::os::unix::fs::symlink(crate::finder::domain_root()?.join(dest.as_str()), at)?;
            let t = Timespec {
                tv_sec: mtime.0,
                tv_nsec: mtime.1,
            };
            let times = Timestamps {
                last_access: t,
                last_modification: t,
            };
            Ok(utimensat(CWD, at, &times, AtFlags::SYMLINK_NOFOLLOW)?)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (at, dest, mtime);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "archive.links needs the macOS Finder extension",
            ))
        }
    }

    fn link_dest(&self, at: &Path) -> io::Result<Option<ArchivePath>> {
        #[cfg(target_os = "macos")]
        {
            archive_link(at)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = at;
            Ok(None)
        }
    }

    fn replace_link(
        &self,
        at: &Path,
        dest: &ArchivePath,
        modified: Option<u64>,
        now: u64,
        fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
    ) -> Result<(), Error> {
        #[cfg(target_os = "macos")]
        {
            swap_in(at, dest, modified, now, fill)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (at, dest, modified, now, fill);
            Err(Error::Other(
                "bringing back needs the macOS Finder extension".into(),
            ))
        }
    }

    /// Downloads into a unique private temp dir inside `dir` (removed with
    /// everything in it) and publishes only a checked file.
    fn receive(
        &self,
        dir: &Path,
        name: &str,
        fill: &mut dyn FnMut(&Path) -> Result<(), Error>,
    ) -> Result<PathBuf, Error> {
        let io = |context: String| move |source| Error::Io { context, source };
        let target = dir.join(name);
        if target
            .try_exists()
            .map_err(io(format!("check {}", target.display())))?
        {
            return Err(Error::Other(format!("{} already exists", target.display())));
        }
        let tmp_dir = tempfile::Builder::new()
            .prefix(".cloudy-get-")
            .tempdir_in(dir)
            .map_err(io("create temp dir".into()))?;
        let tmp = tmp_dir.path().join(name);
        fill(&tmp)?;
        let publish = io(format!("publish {}", target.display()));
        if tmp.is_dir() {
            // No hard links for folders; rename could replace only an empty
            // folder made in the instant since the check above.
            if target.symlink_metadata().is_ok() {
                return Err(Error::Other(format!("{} already exists", target.display())));
            }
            fs::rename(&tmp, &target).map_err(publish)?;
        } else {
            // hard_link fails if target appeared meanwhile; rename would replace it.
            fs::hard_link(&tmp, &target).map_err(publish)?;
        }
        Ok(target)
    }
}

fn os_trash(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    // Finder method needs Automation permission; NSFileManager does not.
    #[cfg(target_os = "macos")]
    trash::macos::TrashContextExtMacos::set_delete_method(
        &mut ctx,
        trash::macos::DeleteMethod::NsFileManager,
    );
    ctx.delete(path).map_err(|e| other(e.to_string()))
}

#[cfg(test)]
mod tests {
    //! Filesystem edge cases of the claim protocol, against real files and
    //! a real (`:local:`) rclone store.
    use cloudy_core::{
        archive::{self, Action},
        manifest::Manifest,
        ports::ArchiveStore,
        types::ArchivePath,
    };

    use super::*;
    use crate::rclone::{test_cfg, test_store};

    /// A `Verified` for `name`, made the only way there is: a real verify
    /// against a real (local) store.
    fn verified(d: &Path, name: &str, body: &str) -> (Verified, PathBuf) {
        let src = d.join(name);
        fs::write(&src, body).unwrap();
        // One remote per body: `--immutable` refuses a second version.
        let remote = d.join(format!("remote-{body}"));
        let (cfg, store) = (test_cfg(&remote, false), test_store(&remote, false));
        let items = archive::plan(&cfg, &LocalFs, &Manifest::default(), u64::MAX, &[]).unwrap();
        let item = items.into_iter().find(|i| i.src == src).unwrap();
        let Action::Archive { dest, .. } = &item.action else {
            panic!("{item:?}")
        };
        store.upload(&src, dest).unwrap();
        (archive::verify_item(&store, &item).unwrap().unwrap(), src)
    }

    fn no_claim_dirs(d: &Path) -> bool {
        fs::read_dir(d).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(CLAIM_DIR_PREFIX)
        })
    }

    #[test]
    fn claim_takes_verified_version() {
        let d = tempfile::tempdir().unwrap();
        let (v, src) = verified(d.path(), "a.pdf", "v1");
        let c = LocalFs
            .claim(&v)
            .unwrap()
            .expect("unchanged file is claimed");
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&c.path).unwrap(), "v1");
        LocalFs.restore(c, &src).unwrap();
        assert_eq!(fs::read_to_string(&src).unwrap(), "v1");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_modified_file_and_puts_it_back() {
        let d = tempfile::tempdir().unwrap();
        let (v, src) = verified(d.path(), "a.pdf", "v1");
        fs::write(&src, "v2 longer").unwrap(); // in-place write: same inode
        assert!(LocalFs.claim(&v).unwrap().is_none());
        assert_eq!(fs::read_to_string(&src).unwrap(), "v2 longer");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_replacement_and_leaves_it() {
        let d = tempfile::tempdir().unwrap();
        let (v, src) = verified(d.path(), "a.pdf", "v1");
        fs::remove_file(&src).unwrap();
        fs::write(&src, "v1").unwrap(); // new inode, same bytes
        assert!(LocalFs.claim(&v).unwrap().is_none());
        assert_eq!(fs::read_to_string(&src).unwrap(), "v1");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_same_size_change_with_restored_mtime() {
        let d = tempfile::tempdir().unwrap();
        let (v, src) = verified(d.path(), "a.pdf", "v1");
        let mtime = fs::metadata(&src).unwrap().modified().unwrap();
        fs::write(&src, "v2").unwrap();
        fs::File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(LocalFs.claim(&v).unwrap().is_none());
        assert_eq!(fs::read_to_string(&src).unwrap(), "v2");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claims_never_collide() {
        let d = tempfile::tempdir().unwrap();
        let (v1, _) = verified(d.path(), "a.pdf", "first");
        let c1 = LocalFs.claim(&v1).unwrap().unwrap();
        // Same name again while the first claim is still pending (orphaned).
        let (v2, _) = verified(d.path(), "a.pdf", "second");
        let c2 = LocalFs.claim(&v2).unwrap().unwrap();
        assert_ne!(c1.dir, c2.dir);
        assert_eq!(fs::read_to_string(&c1.path).unwrap(), "first");
        assert_eq!(fs::read_to_string(&c2.path).unwrap(), "second");
    }

    #[test]
    fn restore_never_clobbers_new_file() {
        let d = tempfile::tempdir().unwrap();
        let (v, src) = verified(d.path(), "a.pdf", "v1");
        let c = LocalFs.claim(&v).unwrap().unwrap();
        fs::write(&src, "new").unwrap();
        assert!(LocalFs.restore(c, &src).is_err());
        assert_eq!(fs::read_to_string(&src).unwrap(), "new");
    }

    /// A verified folder `name` with two files, via a real local store.
    fn verified_folder(d: &Path, name: &str) -> (Verified, PathBuf, ArchivePath) {
        let src = d.join(name);
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), "aa").unwrap();
        fs::write(src.join("sub/b.txt"), "bb").unwrap();
        let remote = d.join("remote");
        let (cfg, store) = (test_cfg(&remote, true), test_store(&remote, true));
        let items = archive::plan(&cfg, &LocalFs, &Manifest::default(), u64::MAX, &[]).unwrap();
        let item = items.into_iter().find(|i| i.src == src).unwrap();
        assert!(item.folder);
        let Action::Archive { dest, .. } = &item.action else {
            panic!("{item:?}")
        };
        assert!(dest.as_str().starts_with("Folders/"), "{dest}");
        store.upload(&src, dest).unwrap();
        let dest = dest.clone();
        (
            archive::verify_item(&store, &item).unwrap().unwrap(),
            src,
            dest,
        )
    }

    #[test]
    fn folder_claim_takes_verified_tree_and_restores() {
        let d = tempfile::tempdir().unwrap();
        let (v, src, _) = verified_folder(d.path(), "proj");
        let c = LocalFs
            .claim(&v)
            .unwrap()
            .expect("unchanged tree is claimed");
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(c.path.join("sub/b.txt")).unwrap(), "bb");
        LocalFs.restore(c, &src).unwrap();
        assert_eq!(fs::read_to_string(src.join("sub/b.txt")).unwrap(), "bb");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn folder_claim_refuses_any_change_inside() {
        let d = tempfile::tempdir().unwrap();
        let (v, src, _) = verified_folder(d.path(), "proj");
        // Same size, mtime restored: only ctime tells.
        let f = src.join("sub/b.txt");
        let mtime = fs::metadata(&f).unwrap().modified().unwrap();
        fs::write(&f, "BB").unwrap();
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(LocalFs.claim(&v).unwrap().is_none());
        assert_eq!(fs::read_to_string(&f).unwrap(), "BB");
        assert!(no_claim_dirs(d.path()));

        // A new file inside.
        let d = tempfile::tempdir().unwrap();
        let (v, src, _) = verified_folder(d.path(), "proj");
        fs::write(src.join("late.txt"), "x").unwrap();
        assert!(LocalFs.claim(&v).unwrap().is_none());
        assert!(src.join("late.txt").exists());
    }

    #[test]
    fn folder_restore_never_clobbers() {
        let d = tempfile::tempdir().unwrap();
        let (v, src, _) = verified_folder(d.path(), "proj");
        let c = LocalFs.claim(&v).unwrap().unwrap();
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), "new").unwrap();
        assert!(LocalFs.restore(c, &src).is_err());
        assert!(src.join("new.txt").exists());
    }

    #[test]
    fn folder_with_symlink_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("app");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), "a").unwrap();
        std::os::unix::fs::symlink("a", src.join("link")).unwrap();
        let cfg = test_cfg(&d.path().join("remote"), true);
        let items = archive::plan(&cfg, &LocalFs, &Manifest::default(), u64::MAX, &[]).unwrap();
        let item = items.into_iter().find(|i| i.src == src).unwrap();
        assert!(matches!(&item.action, Action::Skip { reason } if reason.contains("symlinks")));
    }

    #[test]
    fn top_level_symlinks_are_not_planned() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), "a").unwrap();
        std::os::unix::fs::symlink("a", d.path().join("left-link")).unwrap();
        let cfg = test_cfg(&d.path().join("remote"), true);
        let items = archive::plan(&cfg, &LocalFs, &Manifest::default(), u64::MAX, &[]).unwrap();
        assert!(items.iter().all(|i| !i.src.ends_with("left-link")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn leave_link_points_into_the_finder_domain_and_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("report.pdf");
        let dest: ArchivePath = "Documents/2026-01/report.pdf".parse().unwrap();
        LocalFs.leave_link(&at, &dest, (1_700_000_000, 5)).unwrap();
        let target = fs::read_link(&at).unwrap();
        assert!(
            target.ends_with("Library/CloudStorage/Cloudy-Archive/Documents/2026-01/report.pdf")
        );
        let meta = fs::symlink_metadata(&at).unwrap();
        assert_eq!((meta.mtime(), meta.mtime_nsec()), (1_700_000_000, 5));
        assert!(LocalFs.leave_link(&at, &dest, (0, 0)).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bring_back_swaps_the_link_for_the_item_and_marks_it() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("report.pdf");
        let dest: ArchivePath = "Documents/report.pdf".parse().unwrap();
        LocalFs.leave_link(&at, &dest, (0, 0)).unwrap();
        assert_eq!(LocalFs.link_dest(&at).unwrap(), Some(dest.clone()));
        LocalFs
            .replace_link(&at, &dest, Some(1_700_000_000), 1_800_000_000, &mut |tmp| {
                fs::write(tmp, "pdf").map_err(|e| Error::Other(e.to_string()))
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&at).unwrap(), "pdf");
        assert_eq!(fs::symlink_metadata(&at).unwrap().mtime(), 1_700_000_000);
        assert_eq!(returned(&at), Some(1_800_000_000));
        assert_eq!(LocalFs.link_dest(&at).unwrap(), None);
        // Nothing left beside it.
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
        let scanned = LocalFs.scan(d.path()).unwrap();
        assert_eq!(scanned[0].returned, Some(1_800_000_000));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bring_back_swaps_in_a_folder() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("proj");
        let dest: ArchivePath = "Folders/proj".parse().unwrap();
        LocalFs.leave_link(&at, &dest, (0, 0)).unwrap();
        LocalFs
            .replace_link(&at, &dest, Some(1_700_000_000), 1, &mut |tmp| {
                fs::create_dir(tmp).unwrap();
                fs::write(tmp.join("a"), "a").map_err(|e| Error::Other(e.to_string()))
            })
            .unwrap();
        assert_eq!(fs::read_to_string(at.join("a")).unwrap(), "a");
        assert_eq!(fs::symlink_metadata(&at).unwrap().mtime(), 1_700_000_000);
        assert_eq!(returned(&at), Some(1));
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bring_back_leaves_alone_what_replaced_the_link_meanwhile() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("report.pdf");
        let dest: ArchivePath = "Documents/report.pdf".parse().unwrap();
        LocalFs.leave_link(&at, &dest, (0, 0)).unwrap();
        let e = LocalFs
            .replace_link(&at, &dest, None, 0, &mut |tmp| {
                fs::remove_file(&at).unwrap();
                fs::write(&at, "mine").unwrap();
                fs::write(tmp, "pdf").map_err(|e| Error::Other(e.to_string()))
            })
            .unwrap_err();
        assert!(e.to_string().contains("changed meanwhile"), "{e}");
        assert_eq!(fs::read_to_string(&at).unwrap(), "mine");
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bring_back_leaves_alone_a_link_to_something_else() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("report.pdf");
        let dest: ArchivePath = "Documents/report.pdf".parse().unwrap();
        let other: ArchivePath = "Documents/other.pdf".parse().unwrap();
        LocalFs.leave_link(&at, &dest, (0, 0)).unwrap();
        let e = LocalFs
            .replace_link(&at, &dest, None, 0, &mut |tmp| {
                fs::remove_file(&at).unwrap();
                LocalFs.leave_link(&at, &other, (0, 0)).unwrap();
                fs::write(tmp, "pdf").map_err(|e| Error::Other(e.to_string()))
            })
            .unwrap_err();
        assert!(e.to_string().contains("changed meanwhile"), "{e}");
        assert_eq!(LocalFs.link_dest(&at).unwrap(), Some(other));
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn link_dest_ignores_other_links_and_files() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), "a").unwrap();
        std::os::unix::fs::symlink("a", d.path().join("b")).unwrap();
        assert_eq!(LocalFs.link_dest(&d.path().join("a")).unwrap(), None);
        assert_eq!(LocalFs.link_dest(&d.path().join("b")).unwrap(), None);
    }

    #[test]
    fn get_downloads_a_folder_checked_by_tree_hash() {
        let d = tempfile::tempdir().unwrap();
        let (v, src, dest) = verified_folder(d.path(), "proj");
        let e = cloudy_core::manifest::Entry {
            archived_at: 0,
            host: "h".into(),
            source: src.clone(),
            dest: dest.clone(),
            sha256: *v.sha256(),
            size: 4,
            dedup: false,
            folder: true,
            modified: None,
            created: None,
        };
        let known = Manifest::from_documents([e.to_line().as_str()]);
        let store = test_store(&d.path().join("remote"), true);
        let out = d.path().join("out");
        fs::create_dir(&out).unwrap();
        let got = archive::get(&store, &LocalFs, &known, &dest, &out).unwrap();
        assert_eq!(fs::read_to_string(got.join("sub/b.txt")).unwrap(), "bb");
        // A second get refuses to replace it.
        assert!(archive::get(&store, &LocalFs, &known, &dest, &out).is_err());
    }

    #[test]
    fn failed_get_leaves_target_dir_untouched() {
        let d = tempfile::tempdir().unwrap();
        let store = test_store(&d.path().join("remote"), true);
        let known = Manifest::from_documents([concat!(
            r#"{"archived_at":0,"host":"h","source":"/x","dest":"Docs/x.pdf","#,
            r#""sha256":"0000000000000000000000000000000000000000000000000000000000000000","size":1}"#
        )]);
        let out = d.path().join("out");
        fs::create_dir(&out).unwrap();
        let bystander = out.join("keep.txt");
        fs::write(&bystander, "keep").unwrap();
        let dest = "Docs/x.pdf".parse().unwrap();
        assert!(archive::get(&store, &LocalFs, &known, &dest, &out).is_err());
        let left: Vec<_> = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(left, vec![bystander]);
    }
}
