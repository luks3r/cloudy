//! Archive file store on an rclone remote. Encrypted by default through an
//! on-the-fly rclone crypt layer; the obscured password reaches rclone via
//! `RCLONE_CRYPT_PASSWORD`, never argv or rclone.conf (ADR-0006).
//! All archive rclone I/O goes through here.

use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{config::ArchiveConfig, remote::RcloneRemote};

/// Encrypted canary. Missing canary on a non-empty archive = wrong password:
/// rclone crypt silently skips names it cannot decrypt.
const KEY_CHECK: &str = ".cloudy/key-check";
const KEY_CHECK_BODY: &str = "cloudy archive key check v1\n";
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

    /// Verify the archive key. `create` writes the canary into an empty archive.
    pub fn check_key(&self, create: bool) -> Result<()> {
        if self.crypt_password.is_none() {
            return Ok(());
        }
        match self.cat(KEY_CHECK)? {
            Some(body) if body == KEY_CHECK_BODY => Ok(()),
            Some(_) => bail!("archive key check has unexpected content"),
            None if !self.raw_is_empty()? => bail!(
                "archive at {} has data but key check failed: wrong password?",
                self.raw_root
            ),
            None if create => self.rcat(KEY_CHECK, KEY_CHECK_BODY.as_bytes()),
            None => Ok(()),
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

    /// Compare local file with its remote copy (hash; for crypt, hash of the
    /// re-encrypted local data against the stored ciphertext).
    pub fn verify(&self, local: &Path, rel: &str) -> Result<bool> {
        let src = local.to_str().context("non-UTF-8 path")?;
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        ensure!(
            local.file_name().and_then(|n| n.to_str()) == Some(name),
            "verify needs matching file names"
        );
        let check = if self.crypt_password.is_some() {
            "cryptcheck"
        } else {
            "check"
        };
        let out = self.rclone(&[check, "--one-way", src, &self.path(dir)], None)?;
        Ok(out.status.success())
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
