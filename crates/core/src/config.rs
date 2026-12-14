//! Config schema. The TOML shape (`Raw*`, mirrored by
//! `examples/config.toml`, written by the HM module: ADR-0003) is parsed
//! into checked types: remotes are resolved, encryption is an enum that
//! carries its password command, lists that must not be empty are
//! `NonEmpty`. A `Config` that exists is fully valid.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    error::Error,
    remote::{Profile, Remote},
    rules::Rule,
    types::{
        AbsPath, Days, Host, Invalid, NonEmpty, PackSizeMib, RelPath, RemoteDir, RepoPath,
        Retention, ShellCommand,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "RawConfig", into = "RawConfig")]
pub struct Config {
    /// This machine's name; the CLI falls back to the short hostname.
    pub host: Option<Host>,
    pub backup: Option<BackupConfig>,
    pub archive: Option<ArchiveConfig>,
    pub setup: Option<SetupConfig>,
    remotes: BTreeMap<String, RemoteConfig>,
}

impl Config {
    /// rclone remotes the jobs use, each once.
    pub fn remotes(&self) -> Vec<&Remote> {
        let mut out: Vec<&Remote> = Vec::new();
        let used = self.backup.as_ref().map(|b| &b.remote);
        for r in used
            .into_iter()
            .chain(self.archive.as_ref().map(|a| &a.remote))
        {
            if !out.iter().any(|o| o.rclone_remote == r.rclone_remote) {
                out.push(r);
            }
        }
        out
    }

    pub fn backup(&self) -> Result<&BackupConfig, Error> {
        self.backup.as_ref().ok_or(Error::MissingSection("backup"))
    }

    pub fn archive(&self) -> Result<&ArchiveConfig, Error> {
        self.archive
            .as_ref()
            .ok_or(Error::MissingSection("archive"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    /// Remote name in rclone.conf, without the colon.
    pub rclone_remote: String,
    pub profile: Profile,
}

#[derive(Debug, Clone)]
pub struct BackupConfig {
    pub remote: Remote,
    /// Folder of the repository; `{host}` makes it per machine.
    pub repo_path: RepoPath,
    pub password_command: ShellCommand,
    pub paths: NonEmpty<AbsPath>,
    pub excludes: Vec<String>,
    /// restic exclude files, read at run time (editable without a rebuild).
    pub exclude_files: Vec<AbsPath>,
    /// A folder holding a file of this name is skipped (`pyvenv.cfg`).
    pub exclude_if_present: Vec<String>,
    pub exclude_markers: Vec<ExcludeMarker>,
    pub tags: Vec<String>,
    pub pack_size_mib: PackSizeMib,
    pub maintenance: Maintenance,
}

/// Folders found at run time: a folder holding `marker` loses its
/// `exclude` subfolders (Unity: `ProjectSettings/ProjectVersion.txt` →
/// `Library`, `Temp`, `Logs`, `obj`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExcludeMarker {
    pub marker: RelPath,
    pub exclude: NonEmpty<RelPath>,
}

/// What runs after a successful backup, and when to raise an alarm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Maintenance {
    /// restic `forget --prune` policy for this host; empty = never forget.
    pub retention: Retention,
    pub prune_every_days: Days,
    /// `restic check --read-data-subset` plus a restore test.
    pub check_every_days: Days,
    pub check_subset: String,
    /// Notify when no backup succeeded for this long (offline skips too).
    pub alert_after_days: Days,
}

#[derive(Debug, Clone)]
pub struct ArchiveConfig {
    pub remote: Remote,
    /// Folder inside the remote; with encryption, it holds the crypt.
    pub path: RemoteDir,
    pub encryption: Encryption,
    /// Folder inside the archive for cloudy's files and `.cloudy/`; the rest
    /// of the archive stays the user's (e.g. a mounted `~/Archive`).
    pub prefix: Option<RelPath>,
    /// Mount the whole archive here (`cloudy mount`); never backed up.
    pub mount: Option<MountConfig>,
    /// Directories whose top-level entries get archived.
    pub sources: NonEmpty<AbsPath>,
    /// Entries younger than this (max of birth time and mtime) stay local.
    pub min_age_days: Days,
    /// Suffixes of in-progress downloads; never archived.
    pub partial_suffixes: Vec<String>,
    /// Checked before the built-in rules (ADR-0011).
    pub rules: Vec<Rule>,
    /// Leave a symlink at each archived item's old path, pointing at it in
    /// the Finder domain (macOS, ADR-0021).
    pub links: bool,
}

/// Archive encryption (ADR-0006). On by default; turning it off is explicit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Encryption {
    /// rclone crypt; the commands print the password and the optional salt
    /// (crypt `password2`).
    Crypt {
        password_command: ShellCommand,
        salt_command: Option<ShellCommand>,
    },
    Plain,
}

/// Where `cloudy setup` keeps secrets: generated once into a Proton Pass
/// item (so every machine reads the same ones back), copied into the OS
/// credential store for unattended runs. The jobs' `*_command`s should read
/// those entries (`examples/config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupConfig {
    #[serde(default = "default_vault")]
    pub proton_pass_vault: String,
    pub proton_pass_item: String,
    /// Proton Pass login of the Google account, shown at sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_account_item: Option<String>,
    /// Keychain / Secret Service `service`; accounts are `restic-password`,
    /// `archive-password`, `archive-salt`.
    pub keychain_service: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountConfig {
    pub point: AbsPath,
    /// Local cache for opened files (rclone `--vfs-cache-max-size`).
    #[serde(default = "default_cache_max_size")]
    pub cache_max_size: String,
}

// --- TOML shape -----------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<Host>,
    remotes: BTreeMap<String, RemoteConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup: Option<RawBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive: Option<RawArchive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<SetupConfig>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBackup {
    remote: String,
    #[serde(default = "RepoPath::backup_default")]
    repo_path: RepoPath,
    password_command: ShellCommand,
    paths: NonEmpty<AbsPath>,
    #[serde(default)]
    excludes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude_files: Vec<AbsPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude_if_present: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude_markers: Vec<ExcludeMarker>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default = "default_pack_size_mib")]
    pack_size_mib: PackSizeMib,
    #[serde(default, skip_serializing_if = "Retention::is_empty")]
    retention: Retention,
    #[serde(default = "default_prune_every")]
    prune_every_days: Days,
    #[serde(default = "default_check_every")]
    check_every_days: Days,
    #[serde(default = "default_check_subset")]
    check_subset: String,
    #[serde(default = "default_alert_after")]
    alert_after_days: Days,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArchive {
    remote: String,
    #[serde(default = "default_archive_path")]
    path: RemoteDir,
    #[serde(default = "default_true")]
    encrypt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password_command: Option<ShellCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    salt_command: Option<ShellCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<RelPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mount: Option<MountConfig>,
    sources: NonEmpty<AbsPath>,
    #[serde(default = "default_min_age_days")]
    min_age_days: Days,
    #[serde(default = "default_partial_suffixes")]
    partial_suffixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    links: bool,
}

fn default_pack_size_mib() -> PackSizeMib {
    PackSizeMib::MIN.saturating_add(63)
}
fn default_prune_every() -> Days {
    Days(7)
}
fn default_check_every() -> Days {
    Days(30)
}
fn default_check_subset() -> String {
    "2G".into()
}
fn default_alert_after() -> Days {
    Days(2)
}
fn default_vault() -> String {
    "Personal".into()
}
fn default_cache_max_size() -> String {
    "20G".into()
}
fn default_archive_path() -> RemoteDir {
    RemoteDir::archive_default()
}
fn default_true() -> bool {
    true
}
fn default_min_age_days() -> Days {
    Days(7)
}
fn default_partial_suffixes() -> Vec<String> {
    [".part", ".crdownload", ".download", ".tmp", ".partial"]
        .map(String::from)
        .into()
}

impl TryFrom<RawConfig> for Config {
    type Error = Invalid;
    fn try_from(raw: RawConfig) -> Result<Self, Invalid> {
        let remote = |key: &str| {
            raw.remotes
                .get(key)
                .map(|r| Remote {
                    key: key.to_owned(),
                    rclone_remote: r.rclone_remote.clone(),
                    profile: r.profile,
                })
                .ok_or_else(|| Invalid::new("remote", key, "not defined in [remotes]"))
        };
        let backup = raw
            .backup
            .clone()
            .map(|b| {
                Ok::<_, Invalid>(BackupConfig {
                    remote: remote(&b.remote)?,
                    repo_path: b.repo_path,
                    password_command: b.password_command,
                    paths: b.paths,
                    excludes: b.excludes,
                    exclude_files: b.exclude_files,
                    exclude_if_present: b.exclude_if_present,
                    exclude_markers: b.exclude_markers,
                    tags: b.tags,
                    pack_size_mib: b.pack_size_mib,
                    maintenance: Maintenance {
                        retention: b.retention,
                        prune_every_days: b.prune_every_days,
                        check_every_days: b.check_every_days,
                        check_subset: b.check_subset,
                        alert_after_days: b.alert_after_days,
                    },
                })
            })
            .transpose()?;
        let archive = raw
            .archive
            .clone()
            .map(|a| {
                let encryption = match (a.encrypt, a.password_command) {
                    (true, Some(password_command)) => Encryption::Crypt {
                        password_command,
                        salt_command: a.salt_command,
                    },
                    (true, None) => {
                        return Err(Invalid::new(
                            "archive",
                            "encrypt = true",
                            "needs archive.password_command (or encrypt = false)",
                        ));
                    }
                    (false, _) if a.salt_command.is_some() => {
                        return Err(Invalid::new(
                            "archive",
                            "salt_command",
                            "only applies with encrypt = true",
                        ));
                    }
                    (false, _) => Encryption::Plain,
                };
                Ok(ArchiveConfig {
                    remote: remote(&a.remote)?,
                    path: a.path,
                    encryption,
                    prefix: a.prefix,
                    mount: a.mount,
                    sources: a.sources,
                    min_age_days: a.min_age_days,
                    partial_suffixes: a.partial_suffixes,
                    links: a.links,
                    rules: a.rules,
                })
            })
            .transpose()?;
        Ok(Self {
            host: raw.host,
            backup,
            archive,
            setup: raw.setup,
            remotes: raw.remotes,
        })
    }
}

impl From<Config> for RawConfig {
    fn from(c: Config) -> Self {
        Self {
            host: c.host,
            setup: c.setup,
            remotes: c.remotes,
            backup: c.backup.map(|b| RawBackup {
                remote: b.remote.key,
                repo_path: b.repo_path,
                password_command: b.password_command,
                paths: b.paths,
                excludes: b.excludes,
                exclude_files: b.exclude_files,
                exclude_if_present: b.exclude_if_present,
                exclude_markers: b.exclude_markers,
                tags: b.tags,
                pack_size_mib: b.pack_size_mib,
                retention: b.maintenance.retention,
                prune_every_days: b.maintenance.prune_every_days,
                check_every_days: b.maintenance.check_every_days,
                check_subset: b.maintenance.check_subset,
                alert_after_days: b.maintenance.alert_after_days,
            }),
            archive: c.archive.map(|a| {
                let (encrypt, password_command, salt_command) = match a.encryption {
                    Encryption::Crypt {
                        password_command,
                        salt_command,
                    } => (true, Some(password_command), salt_command),
                    Encryption::Plain => (false, None, None),
                };
                RawArchive {
                    remote: a.remote.key,
                    path: a.path,
                    encrypt,
                    password_command,
                    salt_command,
                    prefix: a.prefix,
                    mount: a.mount,
                    sources: a.sources,
                    min_age_days: a.min_age_days,
                    partial_suffixes: a.partial_suffixes,
                    rules: a.rules,
                    links: a.links,
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../examples/config.toml");

    fn parse(s: &str) -> Result<Config, toml::de::Error> {
        toml::from_str(s)
    }

    #[test]
    fn example_config_parses() {
        let cfg = parse(EXAMPLE).unwrap();
        assert_eq!(cfg.backup().unwrap().remote.profile, Profile::Gdrive);
        assert_eq!(cfg.backup().unwrap().pack_size_mib.get(), 64);
        let a = cfg.archive().unwrap();
        assert!(matches!(a.encryption, Encryption::Crypt { .. }));
        assert_eq!(a.min_age_days, Days(7));
        assert!(!a.rules.is_empty());
    }

    #[test]
    fn remotes_listed_once() {
        let cfg = parse(EXAMPLE).unwrap();
        let names: Vec<_> = cfg
            .remotes()
            .iter()
            .map(|r| r.rclone_remote.as_str())
            .collect();
        assert_eq!(names, ["gdrive"]);
        assert_eq!(cfg.setup.unwrap().proton_pass_vault, "Personal");
    }

    #[test]
    fn defaults() {
        assert_eq!(default_archive_path().as_str(), "cloudy/archive");
        assert_eq!(default_pack_size_mib().get(), 64);
        let b = parse(
            "[remotes.g]\nrclone_remote = \"g\"\nprofile = \"gdrive\"\n\
             [backup]\nremote = \"g\"\npassword_command = \"true\"\npaths = [\"/home\"]\n",
        )
        .unwrap()
        .backup
        .unwrap();
        assert_eq!(
            b.repo_path.resolve(&"m".parse().unwrap()),
            "cloudy/backup/m"
        );
    }

    #[test]
    fn unknown_remote_rejected() {
        let text = EXAMPLE.replace("remote = \"gdrive\"", "remote = \"nope\"");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn encrypt_requires_password() {
        let text = "[remotes.g]\nrclone_remote = \"g\"\nprofile = \"gdrive\"\n\
                    [archive]\nremote = \"g\"\nsources = [\"/tmp\"]\n";
        assert!(parse(text).is_err());
        let plain = format!("{text}encrypt = false\n");
        assert!(matches!(
            parse(&plain).unwrap().archive.unwrap().encryption,
            Encryption::Plain
        ));
    }

    #[test]
    fn empty_or_relative_paths_rejected() {
        let base = "[remotes.g]\nrclone_remote = \"g\"\nprofile = \"gdrive\"\n\
                    [archive]\nremote = \"g\"\nencrypt = false\n";
        assert!(parse(&format!("{base}sources = []\n")).is_err());
        assert!(parse(&format!("{base}sources = [\"Downloads\"]\n")).is_err());
    }

    #[test]
    fn config_round_trips() {
        let cfg = parse(EXAMPLE).unwrap();
        let again = parse(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(again.archive.unwrap().rules, cfg.archive.unwrap().rules);
    }
}
