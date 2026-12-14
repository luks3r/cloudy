//! Validated values ("parse, don't validate"). Each type checks its input
//! once, in `FromStr`/`TryFrom`; serde goes through the same constructor
//! (`#[serde(try_from)]`), so a value that exists is valid and code holding
//! one never re-checks it.

use std::{
    fmt,
    num::NonZeroU32,
    ops::Deref,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Serialize};

pub const DAY_SECS: u64 = 24 * 60 * 60;

/// A value rejected by a constructor in this module.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what} {value:?}: {why}")]
pub struct Invalid {
    pub what: &'static str,
    pub value: String,
    pub why: &'static str,
}

impl Invalid {
    pub fn new(what: &'static str, value: impl Into<String>, why: &'static str) -> Self {
        Self {
            what,
            value: value.into(),
            why,
        }
    }
}

/// `FromStr` + `TryFrom<String>` + `From<T> for String` + `Display` for a
/// string newtype whose `FromStr` does the checking.
macro_rules! string_newtype {
    ($name:ident) => {
        impl TryFrom<String> for $name {
            type Error = Invalid;
            fn try_from(s: String) -> Result<Self, Invalid> {
                s.parse()
            }
        }
        impl From<$name> for String {
            fn from(v: $name) -> String {
                v.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

// --- content hashes -----------------------------------------------------------

/// SHA-256 digest; serialized as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256([u8; 32]);

impl Sha256 {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// First 8 hex digits: disambiguates archive paths.
    pub fn short(&self) -> String {
        hex(self.0.iter().take(4))
    }
}

fn hex<'a>(bytes: impl Iterator<Item = &'a u8>) -> String {
    use fmt::Write;
    bytes.fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

const fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl FromStr for Sha256 {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let bad = || Invalid::new("sha256", s, "expected 64 hex digits");
        if s.len() != 64 {
            return Err(bad());
        }
        let mut out = [0u8; 32];
        let (pairs, _) = s.as_bytes().as_chunks::<2>();
        for (o, &[hi, lo]) in out.iter_mut().zip(pairs) {
            *o = (nibble(hi).ok_or_else(bad)? << 4) | nibble(lo).ok_or_else(bad)?;
        }
        Ok(Self(out))
    }
}

impl TryFrom<String> for Sha256 {
    type Error = Invalid;
    fn try_from(s: String) -> Result<Self, Invalid> {
        s.parse()
    }
}

impl From<Sha256> for String {
    fn from(v: Sha256) -> String {
        v.to_string()
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(self.0.iter()))
    }
}

impl fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256({self})")
    }
}

// --- ids ----------------------------------------------------------------------

macro_rules! hex_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl FromStr for $name {
            type Err = Invalid;
            fn from_str(s: &str) -> Result<Self, Invalid> {
                if !s.is_empty() && s.bytes().all(|c| c.is_ascii_hexdigit()) {
                    Ok(Self(s.to_owned()))
                } else {
                    Err(Invalid::new($what, s, "expected hex digits"))
                }
            }
        }
        string_newtype!($name);
    };
}

hex_id!(
    /// Random id of one archive (`.cloudy/archive-id` in the store); names
    /// this machine's local journal of that archive.
    ArchiveId,
    "archive id"
);
hex_id!(
    /// Random, persistent id of this machine; names its manifest mirror.
    WriterId,
    "writer id"
);

// --- paths --------------------------------------------------------------------

/// `/`-separated relative path: no empty, `.` or `..` segment (so no
/// leading, trailing or double `/`), no NUL.
fn check_relative(s: &str) -> Result<(), &'static str> {
    if s.is_empty() {
        return Err("must not be empty");
    }
    for seg in s.split('/') {
        match seg {
            "" => return Err("empty segment (leading, trailing or double /)"),
            "." | ".." => return Err("`.` and `..` segments are not allowed"),
            seg if seg.contains('\0') => return Err("contains NUL"),
            _ => {}
        }
    }
    Ok(())
}

/// Path of an object inside the archive, e.g. `Documents/2026-01/a.pdf`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ArchivePath(String);

impl FromStr for ArchivePath {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        check_relative(s).map_err(|why| Invalid::new("archive path", s, why))?;
        Ok(Self(s.to_owned()))
    }
}
string_newtype!(ArchivePath);

impl ArchivePath {
    pub fn from_segments<'a>(segments: impl IntoIterator<Item = &'a str>) -> Result<Self, Invalid> {
        segments.into_iter().collect::<Vec<_>>().join("/").parse()
    }

    /// Parent folder (`""` at the top) and file name.
    pub fn split(&self) -> (&str, &str) {
        self.0.rsplit_once('/').unwrap_or(("", &self.0))
    }

    pub fn file_name(&self) -> &str {
        self.split().1
    }
}

/// Relative path below some entry, e.g. `.git` (archive rules).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelPath(String);

impl FromStr for RelPath {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        check_relative(s).map_err(|why| Invalid::new("relative path", s, why))?;
        Ok(Self(s.to_owned()))
    }
}
string_newtype!(RelPath);

impl RelPath {
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

/// Absolute local path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PathBuf", into = "PathBuf")]
pub struct AbsPath(PathBuf);

impl TryFrom<PathBuf> for AbsPath {
    type Error = Invalid;
    fn try_from(p: PathBuf) -> Result<Self, Invalid> {
        if p.is_absolute() {
            Ok(Self(p))
        } else {
            Err(Invalid::new(
                "path",
                p.display().to_string(),
                "must be absolute",
            ))
        }
    }
}

impl From<AbsPath> for PathBuf {
    fn from(p: AbsPath) -> PathBuf {
        p.0
    }
}

impl Deref for AbsPath {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for AbsPath {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

/// Folder on an rclone remote, e.g. `Archive`. No `"`: it is quoted inside
/// an rclone connection string.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RemoteDir(String);

impl FromStr for RemoteDir {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        match s {
            "" => Err(Invalid::new("remote folder", s, "must not be empty")),
            s if s.contains('"') => Err(Invalid::new("remote folder", s, "must not contain `\"`")),
            s => Ok(Self(s.to_owned())),
        }
    }
}
string_newtype!(RemoteDir);

impl RemoteDir {
    /// `cloudy/archive`: everything cloudy writes sits under one `cloudy/`
    /// folder, so it stands out among other files in the remote.
    pub fn archive_default() -> Self {
        Self(String::from("cloudy/archive"))
    }
}

/// restic repository folder inside a remote. `{host}` expands to the backup
/// host, so one setting gives every machine its own repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoPath(String);

impl FromStr for RepoPath {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let rest = s.replace("{host}", "");
        if s.is_empty() {
            Err(Invalid::new("repo_path", s, "must not be empty"))
        } else if rest.contains(['{', '}']) {
            Err(Invalid::new(
                "repo_path",
                s,
                "the only placeholder is {host}",
            ))
        } else {
            Ok(Self(s.to_owned()))
        }
    }
}
string_newtype!(RepoPath);

impl RepoPath {
    /// `cloudy/backup/{host}`, next to the archive's `cloudy/archive`.
    pub fn backup_default() -> Self {
        Self(String::from("cloudy/backup/{host}"))
    }

    pub fn resolve(&self, host: &Host) -> String {
        self.0.replace("{host}", host.as_str())
    }
}

// --- other values -------------------------------------------------------------

/// Machine name for restic `--host`, `{host}` and manifest entries:
/// lowercase letters, digits and `-` (input is lowercased).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Host(String);

impl FromStr for Host {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let h = s.to_ascii_lowercase();
        if !h.is_empty()
            && h.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        {
            Ok(Self(h))
        } else {
            Err(Invalid::new("host", s, "use letters, digits and -"))
        }
    }
}
string_newtype!(Host);

impl Host {
    /// `localhost`, for a hostname with no usable characters.
    pub fn fallback() -> Self {
        Self(String::from("localhost"))
    }
}

/// Non-empty shell command (password commands).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ShellCommand(String);

impl FromStr for ShellCommand {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s.trim().is_empty() {
            Err(Invalid::new("command", s, "must not be empty"))
        } else {
            Ok(Self(s.to_owned()))
        }
    }
}
string_newtype!(ShellCommand);

/// `90` → `1m`: coarse age for people.
pub fn ago(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < DAY_SECS => format!("{}h", s / 3600),
        s => format!("{}d", s / DAY_SECS),
    }
}

/// A number of days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Days(pub u32);

impl Days {
    pub fn secs(self) -> u64 {
        u64::from(self.0) * DAY_SECS
    }
}

impl fmt::Display for Days {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}d", self.0)
    }
}

/// restic pack size in MiB (never zero).
pub type PackSizeMib = NonZeroU32;

/// One `--keep-*` value of a restic `forget` policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Keep {
    /// Snapshots to keep (`last`, `daily`, ...).
    Count(u32),
    /// restic duration (`within*`), e.g. `2d` or `1y6m`.
    Duration(String),
}

const KEEP_COUNTS: [&str; 6] = ["last", "hourly", "daily", "weekly", "monthly", "yearly"];
const KEEP_DURATIONS: [&str; 6] = [
    "within",
    "within-hourly",
    "within-daily",
    "within-weekly",
    "within-monthly",
    "within-yearly",
];

/// restic duration: one or more `<digits><y|m|d|h>`.
fn is_restic_duration(s: &str) -> bool {
    let mut digits = 0;
    for c in s.chars() {
        match c {
            '0'..='9' => digits += 1,
            'y' | 'm' | 'd' | 'h' if digits > 0 => digits = 0,
            _ => return false,
        }
    }
    !s.is_empty() && digits == 0
}

/// restic `forget` policy: each entry becomes `--keep-<key>=<value>`.
/// Empty = never forget anything (the default: deleting snapshots needs an
/// explicit policy).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "std::collections::BTreeMap<String, Keep>",
    into = "std::collections::BTreeMap<String, Keep>"
)]
pub struct Retention(std::collections::BTreeMap<String, Keep>);

impl TryFrom<std::collections::BTreeMap<String, Keep>> for Retention {
    type Error = Invalid;
    fn try_from(m: std::collections::BTreeMap<String, Keep>) -> Result<Self, Invalid> {
        for (k, v) in &m {
            match v {
                Keep::Count(_) if KEEP_COUNTS.contains(&k.as_str()) => {}
                Keep::Duration(d) if KEEP_DURATIONS.contains(&k.as_str()) => {
                    if !is_restic_duration(d) {
                        return Err(Invalid::new(
                            "retention",
                            d.clone(),
                            "expected e.g. 2d or 1y6m",
                        ));
                    }
                }
                Keep::Count(_) | Keep::Duration(_) => {
                    return Err(Invalid::new(
                        "retention key",
                        k.clone(),
                        "last/hourly/daily/weekly/monthly/yearly take a number; within* a duration",
                    ));
                }
            }
        }
        Ok(Self(m))
    }
}

impl From<Retention> for std::collections::BTreeMap<String, Keep> {
    fn from(r: Retention) -> Self {
        r.0
    }
}

impl Retention {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `--keep-daily=30`, ...
    pub fn args(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|(k, v)| match v {
                Keep::Count(n) => format!("--keep-{k}={n}"),
                Keep::Duration(d) => format!("--keep-{k}={d}"),
            })
            .collect()
    }
}

/// A list with at least one element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "Vec<T>",
    into = "Vec<T>",
    bound(
        serialize = "T: Serialize + Clone",
        deserialize = "T: Deserialize<'de>"
    )
)]
pub struct NonEmpty<T>(Vec<T>);

impl<T> TryFrom<Vec<T>> for NonEmpty<T> {
    type Error = Invalid;
    fn try_from(v: Vec<T>) -> Result<Self, Invalid> {
        if v.is_empty() {
            Err(Invalid::new("list", "[]", "must not be empty"))
        } else {
            Ok(Self(v))
        }
    }
}

impl<T> From<NonEmpty<T>> for Vec<T> {
    fn from(v: NonEmpty<T>) -> Vec<T> {
        v.0
    }
}

impl<T> Deref for NonEmpty<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_round_trips_and_rejects_junk() {
        let hex = "ab".repeat(32);
        let sha: Sha256 = hex.parse().unwrap();
        assert_eq!(sha.to_string(), hex);
        assert_eq!(sha.short(), "abababab");
        assert!("ab".parse::<Sha256>().is_err());
        assert!("zz".repeat(32).parse::<Sha256>().is_err());
    }

    #[test]
    fn archive_paths() {
        let p: ArchivePath = "Documents/2026-01/a.pdf".parse().unwrap();
        assert_eq!(p.split(), ("Documents/2026-01", "a.pdf"));
        assert_eq!(
            "a.pdf".parse::<ArchivePath>().unwrap().split(),
            ("", "a.pdf")
        );
        for bad in ["", "/a", "a/", "a//b", "a/../b", "./a"] {
            assert!(bad.parse::<ArchivePath>().is_err(), "{bad}");
        }
    }

    #[test]
    fn repo_path_template() {
        let host: Host = "LukserMacBook".parse().unwrap();
        let p: RepoPath = "restic/{host}".parse().unwrap();
        assert_eq!(p.resolve(&host), "restic/luksermacbook");
        assert!("restic/{user}".parse::<RepoPath>().is_err());
        assert!("bad host".parse::<Host>().is_err());
    }

    #[test]
    fn retention_checks_keys_and_values() {
        #[derive(Debug, Deserialize)]
        struct T {
            r: Retention,
        }
        let ok: T = toml::from_str("r = { daily = 30, within = \"2d\" }").unwrap();
        assert_eq!(ok.r.args(), ["--keep-daily=30", "--keep-within=2d"]);
        for bad in [
            "r = { daily = \"30\" }",
            "r = { within = 2 }",
            "r = { within = \"2x\" }",
            "r = { within = \"d\" }",
            "r = { forever = 1 }",
        ] {
            assert!(toml::from_str::<T>(bad).is_err(), "{bad}");
        }
        assert!(is_restic_duration("1y6m2h"));
    }

    #[test]
    fn non_empty_and_abs_path_via_serde() {
        #[derive(Debug, Deserialize)]
        struct T {
            #[allow(dead_code)]
            p: NonEmpty<AbsPath>,
        }
        assert!(toml::from_str::<T>("p = [\"/a\"]").is_ok());
        assert!(toml::from_str::<T>("p = []").is_err());
        assert!(toml::from_str::<T>("p = [\"rel\"]").is_err());
    }
}
