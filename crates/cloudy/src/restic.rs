//! restic over rclone (ADR-0002): builds the command, streams stderr,
//! parses the JSON summary and classifies the exit (`Snapshots`).

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    thread,
};

use cloudy_core::{
    Error,
    config::BackupConfig,
    ports::{BackupReport, ResticExit, Snapshots},
    types::Host,
};
use serde::Deserialize;

use crate::rclone;

/// restic exit code: snapshot written but some source files were unreadable.
const RESTIC_PARTIAL: i32 = 3;
/// restic exit code: repository does not exist.
const RESTIC_NO_REPO: i32 = 10;
const STDERR_TAIL: usize = 20;

pub struct Restic<'a> {
    cfg: &'a BackupConfig,
    host: &'a Host,
}

impl<'a> Restic<'a> {
    pub const fn new(cfg: &'a BackupConfig, host: &'a Host) -> Self {
        Self { cfg, host }
    }

    /// `restic` with repository, rclone args and password preset.
    fn command(&self) -> Command {
        let mut rclone_args = vec!["serve", "restic", "--stdio"];
        rclone_args.extend(rclone::flags(self.cfg.remote.profile));
        let mut cmd = Command::new("restic");
        cmd.arg("--repo")
            .arg(format!(
                "rclone:{}:{}",
                self.cfg.remote.rclone_remote,
                self.cfg.repo_path.resolve(self.host)
            ))
            .arg("--option")
            .arg(format!("rclone.args={}", rclone_args.join(" ")))
            .arg("--password-command")
            .arg(self.cfg.password_command.as_str());
        cmd
    }
}

fn spawn_error(e: std::io::Error) -> Error {
    Error::Io {
        context: "spawn restic (is it on PATH?)".into(),
        source: e,
    }
}

#[derive(Deserialize)]
struct Message {
    message_type: String,
    snapshot_id: Option<String>,
    data_added_packed: Option<u64>,
}

impl Snapshots for Restic<'_> {
    fn init(&self) -> Result<(), Error> {
        let status = self.command().arg("init").status().map_err(spawn_error)?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Other(format!("restic init failed: {status}")))
        }
    }

    fn backup(&self, dry_run: bool) -> Result<BackupReport, Error> {
        let b = self.cfg;
        let mut cmd = self.command();
        cmd.arg("backup")
            .arg("--json")
            .arg("--exclude-caches")
            .arg("--host")
            .arg(self.host.as_str())
            .arg("--pack-size")
            .arg(b.pack_size_mib.to_string());
        for e in &b.excludes {
            cmd.arg("--exclude").arg(e);
        }
        for t in &b.tags {
            cmd.arg("--tag").arg(t);
        }
        if dry_run {
            cmd.arg("--dry-run");
        }
        cmd.args(b.paths.iter().map(|p| p.as_os_str()));

        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;

        // Echo stderr live, keep a tail for the run record.
        let err_reader = child.stderr.take().map(|stderr| {
            thread::spawn(move || {
                let mut tail = Vec::new();
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    eprintln!("{line}");
                    tail.push(line);
                    if tail.len() > STDERR_TAIL {
                        tail.remove(0);
                    }
                }
                tail
            })
        });

        let (mut snapshot_id, mut bytes_added) = (None, 0);
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(m) = serde_json::from_str::<Message>(&line)
                    && m.message_type == "summary"
                {
                    snapshot_id = m.snapshot_id;
                    bytes_added = m.data_added_packed.unwrap_or(0);
                }
            }
        }
        let status = child.wait().map_err(|e| Error::Io {
            context: "wait for restic".into(),
            source: e,
        })?;
        let tail = err_reader.and_then(|t| t.join().ok()).unwrap_or_default();
        Ok(BackupReport {
            exit: classify(status.code(), &tail.join("\n")),
            snapshot_id,
            bytes_added,
            last_error: tail.last().cloned(),
        })
    }
}

fn classify(code: Option<i32>, stderr: &str) -> ResticExit {
    match code {
        Some(0) => ResticExit::Success,
        Some(RESTIC_PARTIAL) => ResticExit::Partial,
        Some(RESTIC_NO_REPO) => ResticExit::NoRepository,
        _ if rclone::is_upload_limit(stderr) => ResticExit::QuotaExhausted,
        code => ResticExit::Failed(code),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn command_has_per_host_repo_and_provider_flags() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config.toml");
        let cfg = crate::config_file::load(&path).unwrap();
        let host: Host = "laptop".parse().unwrap();
        let cmd = Restic::new(cfg.backup().unwrap(), &host).command();
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[1], "rclone:gdrive:restic/laptop");
        assert!(
            args[3].starts_with("rclone.args=serve restic --stdio --drive-stop-on-upload-limit")
        );
    }

    #[test]
    fn classifies_exits() {
        assert_eq!(classify(Some(0), ""), ResticExit::Success);
        assert_eq!(classify(Some(3), ""), ResticExit::Partial);
        assert_eq!(classify(Some(10), ""), ResticExit::NoRepository);
        assert_eq!(
            classify(Some(1), "Error 403: Upload limit reached"),
            ResticExit::QuotaExhausted
        );
        assert_eq!(classify(None, "killed"), ResticExit::Failed(None));
    }
}
