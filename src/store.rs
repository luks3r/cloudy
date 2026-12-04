//! Archive file store on an rclone remote. Encrypted by default through an
//! on-the-fly rclone crypt layer; the obscured password reaches rclone via
//! `RCLONE_CRYPT_PASSWORD`, never argv or rclone.conf (ADR-0006).
//! All archive rclone I/O goes through here.

use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, anyhow, bail, ensure};

use crate::{config::ArchiveConfig, remote::RcloneRemote};

/// Archive identity marker (encrypted in crypt mode). Missing marker on a
/// non-empty archive = wrong password: rclone crypt silently skips names it
/// cannot decrypt. Its id also namespaces the local manifest.
const ID_FILE: &str = ".cloudy/archive-id";
const ID_PREFIX: &str = "cloudy-archive v1 ";
/// rclone exit codes for "directory not found" / "file not found".
const RCLONE_NOT_FOUND: [i32; 2] = [3, 4];

pub struct Store {
    /// Prefix for paths inside the archive, e.g. `:crypt,remote="gdrive:Archive":`.
    root: String,
    /// Underlying remote folder, e.g. `gdrive:Archive`.
    raw_root: String,
    /// Obscured crypt password; `None` = plaintext store.
    crypt_password: Option<String>,
    flags: &'static [&'static str],
}

impl Store {
    pub fn open(cfg: &ArchiveConfig, remote: &RcloneRemote) -> Result<Self> {
        let raw_root = format!("{}:{}", remote.name, cfg.path);
        let flags = remote.profile.limits().rclone_flags;
        let (root, crypt_password) = match (&cfg.encrypt, &cfg.password_command) {
            (true, Some(cmd)) => (
                format!(":crypt,remote=\"{raw_root}\":"),
                Some(obscure(&password(cmd)?)?),
            ),
            (true, None) => bail!("archive.encrypt needs archive.password_command"),
            (false, _) => (format!("{raw_root}/"), None),
        };
        Ok(Self {
            root,
            raw_root,
            crypt_password,
            flags,
        })
    }

    fn path(&self, rel: &str) -> String {
        format!("{}{rel}", self.root)
    }

    fn rclone(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
        let mut cmd = Command::new("rclone");
        cmd.args(self.flags).args(args);
        if let Some(pw) = &self.crypt_password {
            cmd.env("RCLONE_CRYPT_PASSWORD", pw);
        }
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("spawn rclone (is it on PATH?)")?;
        if let Some(data) = stdin {
            child.stdin.take().expect("piped").write_all(data)?;
        }
        Ok(child.wait_with_output()?)
    }

    fn rclone_ok(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<Output> {
        let out = self.rclone(args, stdin)?;
        ensure!(
            out.status.success(),
            "rclone {}: {}",
            args.first().unwrap_or(&""),
            last_line(&out.stderr)
        );
        Ok(out)
    }

    /// Archive id; doubles as key check. `create` initializes an empty
    /// archive; otherwise an empty archive yields `None`.
    pub fn identify(&self, create: bool) -> Result<Option<String>> {
        match self.cat(ID_FILE)? {
            Some(body) => match body.trim().strip_prefix(ID_PREFIX) {
                Some(id) if !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()) => {
                    Ok(Some(id.to_string()))
                }
                _ => bail!("unrecognized {ID_FILE} in {}", self.raw_root),
            },
            None if !self.raw_is_empty()? => bail!(
                "{} has data but no readable {ID_FILE}: wrong password, or not a cloudy archive",
                self.raw_root
            ),
            None if create => {
                let id = crate::state::random_hex(8)?;
                self.rcat(ID_FILE, format!("{ID_PREFIX}{id}\n").as_bytes())?;
                Ok(Some(id))
            }
            None => Ok(None),
        }
    }

    fn raw_is_empty(&self) -> Result<bool> {
        let out = self.rclone(&["lsf", "--max-depth", "1", &self.raw_root], None)?;
        match out.status.code() {
            Some(0) => Ok(out.stdout.is_empty()),
            Some(c) if RCLONE_NOT_FOUND.contains(&c) => Ok(true),
            _ => bail!("rclone lsf: {}", last_line(&out.stderr)),
        }
    }

    /// Upload; never overwrites an existing different file (`--immutable`).
    pub fn upload(&self, local: &Path, rel: &str) -> Result<()> {
        let src = local.to_str().context("non-UTF-8 path")?;
        self.rclone_ok(&["copyto", "--immutable", src, &self.path(rel)], None)
            .map(drop)
    }

    /// Compare a local file with the remote object at `rel` (hash; for crypt,
    /// the re-encrypted local data against the stored ciphertext). Names may
    /// differ (dedup): the check runs on a symlink named like the remote.
    /// `Ok(false)` = mismatch or missing remote; `Err` = check could not run.
    pub fn verify(&self, local: &Path, rel: &str) -> Result<bool> {
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        let tmp = tempfile::tempdir().context("create verify tempdir")?;
        let link = tmp.path().join(name);
        std::os::unix::fs::symlink(std::path::absolute(local)?, &link)?;
        let src = link.to_str().context("non-UTF-8 path")?;
        let check = if self.crypt_password.is_some() {
            "cryptcheck"
        } else {
            "check"
        };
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
                src,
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
            anyhow!(
                "rclone {check} {what} ({}): {}",
                out.status,
                last_line(&out.stderr)
            )
        };
        match marks.as_slice() {
            ["! "] => Err(fail("error")),
            ["= "] if out.status.success() => Ok(true),
            ["* "] | ["+ "] => Ok(false),
            _ => Err(fail("gave no result")),
        }
    }

    pub fn download(&self, rel: &str, local: &Path) -> Result<()> {
        let dst = local.to_str().context("non-UTF-8 path")?;
        self.rclone_ok(&["copyto", &self.path(rel), dst], None)
            .map(drop)
    }

    /// File or directory contents (directories are concatenated); `None` if absent.
    pub fn cat(&self, rel: &str) -> Result<Option<String>> {
        let out = self.rclone(&["cat", &self.path(rel)], None)?;
        match out.status.code() {
            Some(0) => Ok(Some(String::from_utf8(out.stdout)?)),
            Some(c) if RCLONE_NOT_FOUND.contains(&c) => Ok(None),
            _ => bail!("rclone cat {rel}: {}", last_line(&out.stderr)),
        }
    }

    pub fn rcat(&self, rel: &str, data: &[u8]) -> Result<()> {
        self.rclone_ok(&["rcat", &self.path(rel)], Some(data))
            .map(drop)
    }
}

fn last_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .last()
        .unwrap_or("")
        .to_string()
}

fn password(cmd: &str) -> Result<String> {
    let out = Command::new("sh")
        .args(["-c", cmd])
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
        .to_string();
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
    writeln!(child.stdin.take().expect("piped"), "{pw}")?;
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "rclone obscure failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

/// Real rclone against a `:local:` connection-string remote (no rclone.conf).
#[cfg(test)]
pub fn test_store(root: &Path, encrypt: bool) -> Store {
    let cfg = ArchiveConfig {
        remote: "x".into(),
        path: root.to_str().unwrap().into(),
        encrypt,
        password_command: Some("echo test-password".into()),
        sources: vec![],
        min_age_days: 0,
        partial_suffixes: vec![],
        rules: vec![],
    };
    let remote = RcloneRemote {
        name: ":local",
        profile: crate::remote::Profile::Gdrive,
    };
    Store::open(&cfg, &remote).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn store(root: &Path, encrypt: bool) -> Store {
        test_store(root, encrypt)
    }

    fn check_verify(encrypt: bool) {
        let d = tempfile::tempdir().unwrap();
        let s = store(&d.path().join("remote"), encrypt);
        let write = |name: &str, body: &str| {
            let p = d.path().join(name);
            fs::write(&p, body).unwrap();
            p
        };
        s.upload(&write("a.pdf", "same"), "Docs/a.pdf").unwrap();

        // Different basename, same content: matches.
        assert!(s.verify(&write("b.pdf", "same"), "Docs/a.pdf").unwrap());
        // Same size, different content: mismatch.
        assert!(!s.verify(&write("c.pdf", "samf"), "Docs/a.pdf").unwrap());
        // Missing file, missing dir: not verified, not an error.
        assert!(!s.verify(&d.path().join("b.pdf"), "Docs/gone.pdf").unwrap());
        assert!(!s.verify(&d.path().join("b.pdf"), "Nope/gone.pdf").unwrap());
    }

    #[test]
    fn verify_plaintext() {
        check_verify(false);
    }

    #[test]
    fn verify_encrypted() {
        check_verify(true);
    }

    #[test]
    fn verify_reports_execution_errors() {
        let d = tempfile::tempdir().unwrap();
        let s = store(&d.path().join("remote"), false);
        let f = d.path().join("a.pdf");
        fs::write(&f, "x").unwrap();
        // Unknown backend: rclone cannot run the check at all.
        let broken = Store {
            root: ":nosuchbackend:/x/".into(),
            ..s
        };
        assert!(broken.verify(&f, "a.pdf").is_err());
    }

    #[test]
    fn verify_reports_read_errors_not_mismatch() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let s = store(&d.path().join("remote"), false);
        let f = d.path().join("a.pdf");
        fs::write(&f, "x").unwrap();
        s.upload(&f, "Docs/a.pdf").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        let r = s.verify(&f, "Docs/a.pdf");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.is_err(), "{r:?}");
    }

    #[test]
    fn identify_detects_wrong_password() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("remote");
        let id = store(&root, true).identify(true).unwrap().unwrap();
        assert_eq!(store(&root, true).identify(false).unwrap(), Some(id));
        let mut wrong = store(&root, true);
        wrong.crypt_password = Some(obscure("other").unwrap());
        assert!(wrong.identify(false).is_err());
    }
}
