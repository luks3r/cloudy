//! rclone: provider flags, and the archive store (`ArchiveStore`).
//!
//! The store is encrypted by default through an on-the-fly rclone crypt
//! layer; the obscured password (and salt) reach rclone via
//! `RCLONE_CRYPT_PASSWORD{,2}`, never argv or rclone.conf (ADR-0006). All
//! archive rclone IO goes through here, the mount included.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, ExitStatus, Output, Stdio},
};

use anyhow::{Context, Result, ensure};
use cloudy_core::{
    config::{ArchiveConfig, Encryption},
    ports::{ArchiveStore, Comparison, Listed, StoreError},
    remote::Profile,
    types::{ArchiveId, ArchivePath, Invalid, Sha256, ShellCommand, WriterId},
};
use sha2::Digest;

use serde::Deserialize;

use crate::{
    state_file::random_hex,
    ui::{Transfer, Ui},
};

/// Flags for every rclone call to this provider (ADR-0001: quirks are data).
pub const fn flags(profile: Profile) -> &'static [&'static str] {
    match profile {
        // Drive: 750 GB/day upload cap; fail fast instead of retrying forever.
        Profile::Gdrive => &["--drive-stop-on-upload-limit", "--tpslimit", "10"],
        // Proton: reverse-engineered API, keep request rate low.
        Profile::ProtonDrive => &["--tpslimit", "4"],
    }
}

/// Heuristic: rclone surfaces Drive's daily cap as a 403 rate-limit error
/// mentioning upload limits.
pub fn is_upload_limit(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("upload limit") || s.contains("uploadlimitexceeded")
}

/// Archive identity marker (encrypted in crypt mode). Missing marker on a
/// non-empty archive = wrong password: rclone crypt silently skips names it
/// cannot decrypt. Its id also names the local journal.
const ID_FILE: &str = ".cloudy/archive-id";
const ID_PREFIX: &str = "cloudy-archive v1 ";
/// One manifest mirror per machine: `<writer-id>.jsonl`.
const MIRROR_DIR: &str = ".cloudy/manifests";
/// rclone exit codes for "directory not found" / "file not found".
const RCLONE_NOT_FOUND: [i32; 2] = [3, 4];

/// The archive as rclone sees it: the decrypted namespace and the keys.
/// Shared by the store and the mount.
pub struct ArchiveRemote {
    /// Namespace root, e.g. `:crypt,remote="gdrive:Archive":`.
    pub namespace: String,
    /// Underlying remote folder, e.g. `gdrive:Archive`.
    raw_root: String,
    /// Obscured crypt password and salt; `None` = plaintext.
    crypt: Option<(String, Option<String>)>,
    flags: &'static [&'static str],
}

impl ArchiveRemote {
    pub fn open(cfg: &ArchiveConfig) -> Result<Self> {
        let raw_root = format!("{}:{}", cfg.remote.rclone_remote, cfg.path);
        let (namespace, crypt) = match &cfg.encryption {
            Encryption::Crypt {
                password_command,
                salt_command,
            } => (
                format!(":crypt,remote=\"{raw_root}\":"),
                Some((
                    obscure(&password(password_command)?)?,
                    salt_command
                        .as_ref()
                        .map(|c| password(c).and_then(|s| obscure(&s)))
                        .transpose()?,
                )),
            ),
            Encryption::Plain => (format!("{raw_root}/"), None),
        };
        Ok(Self {
            namespace,
            raw_root,
            crypt,
            flags: flags(cfg.remote.profile),
        })
    }

    /// `rclone` with provider flags and crypt keys in the environment.
    pub fn command(&self) -> Command {
        let mut cmd = Command::new("rclone");
        cmd.args(self.flags);
        if let Some((pw, salt)) = &self.crypt {
            cmd.env("RCLONE_CRYPT_PASSWORD", pw);
            if let Some(salt) = salt {
                cmd.env("RCLONE_CRYPT_PASSWORD2", salt);
            }
        }
        cmd
    }
}

pub struct RcloneStore {
    remote: ArchiveRemote,
    /// Prefix for paths inside cloudy's part of the archive, e.g.
    /// `:crypt,remote="gdrive:Archive":Downloads/`.
    root: String,
    /// Shows upload progress; `None` uploads silently.
    ui: Option<Ui>,
}

impl RcloneStore {
    pub fn open(cfg: &ArchiveConfig) -> Result<Self> {
        let remote = ArchiveRemote::open(cfg)?;
        let root = match &cfg.prefix {
            Some(p) => format!("{}{p}/", remote.namespace),
            None => remote.namespace.clone(),
        };
        Ok(Self {
            remote,
            root,
            ui: None,
        })
    }

    /// Report upload progress through `ui`.
    pub fn reporting(mut self, ui: Ui) -> Self {
        self.ui = Some(ui);
        self
    }

    fn path(&self, rel: &str) -> String {
        format!("{}{rel}", self.root)
    }

    fn rclone(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output, StoreError> {
        let mut cmd = self.remote.command();
        cmd.args(args);
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let io = |e: std::io::Error| StoreError::Failed(format!("rclone: {e}"));
        let mut child = cmd
            .spawn()
            .map_err(|e| StoreError::Failed(format!("spawn rclone (is it on PATH?): {e}")))?;
        if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(data).map_err(io)?;
        }
        child.wait_with_output().map_err(io)
    }

    fn rclone_ok(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<(), StoreError> {
        let out = self.rclone(args, stdin)?;
        failure(args, out.status, &stderr_text(&out))
    }

    /// A transfer: with a `ui`, rclone's JSON log is read live for its
    /// stats; other log lines become the error text.
    fn transfer(&self, args: &[&str]) -> Result<(), StoreError> {
        let Some(ui) = &self.ui else {
            return self.rclone_ok(args, None);
        };
        let mut cmd = self.remote.command();
        cmd.args(args)
            .args([
                "--use-json-log",
                "--stats",
                "1s",
                "--stats-log-level",
                "NOTICE",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let io = |e: std::io::Error| StoreError::Failed(format!("rclone: {e}"));
        let mut child = cmd
            .spawn()
            .map_err(|e| StoreError::Failed(format!("spawn rclone (is it on PATH?): {e}")))?;
        let mut text = String::new();
        if let Some(stderr) = child.stderr.take() {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                match serde_json::from_str::<LogLine>(&line) {
                    Ok(LogLine { stats: Some(s), .. }) => ui.transfer(&Transfer {
                        done: s.bytes,
                        total: s.total_bytes,
                        files: None,
                        eta: s.eta,
                    }),
                    Ok(LogLine { msg, .. }) => text.push_str(msg.trim()),
                    Err(_) => text.push_str(&line),
                }
                text.push('\n');
            }
        }
        failure(args, child.wait().map_err(io)?, &text)
    }

    /// File contents; `None` if absent.
    fn cat(&self, rel: &str) -> Result<Option<String>, StoreError> {
        let out = self.rclone(&["cat", &self.path(rel)], None)?;
        match out.status.code() {
            Some(0) => String::from_utf8(out.stdout)
                .map(Some)
                .map_err(|_| StoreError::Failed(format!("{rel} is not UTF-8"))),
            Some(c) if RCLONE_NOT_FOUND.contains(&c) => Ok(None),
            _ => Err(StoreError::Failed(format!(
                "rclone cat {rel}: {}",
                last_line(&stderr_text(&out))
            ))),
        }
    }

    /// File names directly in `dir`; empty if the dir is absent.
    fn file_names(&self, remote_dir: &str) -> Result<Vec<String>, StoreError> {
        let out = self.rclone(
            &["lsf", "--files-only", "--max-depth", "1", remote_dir],
            None,
        )?;
        match out.status.code() {
            Some(0) => Ok(String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(String::from)
                .collect()),
            Some(c) if RCLONE_NOT_FOUND.contains(&c) => Ok(Vec::new()),
            _ => Err(StoreError::Failed(format!(
                "rclone lsf: {}",
                last_line(&stderr_text(&out))
            ))),
        }
    }

    fn check_verb(&self) -> &'static str {
        if self.remote.crypt.is_some() {
            "cryptcheck"
        } else {
            "check"
        }
    }

    /// Every local file must have an equal copy under `dest`; extra remote
    /// files do not matter (`--one-way`). Symlinks are not followed: plan
    /// refuses folders holding them, and the claim's tree check catches any
    /// that appear later.
    fn compare_folder(&self, local: &Path, dest: &ArchivePath) -> Result<Comparison, StoreError> {
        let check = self.check_verb();
        let out = self.rclone(
            &[
                check,
                "--one-way",
                "--combined",
                "-",
                utf8(local)?,
                &self.path(dest.as_str()),
            ],
            None,
        )?;
        let report = String::from_utf8_lossy(&out.stdout);
        let marks: Vec<&str> = report.lines().filter_map(|l| l.get(..2)).collect();
        let fail = |what: &str| {
            StoreError::Failed(format!(
                "rclone {check} {what} ({}): {}",
                out.status,
                last_line(&stderr_text(&out))
            ))
        };
        let count = |m: &str| marks.iter().filter(|&&x| x == m).count();
        if count("! ") > 0 {
            Err(fail("error"))
        } else if marks.is_empty() {
            Err(fail("gave no result"))
        } else if count("= ") == marks.len() && out.status.success() {
            Ok(Comparison::Match)
        } else if count("+ ") == marks.len() {
            Ok(Comparison::Missing)
        } else {
            // Some differ, or some missing (an interrupted upload).
            Ok(Comparison::Differ)
        }
    }

    /// Whether `dir` lists nothing (or does not exist).
    fn is_empty(&self, dir: &str) -> Result<bool, StoreError> {
        let out = self.rclone(&["lsf", "--max-depth", "1", dir], None)?;
        match out.status.code() {
            Some(0) => Ok(out.stdout.is_empty()),
            Some(c) if RCLONE_NOT_FOUND.contains(&c) => Ok(true),
            _ => Err(StoreError::Failed(format!(
                "rclone lsf: {}",
                last_line(&stderr_text(&out))
            ))),
        }
    }
}

impl ArchiveStore for RcloneStore {
    /// Without a marker: rclone crypt silently hides names it cannot
    /// decrypt, so a wrong key shows an empty namespace over a non-empty
    /// folder. Data in cloudy's own folder without a marker is not ours.
    fn identify(&self, create: bool) -> Result<Option<ArchiveId>, StoreError> {
        let raw = &self.remote.raw_root;
        match self.cat(ID_FILE)? {
            Some(body) => body
                .trim()
                .strip_prefix(ID_PREFIX)
                .and_then(|id| id.parse().ok())
                .map(Some)
                .ok_or_else(|| StoreError::Failed(format!("unrecognized {ID_FILE} in {raw}"))),
            None if self.remote.crypt.is_some()
                && self.is_empty(&self.remote.namespace)?
                && !self.is_empty(raw)? =>
            {
                Err(StoreError::WrongKey(raw.clone()))
            }
            None if !self.is_empty(&self.root)? => Err(StoreError::WrongKey(self.root.clone())),
            None if create => {
                let hex =
                    random_hex(8).map_err(|e| StoreError::Failed(format!("random id: {e}")))?;
                let id: ArchiveId = hex
                    .parse()
                    .map_err(|e: Invalid| StoreError::Failed(e.to_string()))?;
                self.rclone_ok(
                    &["rcat", &self.path(ID_FILE)],
                    Some(format!("{ID_PREFIX}{id}\n").as_bytes()),
                )?;
                Ok(Some(id))
            }
            None => Ok(None),
        }
    }

    fn upload(&self, local: &Path, dest: &ArchivePath) -> Result<(), StoreError> {
        let src = utf8(local)?;
        let to = self.path(dest.as_str());
        if local.is_dir() {
            // Resumable: files already there and equal are skipped.
            self.transfer(&["copy", "--immutable", "--create-empty-src-dirs", src, &to])
        } else {
            self.transfer(&["copyto", "--immutable", src, &to])
        }
    }

    /// Hash check; for crypt, the re-encrypted local data against the stored
    /// ciphertext. Names may differ (dedup): the check runs on a symlink
    /// named like the remote object.
    fn compare(&self, local: &Path, dest: &ArchivePath) -> Result<Comparison, StoreError> {
        if local.is_dir() {
            return self.compare_folder(local, dest);
        }
        let (dir, name) = dest.split();
        let fail = |e: std::io::Error| StoreError::Failed(format!("prepare check: {e}"));
        let tmp = tempfile::tempdir().map_err(fail)?;
        let link = tmp.path().join(name);
        std::os::unix::fs::symlink(std::path::absolute(local).map_err(fail)?, &link)
            .map_err(fail)?;
        let check = self.check_verb();
        // `--combined -`: one line per file on stdout: `= ` match, `* ` differ,
        // `+ ` missing on remote, `! ` error. Exit code and stderr summary
        // can't tell differences from errors ("0 differences found" + errors).
        let out = self.rclone(
            &[
                check,
                "--one-way",
                "--copy-links",
                "--combined",
                "-",
                utf8(&link)?,
                &self.path(dir),
            ],
            None,
        )?;
        let report = String::from_utf8_lossy(&out.stdout);
        let marks: Vec<&str> = report
            .lines()
            .filter(|l| l.get(2..) == Some(name))
            .filter_map(|l| l.get(..2))
            .collect();
        let fail = |what: &str| {
            StoreError::Failed(format!(
                "rclone {check} {what} ({}): {}",
                out.status,
                last_line(&stderr_text(&out))
            ))
        };
        match marks.as_slice() {
            ["! "] => Err(fail("error")),
            ["= "] if out.status.success() => Ok(Comparison::Match),
            ["* "] => Ok(Comparison::Differ),
            ["+ "] => Ok(Comparison::Missing),
            _ => Err(fail("gave no result")),
        }
    }

    fn download(&self, dest: &ArchivePath, local: &Path, folder: bool) -> Result<(), StoreError> {
        let (from, to) = (self.path(dest.as_str()), utf8(local)?);
        if folder {
            self.rclone_ok(&["copy", "--create-empty-src-dirs", &from, to], None)
        } else {
            self.rclone_ok(&["copyto", &from, to], None)
        }
    }

    fn list(&self, dir: &ArchivePath) -> Result<Vec<Listed>, StoreError> {
        let out = self.rclone(
            &[
                "lsf",
                "--format",
                "tsp",
                "--separator",
                "/",
                "--time-format",
                "unix",
                &self.path(dir.as_str()),
            ],
            None,
        )?;
        failure(&["lsf"], out.status, &stderr_text(&out))?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(parse_lsf)
            .collect())
    }

    fn read(&self, path: &ArchivePath, out: &mut dyn Write) -> Result<Sha256, StoreError> {
        let mut cmd = self.remote.command();
        cmd.args(["cat", &self.path(path.as_str())])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let io = |e: std::io::Error| StoreError::Failed(format!("rclone cat: {e}"));
        let mut child = cmd
            .spawn()
            .map_err(|e| StoreError::Failed(format!("spawn rclone (is it on PATH?): {e}")))?;
        // Drain stderr alongside, so a chatty rclone cannot block on it.
        let stderr = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                text
            })
        });
        let mut hash = sha2::Sha256::new();
        // Dropping the pipe on a write error stops rclone (EPIPE).
        let copied = child.stdout.take().map_or(Ok(()), |mut pipe| {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                match pipe.read(&mut buf)? {
                    0 => return out.flush(),
                    n => {
                        let chunk = buf.get(..n).unwrap_or_default();
                        hash.update(chunk);
                        out.write_all(chunk)?;
                    }
                }
            }
        });
        let status = child.wait().map_err(io)?;
        let err = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
        failure(&["cat"], status, &err)?;
        copied.map_err(io)?;
        Ok(Sha256::from_bytes(hash.finalize().into()))
    }

    fn mirrors(&self) -> Result<Vec<String>, StoreError> {
        let mut docs = Vec::new();
        for name in self.file_names(&self.path(MIRROR_DIR))? {
            if let Some(doc) = self.cat(&format!("{MIRROR_DIR}/{name}"))? {
                docs.push(doc);
            }
        }
        Ok(docs)
    }

    fn put_mirror(&self, writer: &WriterId, jsonl: &str) -> Result<(), StoreError> {
        let path = self.path(&format!("{MIRROR_DIR}/{writer}.jsonl"));
        self.rclone_ok(&["rcat", &path], Some(jsonl.as_bytes()))
    }
}

/// One `lsf --format tsp --separator /` line: `<unix mtime>/<size>/<name>`,
/// folders with a trailing `/` (size -1). Names cannot hold `/`.
fn parse_lsf(line: &str) -> Option<Listed> {
    let mut parts = line.splitn(3, '/');
    let modified = parts.next()?.parse().ok()?;
    let size: i64 = parts.next()?.parse().ok()?;
    let rest = parts.next()?;
    let (name, folder) = rest.strip_suffix('/').map_or((rest, false), |n| (n, true));
    (!name.is_empty()).then(|| Listed {
        name: name.to_owned(),
        folder,
        size: u64::try_from(size).unwrap_or(0),
        modified,
    })
}

/// `Ok` on success, else the error named by rclone's last log line.
fn failure(args: &[&str], status: ExitStatus, err: &str) -> Result<(), StoreError> {
    if status.success() {
        return Ok(());
    }
    let msg = format!("rclone {}: {}", args.first().unwrap_or(&""), last_line(err));
    Err(if is_upload_limit(err) {
        StoreError::QuotaExhausted(msg)
    } else {
        StoreError::Failed(msg)
    })
}

/// One line of `rclone --use-json-log`; stats lines carry `stats`.
#[derive(Deserialize)]
struct LogLine {
    #[serde(default)]
    msg: String,
    stats: Option<Stats>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stats {
    bytes: u64,
    total_bytes: u64,
    eta: Option<u64>,
}

fn utf8(p: &Path) -> Result<&str, StoreError> {
    p.to_str()
        .ok_or_else(|| StoreError::Failed(format!("non-UTF-8 path {}", p.display())))
}

fn stderr_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn last_line(text: &str) -> &str {
    text.lines().last().unwrap_or("")
}

/// Run a password command; its stderr goes to ours (prompts, errors).
pub fn password(cmd: &ShellCommand) -> Result<String> {
    let out = Command::new("sh")
        .args(["-c", cmd.as_str()])
        .stderr(Stdio::inherit())
        .output()
        .context("run password_command")?;
    ensure!(
        out.status.success(),
        "password_command failed: {}",
        out.status
    );
    let pw = String::from_utf8(out.stdout)?
        .trim_end_matches(['\n', '\r'])
        .to_owned();
    ensure!(!pw.is_empty(), "password_command printed nothing");
    Ok(pw)
}

/// rclone's reversible obscuring, required for crypt passwords. Via stdin, not argv.
fn obscure(pw: &str) -> Result<String> {
    let mut child = Command::new("rclone")
        .args(["obscure", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("spawn rclone obscure")?;
    let mut stdin = child.stdin.take().context("rclone obscure stdin")?;
    writeln!(stdin, "{pw}")?;
    drop(stdin);
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "rclone obscure failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// Archive config for a `:local:` connection-string remote at `root` (no
/// rclone.conf), archiving `root`'s parent.
#[cfg(test)]
pub fn test_cfg(root: &Path, encrypt: bool) -> ArchiveConfig {
    use cloudy_core::{
        remote::Remote,
        types::{AbsPath, Days, NonEmpty},
    };
    ArchiveConfig {
        remote: Remote {
            key: "x".into(),
            rclone_remote: ":local".into(),
            profile: Profile::Gdrive,
        },
        path: root.to_str().unwrap().parse().unwrap(),
        encryption: if encrypt {
            Encryption::Crypt {
                password_command: "echo test-password".parse().unwrap(),
                salt_command: Some("echo test-salt".parse().unwrap()),
            }
        } else {
            Encryption::Plain
        },
        prefix: None,
        mount: None,
        sources: NonEmpty::try_from(vec![
            AbsPath::try_from(root.parent().unwrap().to_path_buf()).unwrap(),
        ])
        .unwrap(),
        min_age_days: Days(0),
        partial_suffixes: vec![],
        rules: vec![],
        links: false,
    }
}

/// Real rclone against a `:local:` remote at `root`.
#[cfg(test)]
pub fn test_store(root: &Path, encrypt: bool) -> RcloneStore {
    RcloneStore::open(&test_cfg(root, encrypt)).unwrap()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn dest(s: &str) -> ArchivePath {
        s.parse().unwrap()
    }

    #[test]
    fn detects_drive_upload_limit() {
        assert!(is_upload_limit(
            "Fatal error: googleapi: Error 403: User rate limit exceeded, Upload limit reached"
        ));
        assert!(!is_upload_limit("connection reset by peer"));
    }

    fn check_compare(encrypt: bool) {
        let d = tempfile::tempdir().unwrap();
        let s = test_store(&d.path().join("remote"), encrypt);
        let write = |name: &str, body: &str| {
            let p = d.path().join(name);
            fs::write(&p, body).unwrap();
            p
        };
        s.upload(&write("a.pdf", "same"), &dest("Docs/a.pdf"))
            .unwrap();
        // Different basename, same content: matches.
        assert_eq!(
            s.compare(&write("b.pdf", "same"), &dest("Docs/a.pdf"))
                .unwrap(),
            Comparison::Match
        );
        // Same size, different content: differs.
        assert_eq!(
            s.compare(&write("c.pdf", "samf"), &dest("Docs/a.pdf"))
                .unwrap(),
            Comparison::Differ
        );
        // Missing file, missing dir: not an error.
        assert_eq!(
            s.compare(&d.path().join("b.pdf"), &dest("Docs/gone.pdf"))
                .unwrap(),
            Comparison::Missing
        );
        assert_eq!(
            s.compare(&d.path().join("b.pdf"), &dest("Nope/gone.pdf"))
                .unwrap(),
            Comparison::Missing
        );
    }

    #[test]
    fn compare_plaintext() {
        check_compare(false);
    }

    #[test]
    fn compare_encrypted() {
        check_compare(true);
    }

    #[test]
    fn compare_reports_execution_errors() {
        let d = tempfile::tempdir().unwrap();
        let s = test_store(&d.path().join("remote"), false);
        let f = d.path().join("a.pdf");
        fs::write(&f, "x").unwrap();
        // Unknown backend: rclone cannot run the check at all.
        let broken = RcloneStore {
            root: ":nosuchbackend:/x/".into(),
            ..s
        };
        assert!(broken.compare(&f, &dest("Docs/a.pdf")).is_err());
    }

    #[test]
    fn compare_reports_read_errors_not_mismatch() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let s = test_store(&d.path().join("remote"), false);
        let f = d.path().join("a.pdf");
        fs::write(&f, "x").unwrap();
        s.upload(&f, &dest("Docs/a.pdf")).unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        let r = s.compare(&f, &dest("Docs/a.pdf"));
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.is_err(), "{r:?}");
    }

    #[test]
    fn identify_detects_wrong_password() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("remote");
        let id = test_store(&root, true).identify(true).unwrap().unwrap();
        assert_eq!(test_store(&root, true).identify(false).unwrap(), Some(id));
        let mut wrong = test_store(&root, true);
        wrong.remote.crypt = Some((obscure("other").unwrap(), None));
        assert!(matches!(
            wrong.identify(false),
            Err(StoreError::WrongKey(_))
        ));
    }

    fn check_folder(encrypt: bool) {
        let d = tempfile::tempdir().unwrap();
        let s = test_store(&d.path().join("remote"), encrypt);
        let src = d.path().join("proj");
        fs::create_dir_all(src.join("sub/empty")).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(src.join("sub/b.txt"), "b").unwrap();
        let to = dest("Folders/2026-01/proj");
        assert_eq!(s.compare(&src, &to).unwrap(), Comparison::Missing);
        s.upload(&src, &to).unwrap();
        assert_eq!(s.compare(&src, &to).unwrap(), Comparison::Match);
        // A second upload of the same tree is a no-op, not an error.
        s.upload(&src, &to).unwrap();
        fs::write(src.join("sub/b.txt"), "B").unwrap();
        assert_eq!(s.compare(&src, &to).unwrap(), Comparison::Differ);
        fs::write(src.join("sub/b.txt"), "b").unwrap();
        fs::write(src.join("new.txt"), "n").unwrap();
        assert_eq!(
            s.compare(&src, &to).unwrap(),
            Comparison::Differ,
            "partly missing"
        );

        let out = d.path().join("out");
        fs::remove_file(src.join("new.txt")).unwrap();
        s.download(&to, &out, true).unwrap();
        assert_eq!(fs::read_to_string(out.join("sub/b.txt")).unwrap(), "b");
        assert!(out.join("sub/empty").is_dir(), "empty folders kept");
    }

    #[test]
    fn folders_plaintext() {
        check_folder(false);
    }

    #[test]
    fn folders_encrypted() {
        check_folder(true);
    }

    #[test]
    fn prefix_shares_the_namespace_with_user_files() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("remote");
        let mut cfg = test_cfg(&root, true);
        // The user's own files in the archive.
        let user = RcloneStore::open(&cfg).unwrap();
        user.rclone_ok(&["rcat", &user.path("Photos/a.jpg")], Some(b"x"))
            .unwrap();
        assert!(matches!(user.identify(true), Err(StoreError::WrongKey(_))));

        cfg.prefix = Some("Downloads".parse().unwrap());
        let s = RcloneStore::open(&cfg).unwrap();
        let id = s.identify(true).unwrap().unwrap();
        assert_eq!(s.identify(false).unwrap(), Some(id));

        // Wrong salt: same password, nothing decrypts.
        cfg.encryption = Encryption::Crypt {
            password_command: "echo test-password".parse().unwrap(),
            salt_command: Some("echo other-salt".parse().unwrap()),
        };
        let wrong = RcloneStore::open(&cfg).unwrap();
        assert!(matches!(wrong.identify(true), Err(StoreError::WrongKey(_))));
    }

    #[test]
    fn mirrors_are_separate_documents() {
        let d = tempfile::tempdir().unwrap();
        let s = test_store(&d.path().join("remote"), true);
        assert!(s.mirrors().unwrap().is_empty());
        // An unterminated last line must not swallow the next machine's first.
        s.put_mirror(&"aa".parse().unwrap(), "{\"x\":1}").unwrap();
        s.put_mirror(&"bb".parse().unwrap(), "{\"y\":2}\n").unwrap();
        let mut docs = s.mirrors().unwrap();
        docs.sort();
        assert_eq!(docs, ["{\"x\":1}", "{\"y\":2}\n"]);
    }

    #[test]
    fn lists_and_reads_inside_archived_folders() {
        for encrypt in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = d.path().join("proj");
            fs::create_dir_all(src.join("sub")).unwrap();
            fs::write(src.join("README"), "hello").unwrap();
            fs::write(src.join("sub/n.txt"), "n").unwrap();
            let s = test_store(&d.path().join("remote"), encrypt);
            s.upload(&src, &dest("Folders/2026-01/proj")).unwrap();

            let mut top = s.list(&dest("Folders/2026-01/proj")).unwrap();
            top.sort_by(|a, b| a.name.cmp(&b.name));
            let shape: Vec<_> = top
                .iter()
                .map(|l| (l.name.as_str(), l.folder, l.size))
                .collect();
            assert_eq!(shape, [("README", false, 5), ("sub", true, 0)]);
            assert!(top.iter().all(|l| l.modified > 1_700_000_000));

            let mut out = Vec::new();
            let sha = s
                .read(&dest("Folders/2026-01/proj/sub/n.txt"), &mut out)
                .unwrap();
            assert_eq!(out, b"n");
            assert_eq!(sha, Sha256::from_bytes(sha2::Sha256::digest(b"n").into()));
            assert!(
                s.read(&dest("Folders/2026-01/proj/nope"), &mut Vec::new())
                    .is_err()
            );
            assert!(s.list(&dest("Nope")).is_err());
        }
    }

    #[test]
    fn lsf_lines() {
        assert_eq!(
            parse_lsf("1797209281/-1/sub/"),
            Some(Listed {
                name: "sub".into(),
                folder: true,
                size: 0,
                modified: 1_797_209_281
            })
        );
        assert_eq!(
            parse_lsf("5/3/a,b c.txt").map(|l| l.name),
            Some("a,b c.txt".into())
        );
        assert_eq!(parse_lsf("garbage"), None);
    }
}
