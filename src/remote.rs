//! Remote transport. Every provider goes through rclone; provider quirks are
//! data in `Profile`, not trait impls (ADR-0001).

use serde::{Deserialize, Serialize};

const GB: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Gdrive,
    ProtonDrive,
}

/// Provider limits and flags applied to every rclone invocation.
pub struct Limits {
    /// Provider-enforced upload cap per rolling 24h, bytes.
    pub daily_upload_bytes: Option<u64>,
    pub rclone_flags: &'static [&'static str],
}

impl Profile {
    pub fn limits(self) -> Limits {
        match self {
            // Drive: 750 GB/day upload cap; fail fast instead of retrying forever.
            Profile::Gdrive => Limits {
                daily_upload_bytes: Some(750 * GB),
                rclone_flags: &["--drive-stop-on-upload-limit", "--tpslimit", "10"],
            },
            // Proton: reverse-engineered API, keep request rate low.
            Profile::ProtonDrive => Limits {
                daily_upload_bytes: None,
                rclone_flags: &["--tpslimit", "4"],
            },
        }
    }
}

/// An rclone remote plus its provider profile.
pub struct RcloneRemote<'a> {
    pub name: &'a str,
    pub profile: Profile,
}

impl RcloneRemote<'_> {
    pub fn restic_repo(&self, path: &str) -> String {
        format!("rclone:{}:{}", self.name, path)
    }

    /// Value for restic `-o rclone.args=...`.
    pub fn restic_rclone_args(&self) -> String {
        let mut args = vec!["serve", "restic", "--stdio"];
        args.extend(self.profile.limits().rclone_flags);
        args.join(" ")
    }
}

/// Heuristic: rclone surfaces Drive's daily cap as a 403 rate-limit error
/// mentioning upload limits.
pub fn is_upload_limit(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("upload limit") || s.contains("uploadlimitexceeded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_drive_upload_limit() {
        assert!(is_upload_limit(
            "Fatal error: googleapi: Error 403: User rate limit exceeded, Upload limit reached"
        ));
        assert!(!is_upload_limit("connection reset by peer"));
    }

    #[test]
    fn gdrive_args_stop_on_upload_limit() {
        let r = RcloneRemote {
            name: "gdrive",
            profile: Profile::Gdrive,
        };
        assert_eq!(r.restic_repo("restic"), "rclone:gdrive:restic");
        assert!(r.restic_rclone_args().starts_with("serve restic --stdio"));
        assert!(
            r.restic_rclone_args()
                .contains("--drive-stop-on-upload-limit")
        );
    }
}
