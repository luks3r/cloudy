//! restic over rclone (ADR-0002): builds commands, streams stderr, parses
//! the JSON summary, classifies exits (`Snapshots`). Owns the canary file
//! for the restore test and the run-time exclude lists.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use cloudy_core::{
    Error,
    config::{BackupConfig, ExcludeMarker},
    ports::{BackupReport, Probe, ResticExit, Snapshots},
    types::Host,
};
use serde::Deserialize;

use crate::{
    rclone,
    ui::{Transfer, Ui},
};

/// restic exit code: snapshot written but some source files were unreadable.
const RESTIC_PARTIAL: i32 = 3;
/// restic exit code: repository does not exist.
const RESTIC_NO_REPO: i32 = 10;
/// restic exit code: wrong password.
const RESTIC_WRONG_PASSWORD: i32 = 12;
const STDERR_TAIL: usize = 20;
/// How deep `exclude_markers` look below each backup path.
const MARKER_DEPTH: usize = 6;

pub struct Restic<'a> {
    cfg: &'a BackupConfig,
    host: &'a Host,
    /// Rewritten before each backup; the restore test reads it back.
    canary: PathBuf,
    /// Never backed up, whatever the config says (the archive mount).
    skip: Vec<PathBuf>,
    /// Shows backup progress; `None` keeps restic's status lines unread.
    ui: Option<Ui>,
}

impl<'a> Restic<'a> {
    pub const fn new(cfg: &'a BackupConfig, host: &'a Host, canary: PathBuf) -> Self {
        Self {
            cfg,
            host,
            canary,
            skip: Vec::new(),
            ui: None,
        }
    }

    pub fn skipping(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.skip.extend(paths);
        self
    }

    /// Report backup progress (and restic's warnings) through `ui`.
    pub fn reporting(mut self, ui: Ui) -> Self {
        self.ui = Some(ui);
        self
    }

    /// `restic` with repository, rclone args and password preset.
    pub fn command(&self) -> Command {
        self.command_for(self.host)
    }

    /// Same, for another machine's repository (`{host}` in `repo_path`).
    pub fn command_for(&self, host: &Host) -> Command {
        let mut rclone_args = vec!["serve", "restic", "--stdio"];
        rclone_args.extend(rclone::flags(self.cfg.remote.profile));
        let mut cmd = Command::new("restic");
        cmd.arg("--repo")
            .arg(format!(
                "rclone:{}:{}",
                self.cfg.remote.rclone_remote,
                self.cfg.repo_path.resolve(host)
            ))
            .arg("--option")
            .arg(format!("rclone.args={}", rclone_args.join(" ")))
            .arg("--password-command")
            .arg(self.cfg.password_command.as_str());
        cmd
    }

    /// Run to completion; error on failure. Output passes through, except
    /// under a live progress bar: then it is captured and its last stderr
    /// line goes into the error.
    fn run(&self, what: &str, cmd: &mut Command) -> Result<(), Error> {
        let (status, last) = if self.ui.as_ref().is_some_and(Ui::is_live) {
            let out = cmd.stdin(Stdio::null()).output().map_err(spawn_error)?;
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .map(readable_ref);
            (out.status, last)
        } else {
            (cmd.status().map_err(spawn_error)?, None)
        };
        if status.success() {
            return Ok(());
        }
        Err(Error::Other(match last {
            Some(l) => format!("restic {what}: {status}: {l}"),
            None => format!("restic {what}: {status}"),
        }))
    }

    /// Backup paths: the configured ones plus the canary, unless inside one.
    fn paths(&self) -> Vec<&Path> {
        let mut paths: Vec<&Path> = self.cfg.paths.iter().map(|p| p.as_ref()).collect();
        if !paths.iter().any(|p| self.canary.starts_with(p)) {
            paths.push(&self.canary);
        }
        paths
    }
}

fn spawn_error(e: std::io::Error) -> Error {
    Error::Io {
        context: "spawn restic (is it on PATH?)".into(),
        source: e,
    }
}

fn io_err(context: &str) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io {
        context: context.into(),
        source,
    }
}

/// `--json` makes restic's stderr JSON too: `error` per unreadable file,
/// `exit_error` at the end. Other lines pass through.
#[derive(Deserialize)]
struct ErrorLine {
    message: Option<String>,
    error: Option<ErrorText>,
}

#[derive(Deserialize)]
struct ErrorText {
    message: String,
}

fn readable_ref(line: &str) -> String {
    readable(line.to_owned())
}

fn readable(line: String) -> String {
    match serde_json::from_str::<ErrorLine>(&line) {
        Ok(ErrorLine { error: Some(e), .. }) => format!("warning: {}", e.message),
        Ok(ErrorLine {
            message: Some(m), ..
        }) => m,
        Ok(_) | Err(_) => line,
    }
}

/// One `restic backup --json` line: `status` while running, `summary` at the end.
#[derive(Deserialize)]
struct Message {
    message_type: String,
    snapshot_id: Option<String>,
    data_added_packed: Option<u64>,
    total_bytes: Option<u64>,
    bytes_done: Option<u64>,
    total_files: Option<u64>,
    files_done: Option<u64>,
    seconds_remaining: Option<u64>,
}

impl Snapshots for Restic<'_> {
    fn init(&self) -> Result<(), Error> {
        self.run("init", self.command().arg("init"))
    }

    fn probe(&self) -> Probe {
        if let Err(e) = rclone::password(&self.cfg.password_command) {
            return Probe::PasswordUnavailable(format!("{e:#}"));
        }
        let out = match self
            .command()
            .args(["cat", "config"])
            .stdout(Stdio::null())
            .output()
        {
            Ok(out) => out,
            Err(e) => return Probe::Unreachable(format!("spawn restic: {e}")),
        };
        match out.status.code() {
            Some(0) => Probe::Ready,
            Some(RESTIC_NO_REPO) => Probe::NoRepository,
            Some(RESTIC_WRONG_PASSWORD) => Probe::WrongPassword,
            _ => Probe::Unreachable(
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("restic cat config failed")
                    .to_owned(),
            ),
        }
    }

    fn backup(&self, dry_run: bool, canary: &str) -> Result<BackupReport, Error> {
        let b = self.cfg;
        if !dry_run {
            if let Some(dir) = self.canary.parent() {
                fs::create_dir_all(dir).map_err(io_err("create canary dir"))?;
            }
            fs::write(&self.canary, canary).map_err(io_err("write canary"))?;
        }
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
        for f in &b.exclude_files {
            if f.is_file() {
                cmd.arg("--exclude-file").arg(f.as_os_str());
            } else {
                eprintln!("warning: exclude file {} missing", f.display());
            }
        }
        for name in &b.exclude_if_present {
            cmd.arg("--exclude-if-present").arg(name);
        }
        // Kept until restic exits.
        let mut found = tempfile::NamedTempFile::new().map_err(io_err("temp exclude file"))?;
        let mut found_patterns = marker_excludes(&b.paths, &b.exclude_markers);
        found_patterns.extend(
            self.skip
                .iter()
                .map(|p| escape_pattern(&p.to_string_lossy())),
        );
        if !found_patterns.is_empty() {
            for p in &found_patterns {
                writeln!(found, "{p}").map_err(io_err("write temp exclude file"))?;
            }
            cmd.arg("--exclude-file").arg(found.path());
        }
        for t in &b.tags {
            cmd.arg("--tag").arg(t);
        }
        if dry_run {
            cmd.arg("--dry-run");
        }
        cmd.args(self.paths());

        // `--json` reports status 60 times a second by default.
        cmd.env("RESTIC_PROGRESS_FPS", "2");
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;

        // Echo stderr live, keep a tail for the run record.
        let ui = self.ui.clone();
        let err_reader = child.stderr.take().map(|stderr| {
            thread::spawn(move || {
                let mut tail = Vec::new();
                for raw in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let line = readable(raw);
                    match &ui {
                        Some(ui) => ui.println(&line),
                        None => eprintln!("{line}"),
                    }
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
                let Ok(m) = serde_json::from_str::<Message>(&line) else {
                    continue;
                };
                match m.message_type.as_str() {
                    "summary" => {
                        snapshot_id = m.snapshot_id;
                        bytes_added = m.data_added_packed.unwrap_or(0);
                    }
                    "status" => {
                        if let Some(ui) = &self.ui {
                            ui.transfer(&Transfer {
                                done: m.bytes_done.unwrap_or(0),
                                total: m.total_bytes.unwrap_or(0),
                                files: m.files_done.zip(m.total_files),
                                eta: m.seconds_remaining,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        let status = child.wait().map_err(io_err("wait for restic"))?;
        let tail = err_reader.and_then(|t| t.join().ok()).unwrap_or_default();
        Ok(BackupReport {
            exit: classify(status.code(), &tail.join("\n")),
            snapshot_id,
            bytes_added,
            last_error: tail.last().cloned(),
        })
    }

    fn unlock_stale(&self) -> Result<(), Error> {
        self.run("unlock", self.command().arg("unlock"))
    }

    fn forget_and_prune(&self) -> Result<(), Error> {
        let mut cmd = self.command();
        cmd.args(["forget", "--host", self.host.as_str(), "--group-by", "host"])
            .args(self.cfg.maintenance.retention.args())
            .args(["--prune", "--max-repack-size", "5G"]);
        self.run("forget --prune", &mut cmd)
    }

    fn check(&self) -> Result<(), Error> {
        let subset = format!("--read-data-subset={}", self.cfg.maintenance.check_subset);
        self.run("check", self.command().args(["check", &subset]))
    }

    fn read_canary(&self) -> Result<String, Error> {
        let out = self
            .command()
            .args(["dump", "--host", self.host.as_str(), "latest"])
            .arg(&self.canary)
            .stderr(Stdio::inherit())
            .output()
            .map_err(spawn_error)?;
        if !out.status.success() {
            return Err(Error::Other(format!("restic dump: {}", out.status)));
        }
        String::from_utf8(out.stdout).map_err(|_| Error::Other("canary is not UTF-8".into()))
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

/// restic exclude patterns for folders found by `markers` below `roots`.
/// Skips hidden folders, `node_modules` and `<root>/Library` (macOS: huge,
/// never a project), and never follows symlinks.
fn marker_excludes(roots: &[impl AsRef<Path>], markers: &[ExcludeMarker]) -> Vec<String> {
    let mut out = Vec::new();
    if markers.is_empty() {
        return out;
    }
    for root in roots {
        let root = root.as_ref();
        let mut stack = vec![(root.to_path_buf(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            let mut skip = Vec::new();
            for m in markers {
                if dir.join(m.marker.as_path()).is_file() {
                    for e in m.exclude.iter() {
                        let p = dir.join(e.as_path());
                        out.push(escape_pattern(&p.to_string_lossy()));
                        skip.push(p);
                    }
                }
            }
            if depth >= MARKER_DEPTH {
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                let path = e.path();
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                if !is_dir
                    || name.starts_with('.')
                    || name == "node_modules"
                    || path == root.join("Library")
                    || skip.contains(&path)
                {
                    continue;
                }
                stack.push((path, depth + 1));
            }
        }
    }
    out.sort();
    out
}

/// A literal path as a restic pattern.
fn escape_pattern(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '[' | ']' | '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn json_stderr_becomes_text() {
        let err = r#"{"message_type":"error","error":{"message":"open /a: permission denied"},"during":"archival","item":"/a"}"#;
        assert_eq!(readable(err.into()), "warning: open /a: permission denied");
        let exit = r#"{"message_type":"exit_error","code":3,"message":"Warning: at least one source file could not be read"}"#;
        assert_eq!(
            readable(exit.into()),
            "Warning: at least one source file could not be read"
        );
        assert_eq!(
            readable("Fatal: wrong password".into()),
            "Fatal: wrong password"
        );
    }
    use std::path::Path;

    use super::*;

    #[test]
    fn command_has_per_host_repo_and_provider_flags() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config.toml");
        let cfg = crate::config_file::load(&path).unwrap();
        let host: Host = "laptop".parse().unwrap();
        let cmd = Restic::new(cfg.backup().unwrap(), &host, "/s/canary".into()).command();
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[1], "rclone:gdrive:cloudy/backup/laptop");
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

    /// Real restic + rclone against a `:local:` repository in a temp dir.
    #[test]
    fn probe_backup_check_and_restore_test() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "hello").unwrap();
        let text = format!(
            "[remotes.l]\nrclone_remote = \":local\"\nprofile = \"gdrive\"\n\
             [backup]\nremote = \"l\"\nrepo_path = \"{}/repo-{{host}}\"\n\
             password_command = \"echo pw\"\npaths = [\"{}\"]\nretention = {{ last = 1 }}\n",
            d.path().display(),
            src.display()
        );
        let cfg: cloudy_core::config::Config = toml::from_str(&text).unwrap();
        let b = cfg.backup().unwrap();
        let host: Host = "h".parse().unwrap();
        let r = Restic::new(b, &host, d.path().join("state/canary"));
        assert_eq!(r.probe(), Probe::NoRepository);
        r.init().unwrap();
        assert_eq!(r.probe(), Probe::Ready);
        for n in ["one", "two"] {
            let rep = r.backup(false, n).unwrap();
            assert_eq!(rep.exit, ResticExit::Success, "{rep:?}");
        }
        assert_eq!(r.read_canary().unwrap(), "two");
        r.unlock_stale().unwrap();
        r.forget_and_prune().unwrap();
        r.check().unwrap();

        let mut wrong = b.clone();
        wrong.password_command = "echo nope".parse().unwrap();
        let w = Restic::new(&wrong, &host, d.path().join("c"));
        assert_eq!(w.probe(), Probe::WrongPassword);
        wrong.password_command = "exit 1".parse().unwrap();
        let w = Restic::new(&wrong, &host, d.path().join("c"));
        assert!(matches!(w.probe(), Probe::PasswordUnavailable(_)));
    }

    #[test]
    fn markers_exclude_sibling_folders() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("Projects/My [game]");
        fs::create_dir_all(game.join("ProjectSettings")).unwrap();
        fs::write(game.join("ProjectSettings/ProjectVersion.txt"), "x").unwrap();
        fs::create_dir_all(d.path().join(".hidden/g/ProjectSettings")).unwrap();
        fs::write(
            d.path()
                .join(".hidden/g/ProjectSettings/ProjectVersion.txt"),
            "x",
        )
        .unwrap();
        let m: ExcludeMarker = toml::from_str(
            "marker = \"ProjectSettings/ProjectVersion.txt\"\nexclude = [\"Library\", \"obj\"]",
        )
        .unwrap();
        let got = marker_excludes(&[d.path()], &[m]);
        let base = escape_pattern(&game.to_string_lossy());
        assert_eq!(got, [format!("{base}/Library"), format!("{base}/obj")]);
        assert!(base.ends_with("My \\[game\\]"));
    }
}
