//! CLI entry: wires the adapters into the core use cases (ADR-0010).
//! Exit codes for `run` commands: 0 success/skipped, 1 failed, 3 partial,
//! 75 quota exhausted. `health` exits 1 when something needs attention.
//! Runs print a summary on a terminal and their JSON record otherwise
//! (`--json` forces it); progress goes to stderr (`ui`, ADR-0017).

mod config_file;
mod doctor;
#[cfg(target_os = "macos")]
mod finder;
mod local;
mod log;
mod mount;
mod notify;
mod paths;
mod power;
mod rclone;
mod restic;
mod restore;
mod secrets;
#[cfg(target_os = "macos")]
mod serve;
mod setup;
mod state_file;
mod ui;
#[cfg(target_os = "macos")]
mod xpc;

use std::{ffi::OsString, io::IsTerminal, path::PathBuf, process::ExitCode};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use cloudy_core::{
    archive::{self, Action, Ports},
    backup,
    ports::{Snapshots, StateStore},
    state::{Job, Outcome, Run, State},
    types::{ArchivePath, Host, ago},
};

use crate::{
    local::LocalFs,
    power::KeepAwake,
    rclone::RcloneStore,
    restic::Restic,
    state_file::JsonState,
    ui::{Tone, Ui, paint},
};

#[derive(Parser)]
#[command(version, about = "Personal backup and archive")]
struct Cli {
    /// Config file [default: $XDG_CONFIG_HOME/cloudy/config.toml]
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create the restic repository on the backup remote.
    Init,
    /// Move old files from source dirs to the encrypted archive.
    #[command(subcommand)]
    Archive(ArchiveCmd),
    /// Run restic backups.
    #[command(subcommand)]
    Backup(BackupCmd),
    /// Show recent runs of all jobs.
    Status {
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// One line per job; exits 1 when something needs attention.
    Health,
    /// Run restic against this machine's backup repository.
    Restic {
        /// Another machine's repository (`{host}` in repo_path).
        #[arg(long)]
        host: Option<Host>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Mount the archive at `archive.mount.point` (foreground; for a service).
    Mount,
    /// Answer the Finder extension over XPC (launchd starts it on demand).
    #[cfg(target_os = "macos")]
    Serve,
    /// Once per machine: secrets (Proton Pass + keychain), Drive sign-in,
    /// repository. Interactive; safe to repeat.
    Setup,
    /// Check everything scheduled runs need; changes nothing.
    Doctor,
    /// Inspect configuration.
    #[command(subcommand)]
    Config(ConfigCmd),
}

#[derive(Subcommand)]
enum BackupCmd {
    /// Run a backup now.
    Run {
        #[arg(long)]
        dry_run: bool,
        /// Print the run record as JSON (default when not on a terminal).
        #[arg(long)]
        json: bool,
    },
    /// Pick files and folders from a snapshot (fzf); restores into a new
    /// folder in ~/Downloads, never over existing files.
    Restore {
        /// Another machine's repository (`{host}` in repo_path).
        #[arg(long)]
        host: Option<Host>,
        /// Snapshot id [default: pick one]
        snapshot: Option<String>,
    },
}

#[derive(Subcommand)]
enum ArchiveCmd {
    /// Show what `run` would do. Changes nothing.
    Plan {
        #[arg(long)]
        json: bool,
        /// Only these top-level items of a source [default: all]
        paths: Vec<PathBuf>,
    },
    /// Upload, verify, record, then move local files to the OS trash.
    Run {
        /// Print the run record as JSON (default when not on a terminal).
        #[arg(long)]
        json: bool,
        /// Only these top-level items of a source [default: all]
        paths: Vec<PathBuf>,
    },
    /// Put archived items back in place of the links `run` left
    /// (`archive.links`). The archive keeps its copy; runs leave the items
    /// for `min_age_days` again.
    BringBack {
        /// Links left by `run`
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Search archived files by name or archive path.
    Find {
        query: String,
        #[arg(long)]
        json: bool,
    },
    /// Download an archived file (archive path as printed by `find`).
    Get {
        dest: ArchivePath,
        /// Target directory [default: current]
        #[arg(long, default_value = ".")]
        to: PathBuf,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the effective config.
    Show,
}

fn main() -> ExitCode {
    log::rotate_from_env();
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(paths::config_file);
    let load = || config_file::load(&config_path);
    let state = JsonState::new(paths::state_dir());
    let clock = state_file::now;

    match cli.cmd {
        Cmd::Init => {
            let cfg = load()?;
            let host = config_file::host(&cfg);
            restic(&cfg, &host)?.init()?;
        }
        Cmd::Restic { host, args } => {
            let cfg = load()?;
            let host = host.unwrap_or_else(|| config_file::host(&cfg));
            let status = restic(&cfg, &host)?.command().args(args).status()?;
            return Ok(ExitCode::from(
                u8::try_from(status.code().unwrap_or(1)).unwrap_or(1),
            ));
        }
        Cmd::Health => {
            let cfg = load()?;
            let st = state.peek()?;
            let (ok, lines) = health(&cfg, &st, clock());
            for l in lines {
                println!("{l}");
            }
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Cmd::Setup => {
            let cfg = load()?;
            let host = config_file::host(&cfg);
            let r = cfg
                .backup
                .is_some()
                .then(|| restic(&cfg, &host))
                .transpose()?;
            setup::run(&cfg, r.as_ref())?;
        }
        Cmd::Doctor => {
            let cfg = load()?;
            let host = config_file::host(&cfg);
            let r = cfg
                .backup
                .is_some()
                .then(|| restic(&cfg, &host))
                .transpose()?;
            let ok = doctor::run(&cfg, r.as_ref(), &state.peek()?);
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Cmd::Mount => {
            let cfg = load()?;
            let a = cfg.archive()?;
            let m = a
                .mount
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no [archive.mount] in config"))?;
            mount::run(a, m, &paths::cache_dir().join("rclone"))?;
        }
        #[cfg(target_os = "macos")]
        Cmd::Serve => {
            let store = RcloneStore::open(load()?.archive()?)?;
            serve::run(serve::Server::new(store, state));
        }
        Cmd::Config(ConfigCmd::Show) => print!("{}", toml::to_string_pretty(&load()?)?),
        Cmd::Backup(BackupCmd::Run { dry_run, json }) => {
            let cfg = load()?;
            let host = config_file::host(&cfg);
            let _awake = KeepAwake::start();
            let b = cfg.backup()?;
            let ui = Ui::new();
            let restic = restic(&cfg, &host)?.reporting(ui.clone());
            let run = backup::run(b, &restic, &state, &clock, &ui, dry_run);
            ui.finish();
            let run = run?;
            if !dry_run
                && let Some(text) = backup::alert(
                    &run,
                    &state.peek()?,
                    b.maintenance.alert_after_days,
                    clock(),
                )
            {
                notify::send(&text);
            }
            return finish(&run, json);
        }
        Cmd::Backup(BackupCmd::Restore { host, snapshot }) => {
            let cfg = load()?;
            let host = host.unwrap_or_else(|| config_file::host(&cfg));
            let target =
                restore::interactive(&restic(&cfg, &host)?, snapshot, &paths::downloads_dir())?;
            println!("restored into {}", target.display());
        }
        Cmd::Archive(ArchiveCmd::Run { json, paths }) => {
            let only = absolute(paths)?;
            let cfg = load()?;
            let host = config_file::host(&cfg);
            let a = cfg.archive()?;
            let _awake = KeepAwake::start();
            let ui = Ui::new();
            let store = RcloneStore::open(a)?.reporting(ui.clone());
            // macOS: Finder learns of each upload as it starts (ADR-0021).
            #[cfg(target_os = "macos")]
            let progress = finder::Signaling(&ui);
            #[cfg(not(target_os = "macos"))]
            let progress = &ui;
            let ports = Ports {
                store: &store,
                files: &LocalFs,
                state: &state,
                clock: &clock,
                progress: &progress,
            };
            let report = archive::run(a, &host, &ports, &only);
            ui.finish();
            let report = report?;
            #[cfg(target_os = "macos")]
            finder::signal(&[]);
            for e in &report.errors {
                eprintln!("error: {e}");
            }
            if report.run.outcome == Outcome::Failed {
                notify::send(&format!(
                    "Archive failed: {}",
                    report.run.message.as_deref().unwrap_or("see cloudy status")
                ));
            }
            return finish(&report.run, json);
        }
        Cmd::Archive(ArchiveCmd::Plan { json, paths }) => {
            let only = absolute(paths)?;
            let cfg = load()?;
            let store = RcloneStore::open(cfg.archive()?)?;
            let known = archive::open(&store, &state, false)?.manifest;
            let items = archive::plan(cfg.archive()?, &LocalFs, &known, clock(), &only)?;
            print_plan(&items, json)?;
        }
        Cmd::Archive(ArchiveCmd::BringBack { paths }) => {
            let links = absolute(paths)?;
            let store = RcloneStore::open(load()?.archive()?)?;
            let known = archive::open(&store, &state, false)?.manifest;
            let mut failed = false;
            for at in &links {
                match archive::bring_back(&store, &LocalFs, &known, at, clock()) {
                    Ok(dest) => println!("{}  ← {dest}", at.display()),
                    Err(e) => {
                        failed = true;
                        eprintln!("error: {}: {e}", at.display());
                    }
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Archive(ArchiveCmd::Find { query, json }) => {
            let store = RcloneStore::open(load()?.archive()?)?;
            let known = archive::open(&store, &state, false)?.manifest;
            for e in known.find(&query) {
                if json {
                    println!("{}", serde_json::to_string(e)?);
                } else {
                    println!(
                        "{:>10}  {}  ← {}",
                        human_bytes(e.size),
                        e.dest,
                        e.source.display()
                    );
                }
            }
        }
        Cmd::Archive(ArchiveCmd::Get { dest, to }) => {
            let store = RcloneStore::open(load()?.archive()?)?;
            let known = archive::open(&store, &state, false)?.manifest;
            println!(
                "{}",
                archive::get(&store, &LocalFs, &known, &dest, &to)?.display()
            );
        }
        Cmd::Status { limit, json } => print_status(&state.peek()?, limit, json)?,
    }
    Ok(ExitCode::SUCCESS)
}

/// Selected items as source entries are named: absolute, not resolved
/// (a symlinked source keeps its path, a link stays a link).
fn absolute(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    paths
        .into_iter()
        .map(|p| std::path::absolute(&p).with_context(|| format!("{}", p.display())))
        .collect()
}

/// Print the run (summary on a terminal, else JSON); exit code from its
/// outcome.
fn finish(run: &Run, json: bool) -> Result<ExitCode> {
    if json || !std::io::stdout().is_terminal() {
        println!("{}", serde_json::to_string(run)?);
    } else {
        println!("{}", summary(run));
    }
    Ok(match run.outcome {
        Outcome::Success | Outcome::Skipped => ExitCode::SUCCESS,
        Outcome::Partial => ExitCode::from(3),
        Outcome::QuotaExhausted => ExitCode::from(75),
        Outcome::Failed => ExitCode::FAILURE,
    })
}

/// `backup: done (took 3m, snapshot 1a2b3c4d, uploaded 1.2 GB)` plus the
/// run's message on a second line.
fn summary(run: &Run) -> String {
    let (word, tone) = match run.outcome {
        Outcome::Success => ("done", Tone::Good),
        Outcome::Partial => ("partly done", Tone::Warn),
        Outcome::Skipped => ("skipped", Tone::Warn),
        Outcome::QuotaExhausted => ("stopped, upload quota reached", Tone::Warn),
        Outcome::Failed => ("FAILED", Tone::Bad),
    };
    let mut facts = vec![format!(
        "took {}",
        ago(run.finished.saturating_sub(run.started))
    )];
    if let Some(id) = &run.snapshot_id {
        facts.push(format!(
            "snapshot {}",
            id.chars().take(8).collect::<String>()
        ));
    }
    if run.bytes_uploaded > 0 {
        facts.push(format!("uploaded {}", human_bytes(run.bytes_uploaded)));
    }
    let job = format!("{:?}", run.job).to_lowercase();
    let mut text = format!("{job}: {} ({})", paint(word, tone), facts.join(", "));
    if let Some(m) = &run.message {
        text += &format!("\n  {m}");
    }
    text
}

/// The restic adapter for `host`: canary in the state dir, archive mount
/// never backed up.
fn restic<'a>(cfg: &'a cloudy_core::config::Config, host: &'a Host) -> Result<Restic<'a>> {
    let mount = cfg
        .archive
        .as_ref()
        .and_then(|a| a.mount.as_ref())
        .map(|m| PathBuf::from(m.point.clone()));
    Ok(Restic::new(cfg.backup()?, host, paths::state_dir().join("canary")).skipping(mount))
}

fn health(cfg: &cloudy_core::config::Config, st: &State, now: u64) -> (bool, Vec<String>) {
    let mut ok = true;
    let mut lines = Vec::new();
    if let Some(b) = &cfg.backup {
        let (fine, line) = backup::health(b, st, now);
        ok &= fine;
        lines.push(line);
    }
    if cfg.archive.is_some() {
        lines.push(match st.last(Job::Archive) {
            None => "archive: no runs yet".into(),
            Some(r) => {
                ok &= r.outcome != Outcome::Failed;
                format!(
                    "archive: last run {:?} {} ago",
                    r.outcome,
                    ago(now.saturating_sub(r.finished))
                )
            }
        });
    }
    (ok, lines)
}

fn print_status(st: &State, limit: usize, json: bool) -> Result<()> {
    let recent = st.recent(limit);
    if !json {
        let now = state_file::now();
        let at = |t: Option<u64>| {
            t.map_or("never".into(), |t| {
                format!("{} ago", ago(now.saturating_sub(t)))
            })
        };
        let m = &st.backup;
        println!(
            "backup: last success {}, prune {}, check {}\n",
            at(m.last_success),
            at(m.last_prune),
            at(m.last_check)
        );
    }
    if json {
        for r in recent {
            println!("{}", serde_json::to_string(r)?);
        }
    } else if recent.is_empty() {
        println!("no runs yet");
    } else {
        let now = state_file::now();
        for r in recent.iter().rev() {
            let snapshot: String = r
                .snapshot_id
                .as_deref()
                .unwrap_or("-")
                .chars()
                .take(8)
                .collect();
            println!(
                "{:>6} ago  {:<8} {:<15} {:>10}  {snapshot}  {}",
                ago(now.saturating_sub(r.finished)),
                format!("{:?}", r.job),
                format!("{:?}", r.outcome),
                human_bytes(r.bytes_uploaded),
                r.message.as_deref().unwrap_or(""),
            );
        }
    }
    Ok(())
}

fn print_plan(items: &[archive::Item], json: bool) -> Result<()> {
    let (mut n_arch, mut n_dup, mut n_skip, mut n_orphan, mut b_arch, mut b_dup) =
        (0, 0, 0, 0, 0, 0);
    for i in items {
        if json {
            println!("{}", serde_json::to_string(i)?);
        }
        let (tag, detail) = match &i.action {
            Action::Archive { dest, .. } => {
                (n_arch, b_arch) = (n_arch + 1, b_arch + i.size);
                ("archive", format!("→ {dest}"))
            }
            Action::Dedup { dest, .. } => {
                (n_dup, b_dup) = (n_dup + 1, b_dup + i.size);
                ("dedup", format!("= {dest}"))
            }
            Action::Skip { reason } => {
                n_skip += 1;
                ("skip", reason.clone())
            }
            Action::Orphan => {
                n_orphan += 1;
                (
                    "orphan",
                    "interrupted claim: move its file back or delete it".into(),
                )
            }
        };
        if !json {
            println!(
                "{tag:<8} {:>10}  {}  {detail}",
                human_bytes(i.size),
                i.src.display()
            );
        }
    }
    if !json {
        println!(
            "\narchive {n_arch} ({}), dedup {n_dup} ({}), skip {n_skip}, orphan {n_orphan}; frees {}",
            human_bytes(b_arch),
            human_bytes(b_dup),
            human_bytes(b_arch + b_dup)
        );
    }
    Ok(())
}

/// `1234` → `1.2 KB`, in integer math (no lossy float casts).
fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut whole, mut tenths, mut unit) = (b, 0, 0);
    while whole >= 1000 && unit + 1 < UNITS.len() {
        tenths = (whole % 1000) / 100;
        whole /= 1000;
        unit += 1;
    }
    format!("{whole}.{tenths} {}", UNITS.get(unit).unwrap_or(&"B"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_rounds_down_to_tenths() {
        assert_eq!(human_bytes(999), "999.0 B");
        assert_eq!(human_bytes(1234), "1.2 KB");
        assert_eq!(human_bytes(750_000_000_000), "750.0 GB");
        assert_eq!(human_bytes(u64::MAX), "18446744.0 TB");
    }
}
