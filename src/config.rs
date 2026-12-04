//! Typed config loaded from TOML. Shape mirrored by `examples/config.toml`;
//! the HM module generates the same file (ADR-0003).

use std::{collections::BTreeMap, path::Path, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::remote::{Profile, RcloneRemote};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub remotes: BTreeMap<String, RemoteConfig>,
    pub backup: BackupConfig,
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

fn default_pack_size_mib() -> u32 {
    64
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
        if !self.remotes.contains_key(&self.backup.remote) {
            bail!("backup.remote `{}` not in [remotes]", self.backup.remote);
        }
        ensure!(!self.backup.paths.is_empty(), "backup.paths is empty");
        for p in &self.backup.paths {
            ensure!(p.is_absolute(), "backup path not absolute: {}", p.display());
        }
        Ok(())
    }

    pub fn backup_remote(&self) -> RcloneRemote<'_> {
        let r = &self.remotes[&self.backup.remote];
        RcloneRemote {
            name: &r.rclone_remote,
            profile: r.profile,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let cfg = Config::parse(include_str!("../examples/config.toml")).unwrap();
        assert_eq!(cfg.backup_remote().profile, Profile::Gdrive);
    }

    #[test]
    fn unknown_remote_rejected() {
        let text = include_str!("../examples/config.toml").replace(
            "remote = \"gdrive\"           # key",
            "remote = \"nope\" # key",
        );
        assert!(Config::parse(&text).is_err());
    }
}
