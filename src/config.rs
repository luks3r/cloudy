//! Typed config loaded from TOML. Shape mirrored by `examples/config.toml`;
//! the HM module generates the same file (ADR-0003).

use std::{collections::BTreeMap, path::Path, path::PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    remote::{Profile, RcloneRemote},
    rules::Rule,
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub remotes: BTreeMap<String, RemoteConfig>,
    pub backup: Option<BackupConfig>,
    pub archive: Option<ArchiveConfig>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    /// Remote name in rclone.conf, without the colon.
    pub rclone_remote: String,
    pub profile: Profile,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackupConfig {
    /// Key into `remotes`.
    pub remote: String,
    /// Repo folder inside the remote.
    pub repo_path: String,
    /// Shell command printing the restic password.
    pub password_command: String,
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_pack_size_mib")]
    pub pack_size_mib: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveConfig {
    /// Key into `remotes`.
    pub remote: String,
    /// Folder inside the remote.
    #[serde(default = "default_archive_path")]
    pub path: String,
    /// Encrypt names and contents with rclone crypt (ADR-0006).
    #[serde(default = "default_true")]
    pub encrypt: bool,
    /// Shell command printing the crypt password. Required when `encrypt`.
    pub password_command: Option<String>,
    /// Directories whose top-level files get archived.
    pub sources: Vec<PathBuf>,
    /// Files younger than this (by max of birth time and mtime) stay local.
    #[serde(default = "default_min_age_days")]
    pub min_age_days: u32,
    /// Suffixes of in-progress downloads; never archived.
    #[serde(default = "default_partial_suffixes")]
    pub partial_suffixes: Vec<String>,
    /// Checked before the built-in rules (`rules::builtin`); first match wins.
    #[serde(default)]
    pub rules: Vec<Rule>,
}

fn default_pack_size_mib() -> u32 {
    64
}
fn default_archive_path() -> String {
    "Archive".into()
}
fn default_true() -> bool {
    true
}
fn default_min_age_days() -> u32 {
    7
}
fn default_partial_suffixes() -> Vec<String> {
    [".part", ".crdownload", ".download", ".tmp", ".partial"]
        .map(String::from)
        .into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read config {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid config {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Self = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        if let Some(b) = &self.backup {
            self.remote(&b.remote)?;
            ensure!(!b.paths.is_empty(), "backup.paths is empty");
            for p in &b.paths {
                ensure!(p.is_absolute(), "backup path not absolute: {}", p.display());
            }
        }
        if let Some(a) = &self.archive {
            self.remote(&a.remote)?;
            ensure!(
                !a.encrypt || a.password_command.is_some(),
                "archive.encrypt needs archive.password_command"
            );
            ensure!(
                !a.path.contains('"'),
                "archive.path must not contain quotes"
            );
            ensure!(!a.sources.is_empty(), "archive.sources is empty");
            for r in &a.rules {
                r.validate()?;
            }
            for p in &a.sources {
                ensure!(
                    p.is_absolute(),
                    "archive source not absolute: {}",
                    p.display()
                );
            }
        }
        Ok(())
    }

    pub fn remote(&self, key: &str) -> Result<RcloneRemote<'_>> {
        let r = self
            .remotes
            .get(key)
            .ok_or_else(|| anyhow!("remote `{key}` not in [remotes]"))?;
        Ok(RcloneRemote {
            name: &r.rclone_remote,
            profile: r.profile,
        })
    }

    pub fn backup(&self) -> Result<&BackupConfig> {
        self.backup
            .as_ref()
            .ok_or_else(|| anyhow!("no [backup] section in config"))
    }

    pub fn archive(&self) -> Result<&ArchiveConfig> {
        self.archive
            .as_ref()
            .ok_or_else(|| anyhow!("no [archive] section in config"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../examples/config.toml");

    #[test]
    fn example_config_parses() {
        let cfg = Config::parse(EXAMPLE).unwrap();
        assert_eq!(
            cfg.remote(&cfg.backup().unwrap().remote).unwrap().profile,
            Profile::Gdrive
        );
        let a = cfg.archive().unwrap();
        assert!(a.encrypt);
        assert_eq!(a.min_age_days, 7);
        assert!(!a.rules.is_empty());
    }

    #[test]
    fn unknown_remote_rejected() {
        let text = EXAMPLE.replace("remote = \"gdrive\"", "remote = \"nope\"");
        assert!(Config::parse(&text).is_err());
    }

    #[test]
    fn encrypt_requires_password() {
        let text = "[remotes.g]\nrclone_remote = \"g\"\nprofile = \"gdrive\"\n\
                    [archive]\nremote = \"g\"\nsources = [\"/tmp\"]\n";
        assert!(Config::parse(text).is_err());
        let plain = format!("{text}encrypt = false\n");
        assert!(Config::parse(&plain).is_ok());
    }
}
