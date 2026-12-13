//! `cloudy mount`: the whole archive as a folder, files downloaded on open
//! and cached. macOS: `rclone nfsmount` (no macFUSE, no kernel extension);
//! Linux: `rclone mount` (FUSE). Runs in the foreground for a launchd agent
//! or systemd service, which restarts it if rclone dies.

use std::{
    fs,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use cloudy_core::config::{ArchiveConfig, MountConfig};

use crate::rclone::ArchiveRemote;

pub fn run(cfg: &ArchiveConfig, m: &MountConfig, cache_dir: &Path) -> Result<()> {
    let remote = ArchiveRemote::open(cfg)?;
    let point = m.point.as_os_str();
    fs::create_dir_all(&m.point).with_context(|| format!("create {}", m.point.display()))?;
    // A crashed mount leaves a dead mount point behind; clear it first.
    if is_mounted(&m.point) {
        eprintln!("clearing stale mount at {}", m.point.display());
        unmount(&m.point);
    }
    let mut cmd = remote.command();
    if cfg!(target_os = "macos") {
        let name = m
            .point
            .file_name()
            .map_or_else(|| "Archive".into(), |n| n.to_string_lossy());
        cmd.args(["nfsmount", &remote.namespace]).arg(point).args([
            "--volname",
            &name,
            "--nfs-cache-type",
            "disk",
        ]);
    } else {
        cmd.args(["mount", &remote.namespace]).arg(point);
    }
    cmd.args([
        "--vfs-cache-mode",
        "full",
        "--vfs-cache-max-size",
        &m.cache_max_size,
        "--vfs-cache-max-age",
        "168h",
        "--vfs-cache-min-free-space",
        "20G",
        // Drive reports changes; listings stay cached until it does.
        "--dir-cache-time",
        "1000h",
        "--poll-interval",
        "1m",
        "--cache-dir",
    ])
    .arg(cache_dir);
    // Replaces this process: the service manager's signals reach rclone.
    Err(cmd.exec()).context("exec rclone (is it on PATH?)")
}

fn is_mounted(point: &Path) -> bool {
    let needle = format!(" on {} ", point.display());
    Command::new("mount")
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&needle))
}

fn unmount(point: &Path) {
    let quiet = |c: &mut Command| {
        c.stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let done = if cfg!(target_os = "macos") {
        quiet(Command::new("/sbin/umount").arg("-f").arg(point))
            || quiet(
                Command::new("/usr/sbin/diskutil")
                    .args(["unmount", "force"])
                    .arg(point),
            )
    } else {
        quiet(Command::new("fusermount3").arg("-uz").arg(point))
            || quiet(Command::new("fusermount").arg("-uz").arg(point))
    };
    if !done {
        eprintln!("warning: could not unmount {}", point.display());
    }
}
