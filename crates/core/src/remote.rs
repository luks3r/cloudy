//! Providers as data (ADR-0001). The core keeps only what policy needs (the
//! daily upload cap); rclone flags live in the rclone adapter.

use serde::{Deserialize, Serialize};

const GB: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Gdrive,
    ProtonDrive,
}

impl Profile {
    /// Provider-enforced upload cap per rolling 24 h, in bytes. Drive's cap
    /// is per Google account, so other machines and apps share it.
    pub const fn daily_upload_bytes(self) -> Option<u64> {
        match self {
            Self::Gdrive => Some(750 * GB),
            Self::ProtonDrive => None,
        }
    }
}

/// A `[remotes.<key>]` entry, resolved: sections that name a remote hold
/// one of these, so a dangling reference cannot exist past config parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// Key in `[remotes]`.
    pub key: String,
    /// Remote name in rclone.conf, without the colon.
    pub rclone_remote: String,
    pub profile: Profile,
}
