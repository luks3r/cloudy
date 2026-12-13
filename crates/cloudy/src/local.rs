//! Source directories on the local disk (`LocalFiles`): scanning, hashing
//! and the claim/trash protocol of ADR-0006.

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
    types::{RelPath, Sha256},
};
use sha2::Digest;

pub struct LocalFs;

/// A file moved out of its source path into its own `.cloudy-claim-*` dir.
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
    }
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

fn other(msg: String) -> io::Error {
    io::Error::other(msg)
}

impl Claimed {
    /// Put back at `src` without replacing anything that appeared there.
    fn restore(self, src: &Path) -> io::Result<()> {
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
            out.push(Scanned {
                name: e.file_name().to_str().map(String::from),
                kind: if ft.is_file() {
                    EntryKind::File
                } else if ft.is_dir() {
                    EntryKind::Dir
                } else {
                    EntryKind::Other
                },
                size: meta.len(),
                born: meta.created().ok().map(secs),
                modified: meta.modified().map_or(0, secs),
                fingerprint: fingerprint(&meta),
                path,
            });
        }
        Ok(out)
    }

    fn contains(&self, entry: &Path, rel: &RelPath) -> bool {
        entry.join(rel.as_path()).try_exists().unwrap_or(false)
    }

    fn sha256(&self, path: &Path) -> io::Result<Sha256> {
        hash(path)
    }

    fn unchanged(&self, path: &Path, fp: &Fingerprint) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| fingerprint(&m) == *fp)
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
        let now = fingerprint(&fs::symlink_metadata(&claimed.path)?);
        // Hash too: same_version ignores ctime, so a same-size write with
        // mtime restored would otherwise pass.
        if now.same_version(file.fingerprint()) && hash(&claimed.path)? == *file.sha256() {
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
        // hard_link fails if target appeared meanwhile; rename would replace it.
        fs::hard_link(&tmp, &target).map_err(io(format!("publish {}", target.display())))?;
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
        let items = archive::plan(&cfg, &LocalFs, &Manifest::default(), u64::MAX).unwrap();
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
