//! Archive: move settled top-level files from source dirs (e.g. ~/Downloads)
//! into the store as `<Category>/<YYYY-MM>/<name>`.
//! Invariant: a local file goes to the OS trash only after its remote copy
//! verifies, the planned file version is claimed (atomic rename + identity
//! check, so a replacement is never trashed), and its manifest entry is
//! synced to disk (ADR-0006).
//! `plan` never mutates; `run` executes a fresh plan.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    config::{ArchiveConfig, Config},
    manifest::{self, Entry, Manifest},
    paths,
    remote::is_upload_limit,
    rules::{self, RuleAction},
    state::{self, DAY_SECS, Job, Outcome, Run, State},
    store::Store,
};

#[derive(Debug, Serialize)]
pub struct Item {
    pub src: PathBuf,
    pub size: u64,
    #[serde(flatten)]
    pub action: Action,
    /// File identity taken before hashing; `None` for skips.
    #[serde(skip)]
    pub fp: Option<Fingerprint>,
}

/// Changes on any content or metadata write (ctime cannot be set by users).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Fingerprint {
    fn of(m: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }
}

impl Fingerprint {
    /// Same inode and content state; ctime is ignored because rename bumps it.
    fn same_version(&self, other: &Self) -> bool {
        (self.dev, self.ino, self.size, self.mtime)
            == (other.dev, other.ino, other.size, other.mtime)
    }
}

impl Item {
    /// Path still holds the exact file version that was planned and hashed.
    fn unchanged(&self) -> bool {
        fs::symlink_metadata(&self.src).is_ok_and(|m| Some(Fingerprint::of(&m)) == self.fp)
    }

    /// Take the planned file version away from `src`: atomic rename into a
    /// fresh exclusive dir on the same filesystem, then identity and content
    /// (`sha256`) check. Whatever was moved is put back if it is not the
    /// planned version. `None` = changed. Never auto-deletes: an interrupted
    /// claim stays in its `.cloudy-claim-*` dir.
    fn claim(&self, sha256: &str) -> Result<Option<Claimed>> {
        let fp = self.fp.context("no fingerprint")?;
        let (Some(parent), Some(name)) = (self.src.parent(), self.src.file_name()) else {
            bail!("bad path");
        };
        let dir = tempfile::Builder::new()
            .prefix(".cloudy-claim-")
            .tempdir_in(parent)
            .context("create claim dir")?
            .keep();
        let claimed = Claimed {
            path: dir.join(name),
            dir,
        };
        if let Err(e) = fs::rename(&self.src, &claimed.path) {
            let _ = fs::remove_dir(&claimed.dir);
            return Err(e).context("claim");
        }
        let now = Fingerprint::of(&fs::symlink_metadata(&claimed.path)?);
        // Hash too: same_version ignores ctime, so a same-size write with
        // mtime restored would otherwise pass.
        if now.same_version(&fp) && sha256_file(&claimed.path)? == sha256 {
            return Ok(Some(claimed));
        }
        claimed.restore(&self.src)?;
        Ok(None)
    }
}

/// A file moved out of its source path by `Item::claim`.
struct Claimed {
    dir: PathBuf,
    path: PathBuf,
}

impl Claimed {
    /// Put back at `src` without replacing anything that appeared there.
    fn restore(self, src: &Path) -> Result<()> {
        fs::hard_link(&self.path, src).with_context(|| {
            format!(
                "{} reappeared; claimed file left at {}",
                src.display(),
                self.path.display()
            )
        })?;
        fs::remove_file(&self.path)?;
        let _ = fs::remove_dir(&self.dir);
        Ok(())
    }

    /// Trash the claimed file; on failure put it back at `src`.
    fn trash_or_restore(self, src: &Path) -> Result<()> {
        match trash(&self.path) {
            Ok(()) => {
                let _ = fs::remove_dir(&self.dir);
                Ok(())
            }
            Err(e) => {
                self.restore(src)?;
                Err(e)
            }
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Archive {
        dest: String,
        sha256: String,
    },
    /// Content already archived (or planned) at `dest`; only trash locally.
    Dedup {
        dest: String,
        sha256: String,
    },
    Skip {
        reason: String,
    },
}

pub fn plan(cfg: &ArchiveConfig, known: &Manifest, now: u64) -> Result<Vec<Item>> {
    let min_age = u64::from(cfg.min_age_days) * DAY_SECS;
    let mut items = Vec::new();
    let mut planned_sha: HashMap<String, String> = HashMap::new();
    let mut planned_dest: HashSet<String> = HashSet::new();

    for dir in &cfg.sources {
        let mut entries = fs::read_dir(dir)
            .with_context(|| format!("read {}", dir.display()))?
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());

        for e in entries {
            let src = e.path();
            let skip = |size, reason: &str| Item {
                src: src.clone(),
                size,
                action: Action::Skip {
                    reason: reason.into(),
                },
                fp: None,
            };
            let Some(name) = e.file_name().to_str().map(String::from) else {
                items.push(skip(0, "non-UTF-8 name"));
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let meta = fs::symlink_metadata(&src)?;
            let size = meta.len();
            let rule = rules::first_match(&cfg.rules, &src, &name);
            let min_age = match &rule {
                Some(r) if r.action == RuleAction::Skip => {
                    items.push(skip(size, &r.to_string()));
                    continue;
                }
                Some(r) => r.min_age_days.map_or(min_age, |d| u64::from(d) * DAY_SECS),
                None => min_age,
            };
            if meta.is_dir() {
                items.push(skip(0, "directory (not supported yet)"));
                continue;
            }
            if !meta.is_file() {
                items.push(skip(0, "not a regular file"));
                continue;
            }
            if size == 0 {
                items.push(skip(size, "empty file"));
                continue;
            }
            if cfg.partial_suffixes.iter().any(|s| name.ends_with(s)) {
                items.push(skip(size, "download in progress"));
                continue;
            }
            let born = meta.created().ok().map(secs);
            let modified = secs(meta.modified()?);
            let age = now.saturating_sub(born.map_or(modified, |b| b.max(modified)));
            if age < min_age {
                let why = format!("too new ({}d < {}d)", age / DAY_SECS, min_age / DAY_SECS);
                items.push(skip(size, &why));
                continue;
            }

            let fp = Some(Fingerprint::of(&meta));
            let sha256 = sha256_file(&src)?;
            let existing = known
                .dest_of(&sha256)
                .map(String::from)
                .or_else(|| planned_sha.get(&sha256).cloned());
            let action = match existing {
                Some(dest) => Action::Dedup { dest, sha256 },
                None => {
                    let base = format!(
                        "{}/{}",
                        category(&name),
                        year_month(born.unwrap_or(modified))
                    );
                    let mut dest = format!("{base}/{name}");
                    // Same path, different content: keep the name, add a hash dir.
                    if planned_dest.contains(&dest) || known.sha_at(&dest).is_some() {
                        dest = format!("{base}/{}/{name}", &sha256[..8]);
                    }
                    planned_sha.insert(sha256.clone(), dest.clone());
                    planned_dest.insert(dest.clone());
                    Action::Archive { dest, sha256 }
                }
            };
            items.push(Item {
                src,
                size,
                action,
                fp,
            });
        }
    }
    Ok(items)
}

pub struct Opened {
    pub store: Store,
    /// All writers' entries for this archive.
    pub manifest: Manifest,
    /// This archive's local manifest; `None` while the archive is uninitialized.
    pub local: Option<PathBuf>,
}

/// Open the store, identify the archive, load its manifests (local + every
/// writer's mirror). `create` initializes an empty archive.
pub fn open(cfg: &Config, create: bool) -> Result<Opened> {
    let a = cfg.archive()?;
    let store = Store::open(a, &cfg.remote(&a.remote)?)?;
    let Some(id) = store.identify(create)? else {
        return Ok(Opened {
            store,
            manifest: Manifest::default(),
            local: None,
        });
    };
    let local = Manifest::local_file(&paths::state_dir(), &id);
    let mut text = Manifest::read_local(&local)?;
    text.push('\n');
    text += &store.cat(manifest::REMOTE_DIR)?.unwrap_or_default();
    Ok(Opened {
        store,
        manifest: Manifest::parse(&text),
        local: Some(local),
    })
}

#[derive(Default)]
struct Tally {
    archived: u64,
    deduped: u64,
    failed: u64,
    uploaded: u64,
    freed: u64,
    last_error: Option<String>,
}

impl Tally {
    fn error(&mut self, src: &Path, e: impl std::fmt::Display) {
        let msg = format!("{}: {e}", src.display());
        eprintln!("error: {msg}");
        self.last_error = Some(msg);
    }
}

pub fn run(cfg: &Config) -> Result<Run> {
    let a = cfg.archive()?;
    let remote = cfg.remote(&a.remote)?;
    let state_dir = paths::state_dir();
    let _lock = state::lock(&state_dir)?;
    let mut st = State::load(&state_dir)?;
    let started = state::now();

    if let Some(msg) = st.quota_spent(&remote, started) {
        let run = Run::skipped(Job::Archive, remote.name, started, msg);
        st.push(run.clone());
        st.save(&state_dir)?;
        return Ok(run);
    }

    let Opened {
        store,
        manifest: mut known,
        local,
    } = open(cfg, true)?;
    let local = local.context("archive not initialized")?;
    let mirror = format!(
        "{}/{}.jsonl",
        manifest::REMOTE_DIR,
        state::writer_id(&state_dir)?
    );
    let items = plan(a, &known, started)?;
    let host = host();
    let mut t = Tally::default();
    let mut quota_hit = false;
    let mut have: HashSet<String> = known.entries.iter().map(|e| e.dest.clone()).collect();

    // Record + trash, unless the file changed since it was planned and hashed.
    let mut commit = |item: &Item, dest: &str, sha256: &str, dedup: bool, t: &mut Tally| {
        let claimed = match item.claim(sha256) {
            Ok(Some(c)) => c,
            Ok(_) => {
                t.failed += 1;
                t.error(&item.src, "changed since plan; kept local");
                return anyhow::Ok(false);
            }
            Err(e) => {
                t.failed += 1;
                t.error(&item.src, format!("{e:#}"));
                return anyhow::Ok(false);
            }
        };
        let e = Entry {
            archived_at: state::now(),
            host: host.clone(),
            source: item.src.clone(),
            dest: dest.into(),
            sha256: sha256.into(),
            size: item.size,
            dedup,
        };
        if let Err(err) = Manifest::append_local(&local, &e) {
            claimed.restore(&item.src)?;
            return Err(err);
        }
        known.insert(e);
        match claimed.trash_or_restore(&item.src) {
            Ok(()) => t.freed += item.size,
            // Back at src; next run sees it as a duplicate and retries.
            Err(err) => t.error(&item.src, format!("trash: {err:#}")),
        }
        anyhow::Ok(true)
    };

    // Originals first: a duplicate is trashed only once its content is safe remotely.
    for item in &items {
        let Action::Archive { dest, sha256 } = &item.action else {
            continue;
        };
        if !item.unchanged() {
            t.error(&item.src, "changed since plan; skipped");
            continue;
        }
        if let Err(e) = store.upload(&item.src, dest) {
            let msg = format!("{e:#}");
            if is_upload_limit(&msg) {
                quota_hit = true;
                t.error(&item.src, msg);
                break;
            }
            // Keep going: an identical copy from an interrupted run still verifies.
            t.error(&item.src, msg);
        }
        match store.verify(&item.src, dest) {
            Ok(true) => {
                // Uploaded bytes count toward quota even if commit refuses.
                t.uploaded += item.size;
                have.insert(dest.clone());
                if commit(item, dest, sha256, false, &mut t)? {
                    t.archived += 1;
                }
            }
            Ok(false) => {
                t.failed += 1;
                t.error(&item.src, "remote copy does not match; kept local");
            }
            Err(e) => {
                t.failed += 1;
                t.error(&item.src, format!("verify: {e:#}"));
            }
        }
    }
    for item in &items {
        let Action::Dedup { dest, sha256 } = &item.action else {
            continue;
        };
        if !have.contains(dest) {
            continue; // original failed this run
        }
        // Manifest may be stale (remote object deleted): check the real copy.
        match store.verify(&item.src, dest) {
            Ok(true) => {
                if commit(item, dest, sha256, true, &mut t)? {
                    t.deduped += 1;
                }
            }
            Ok(false) => {
                t.failed += 1;
                t.error(
                    &item.src,
                    format!("archived copy {dest} missing or differs; kept local"),
                );
            }
            Err(e) => {
                t.failed += 1;
                t.error(&item.src, format!("verify: {e:#}"));
            }
        }
    }

    let text = Manifest::read_local(&local)?;
    if !text.is_empty()
        && let Err(e) = store.rcat(&mirror, text.as_bytes())
    {
        t.last_error = Some(format!("manifest sync: {e:#}"));
    }

    let outcome = match (quota_hit, t.failed, t.archived + t.deduped) {
        (true, ..) => Outcome::QuotaExhausted,
        (_, 0, _) if t.last_error.is_none() => Outcome::Success,
        (_, _, 0) if t.failed > 0 => Outcome::Failed,
        _ => Outcome::Partial,
    };
    let summary = format!(
        "archived {}, deduped {}, failed {}, freed {} bytes",
        t.archived, t.deduped, t.failed, t.freed
    );
    let run = Run {
        job: Job::Archive,
        started,
        finished: state::now(),
        remote: remote.name.into(),
        outcome,
        bytes_uploaded: t.uploaded,
        snapshot_id: None,
        message: Some(match t.last_error {
            Some(e) => format!("{summary}; last error: {e}"),
            None => summary,
        }),
    };
    st.push(run.clone());
    st.save(&state_dir)?;
    Ok(run)
}

/// Entries whose source name or archive path contains `query` (case-insensitive).
pub fn find<'a>(known: &'a Manifest, query: &str) -> Vec<&'a Entry> {
    let q = query.to_lowercase();
    known
        .entries
        .iter()
        .filter(|e| {
            e.dest.to_lowercase().contains(&q)
                || e.source.to_string_lossy().to_lowercase().contains(&q)
        })
        .collect()
}

/// Download `dest` into `to_dir`, verifying content against the manifest.
/// Downloads into a unique private temp dir inside `to_dir` (removed with
/// everything this call created) and publishes only a verified file, never
/// replacing an existing one.
pub fn get(store: &Store, known: &Manifest, dest: &str, to_dir: &Path) -> Result<PathBuf> {
    let Some(sha) = known.sha_at(dest) else {
        bail!("`{dest}` not in manifest; use `cloudy archive find`");
    };
    let name = dest.rsplit('/').next().unwrap_or(dest);
    let target = to_dir.join(name);
    ensure!(!target.exists(), "{} already exists", target.display());
    let tmp_dir = tempfile::Builder::new()
        .prefix(".cloudy-get-")
        .tempdir_in(to_dir)
        .context("create temp dir")?;
    let tmp = tmp_dir.path().join(name);
    store.download(dest, &tmp)?;
    ensure!(
        sha256_file(&tmp)? == sha,
        "downloaded {dest} does not match manifest hash"
    );
    // hard_link fails if target appeared meanwhile; rename would replace it.
    fs::hard_link(&tmp, &target).with_context(|| format!("publish {}", target.display()))?;
    Ok(target)
}

fn trash(path: &Path) -> Result<()> {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    // Finder method needs Automation permission; NSFileManager does not.
    #[cfg(target_os = "macos")]
    trash::macos::TrashContextExtMacos::set_delete_method(
        &mut ctx,
        trash::macos::DeleteMethod::NsFileManager,
    );
    ctx.delete(path).map_err(Into::into)
}

fn category(name: &str) -> &'static str {
    const TABLE: &[(&str, &[&str])] = &[
        (
            "Images",
            &[
                "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", "svg",
                "avif", "ico", "psd", "raw", "cr2", "nef", "dng",
            ],
        ),
        (
            "Videos",
            &["mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv"],
        ),
        (
            "Audio",
            &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "aiff"],
        ),
        (
            "Documents",
            &[
                "pdf", "doc", "docx", "odt", "rtf", "txt", "md", "pages", "epub", "djvu", "xls",
                "xlsx", "ods", "csv", "numbers", "ppt", "pptx", "odp", "key",
            ],
        ),
        (
            "Archives",
            &[
                "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "lz4",
            ],
        ),
        ("Installers", rules::INSTALLER_EXTS),
        (
            "Code",
            &[
                "json", "yaml", "yml", "toml", "xml", "html", "css", "js", "ts", "py", "rs", "go",
                "sh", "sql", "ipynb",
            ],
        ),
        ("Fonts", &["ttf", "otf", "woff", "woff2"]),
        ("Torrents", &["torrent"]),
    ];
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    ext.and_then(|ext| TABLE.iter().find(|(_, exts)| exts.contains(&ext.as_str())))
        .map_or("Other", |(cat, _)| cat)
}

/// `YYYY-MM` (UTC) for unix seconds. Civil-from-days, H. Hinnant.
fn year_month(secs: u64) -> String {
    let z = (secs / DAY_SECS) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Short host name (`LukserMacBook.local` → `LukserMacBook`).
fn host() -> String {
    let h = gethostname::gethostname().to_string_lossy().into_owned();
    h.split('.').next().unwrap_or(&h).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path, min_age_days: u32) -> ArchiveConfig {
        ArchiveConfig {
            remote: "g".into(),
            path: "Archive".into(),
            encrypt: false,
            password_command: None,
            sources: vec![dir.into()],
            min_age_days,
            partial_suffixes: vec![".part".into()],
            rules: Vec::new(),
        }
    }

    #[test]
    fn year_month_known_dates() {
        assert_eq!(year_month(0), "1970-01");
        assert_eq!(year_month(951_782_400), "2000-02"); // 2000-02-29
        assert_eq!(year_month(1_709_251_200), "2024-03"); // 2024-03-01
    }

    #[test]
    fn categories() {
        assert_eq!(category("a.PDF"), "Documents");
        assert_eq!(category("x.tar.gz"), "Archives");
        assert_eq!(category("noext"), "Other");
    }

    #[test]
    fn plan_skips_dedups_and_disambiguates() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(p.join("a.pdf"), "same").unwrap();
        fs::write(p.join("b.pdf"), "same").unwrap();
        fs::write(p.join("c.zip.part"), "x").unwrap();
        fs::write(p.join(".DS_Store"), "x").unwrap();
        fs::create_dir(p.join("folder")).unwrap();

        // Fresh files with min_age 0 are eligible; with 7 days they are not.
        let far_future = state::now() + 400 * DAY_SECS;
        let items = plan(&cfg(p, 7), &Manifest::default(), state::now()).unwrap();
        assert!(
            items
                .iter()
                .all(|i| matches!(i.action, Action::Skip { .. }))
        );

        let items = plan(&cfg(p, 0), &Manifest::default(), far_future).unwrap();
        let actions: Vec<_> = items.iter().map(|i| &i.action).collect();
        assert_eq!(items.len(), 4, "hidden file not listed");
        let Action::Archive { dest, sha256 } = actions[0] else {
            panic!("{actions:?}")
        };
        assert!(dest.starts_with("Documents/") && dest.ends_with("/a.pdf"));
        assert_eq!(
            actions[1],
            &Action::Dedup {
                dest: dest.clone(),
                sha256: sha256.clone()
            }
        );
        assert!(matches!(actions[2], Action::Skip { reason } if reason.contains("progress")));
        assert!(matches!(actions[3], Action::Skip { reason } if reason.contains("directory")));
    }

    #[test]
    fn plan_applies_rules() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(p.join("app.dmg"), "x").unwrap();
        fs::write(p.join("keep.torrent"), "x").unwrap();
        fs::write(p.join("old.pkg"), "x").unwrap();
        fs::create_dir_all(p.join("repo/.git")).unwrap();
        let mut c = cfg(p, 0);
        c.rules = vec![
            rules::Rule {
                name: Some("*.torrent".into()),
                contains: None,
                action: RuleAction::Skip,
                min_age_days: None,
            },
            rules::Rule {
                name: Some("*.pkg".into()),
                contains: None,
                action: RuleAction::Archive,
                min_age_days: Some(30),
            },
        ];
        let reason = |items: &[Item], n: &str| match &items
            .iter()
            .find(|i| i.src.ends_with(n))
            .unwrap()
            .action
        {
            Action::Skip { reason } => reason.clone(),
            a => format!("{a:?}"),
        };
        let items = plan(&c, &Manifest::default(), state::now()).unwrap();
        assert_eq!(reason(&items, "app.dmg"), "rule: name *.dmg");
        assert_eq!(reason(&items, "keep.torrent"), "rule: name *.torrent");
        assert_eq!(reason(&items, "repo"), "rule: contains .git");
        assert!(reason(&items, "old.pkg").starts_with("too new (0d < 30d)"));
        let later = state::now() + 31 * DAY_SECS;
        let items = plan(&c, &Manifest::default(), later).unwrap();
        assert!(reason(&items, "old.pkg").starts_with("Archive"));
    }

    #[test]
    fn modified_file_is_not_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.pdf");
        fs::write(&f, "v1").unwrap();
        let items = plan(&cfg(d.path(), 0), &Manifest::default(), state::now()).unwrap();
        assert!(items[0].unchanged());
        fs::write(&f, "v2").unwrap();
        assert!(!items[0].unchanged());
    }

    fn sha(i: &Item) -> String {
        match &i.action {
            Action::Archive { sha256, .. } | Action::Dedup { sha256, .. } => sha256.clone(),
            Action::Skip { .. } => panic!("skipped"),
        }
    }

    fn planned(d: &Path, name: &str, body: &str) -> Item {
        fs::write(d.join(name), body).unwrap();
        plan(&cfg(d, 0), &Manifest::default(), state::now())
            .unwrap()
            .into_iter()
            .find(|i| i.src.ends_with(name))
            .unwrap()
    }

    fn no_claim_dirs(d: &Path) -> bool {
        fs::read_dir(d).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".cloudy-claim")
        })
    }

    #[test]
    fn claim_takes_planned_version() {
        let d = tempfile::tempdir().unwrap();
        let item = planned(d.path(), "a.pdf", "v1");
        let c = item
            .claim(&sha(&item))
            .unwrap()
            .expect("unchanged file is claimed");
        assert!(!item.src.exists());
        assert_eq!(fs::read_to_string(&c.path).unwrap(), "v1");
        c.restore(&item.src).unwrap();
        assert_eq!(fs::read_to_string(&item.src).unwrap(), "v1");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_modified_file_and_puts_it_back() {
        let d = tempfile::tempdir().unwrap();
        let item = planned(d.path(), "a.pdf", "v1");
        fs::write(&item.src, "v2 longer").unwrap(); // in-place write: same inode
        assert!(item.claim(&sha(&item)).unwrap().is_none());
        assert_eq!(fs::read_to_string(&item.src).unwrap(), "v2 longer");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_replacement_and_leaves_it() {
        let d = tempfile::tempdir().unwrap();
        let item = planned(d.path(), "a.pdf", "v1");
        fs::remove_file(&item.src).unwrap();
        fs::write(&item.src, "v1").unwrap(); // new inode, same bytes
        assert!(item.claim(&sha(&item)).unwrap().is_none());
        assert_eq!(fs::read_to_string(&item.src).unwrap(), "v1");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claim_refuses_same_size_change_with_restored_mtime() {
        let d = tempfile::tempdir().unwrap();
        let item = planned(d.path(), "a.pdf", "v1");
        let mtime = fs::metadata(&item.src).unwrap().modified().unwrap();
        fs::write(&item.src, "v2").unwrap();
        fs::File::options()
            .write(true)
            .open(&item.src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(item.claim(&sha(&item)).unwrap().is_none());
        assert_eq!(fs::read_to_string(&item.src).unwrap(), "v2");
        assert!(no_claim_dirs(d.path()));
    }

    #[test]
    fn claims_never_collide() {
        let d = tempfile::tempdir().unwrap();
        let first = planned(d.path(), "a.pdf", "first");
        let c1 = first.claim(&sha(&first)).unwrap().unwrap();
        // Same name again while the first claim is still pending (orphaned).
        let second = planned(d.path(), "a.pdf", "second");
        let c2 = second.claim(&sha(&second)).unwrap().unwrap();
        assert_ne!(c1.dir, c2.dir);
        assert_eq!(fs::read_to_string(&c1.path).unwrap(), "first");
        assert_eq!(fs::read_to_string(&c2.path).unwrap(), "second");
    }

    #[test]
    fn restore_never_clobbers_new_file() {
        let d = tempfile::tempdir().unwrap();
        let item = planned(d.path(), "a.pdf", "v1");
        let c = item.claim(&sha(&item)).unwrap().unwrap();
        fs::write(&item.src, "new").unwrap();
        assert!(c.restore(&item.src).is_err());
        assert_eq!(fs::read_to_string(&item.src).unwrap(), "new");
    }

    #[test]
    fn failed_get_leaves_target_dir_untouched() {
        let d = tempfile::tempdir().unwrap();
        let store = crate::store::test_store(&d.path().join("remote"), true);
        let known = Manifest::parse(
            r#"{"archived_at":0,"host":"h","source":"/x","dest":"Docs/x.pdf","sha256":"ab","size":1}"#,
        );
        let out = d.path().join("out");
        fs::create_dir(&out).unwrap();
        // Former predictable temp name must survive a failed download.
        let bystander = out.join(format!(".x.pdf.cloudy-{}", std::process::id()));
        fs::write(&bystander, "keep").unwrap();
        assert!(get(&store, &known, "Docs/x.pdf", &out).is_err());
        let left: Vec<_> = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(left, vec![bystander]);
    }

    #[test]
    fn plan_disambiguates_taken_dest() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.pdf"), "new").unwrap();
        let first = plan(&cfg(d.path(), 0), &Manifest::default(), state::now()).unwrap();
        let Action::Archive { dest, .. } = &first[0].action else {
            panic!()
        };
        let known = Manifest::parse(&format!(
            r#"{{"archived_at":0,"host":"h","source":"/x","dest":"{dest}","sha256":"other","size":1}}"#
        ));
        let again = plan(&cfg(d.path(), 0), &known, state::now()).unwrap();
        let Action::Archive { dest: d2, sha256 } = &again[0].action else {
            panic!()
        };
        assert_eq!(
            d2,
            &dest.replace("/a.pdf", &format!("/{}/a.pdf", &sha256[..8]))
        );
    }
}
