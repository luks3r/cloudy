//! CLI entry. Exit codes for `run` commands: 0 success/skipped, 1 failed,
//! 3 partial, 75 quota exhausted.

mod archive;
mod backup;
mod config;
mod manifest;
mod paths;
mod remote;
mod rules;
mod state;
mod store;

use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::{Parser, Subcommand};

use config::Config;
use state::{Outcome, Run, State};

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
    },
}

#[derive(Subcommand)]
enum ArchiveCmd {
    /// Show what `run` would do. Changes nothing.
    Plan {
        #[arg(long)]
        json: bool,
    },
    /// Upload, verify, record, then move local files to the OS trash.
    Run,
    /// Search archived files by name or archive path.
    Find {
        query: String,
        #[arg(long)]
        json: bool,
    },
    /// Download an archived file (archive path as printed by `find`).
    Get {
        dest: String,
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
    let load = || Config::load(&config_path);

    match cli.cmd {
        Cmd::Init => backup::init(&load()?)?,
        Cmd::Config(ConfigCmd::Show) => print!("{}", toml::to_string_pretty(&load()?)?),
        Cmd::Backup(BackupCmd::Run { dry_run }) => return finish(&backup::run(&load()?, dry_run)?),
        Cmd::Archive(ArchiveCmd::Run) => return finish(&archive::run(&load()?)?),
        Cmd::Archive(ArchiveCmd::Plan { json }) => {
            let cfg = load()?;
            let known = archive::open(&cfg, false)?.manifest;
            let items = archive::plan(cfg.archive()?, &known, state::now())?;
            print_plan(&items, json)?;
        }
        Cmd::Archive(ArchiveCmd::Find { query, json }) => {
            let known = archive::open(&load()?, false)?.manifest;
            for e in archive::find(&known, &query) {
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
            let o = archive::open(&load()?, false)?;
            println!(
                "{}",
                archive::get(&o.store, &o.manifest, &dest, &to)?.display()
            );
        }
        Cmd::Status { limit, json } => {
            let st = State::load(&paths::state_dir())?;
            let recent = &st.runs[st.runs.len().saturating_sub(limit)..];
            if json {
                recent
                    .iter()
                    .try_for_each(|r| serde_json::to_string(r).map(|s| println!("{s}")))?;
            } else if recent.is_empty() {
                println!("no runs yet");
            } else {
                let now = state::now();
                for r in recent.iter().rev() {
                    println!(
                        "{:>6} ago  {:<8} {:<15} {:>10}  {}  {}",
                        ago(now.saturating_sub(r.finished)),
                        format!("{:?}", r.job),
                        format!("{:?}", r.outcome),
                        human_bytes(r.bytes_uploaded),
                        r.snapshot_id
                            .as_deref()
                            .map_or("-", |s| &s[..s.len().min(8)]),
                        r.message.as_deref().unwrap_or(""),
                    );
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Print the run record; exit code from its outcome.
fn finish(run: &Run) -> Result<ExitCode> {
    println!("{}", serde_json::to_string(run)?);
    Ok(match run.outcome {
        Outcome::Success | Outcome::Skipped => ExitCode::SUCCESS,
        Outcome::Partial => ExitCode::from(3),
        Outcome::QuotaExhausted => ExitCode::from(75),
        Outcome::Failed => ExitCode::FAILURE,
    })
}

fn print_plan(items: &[archive::Item], json: bool) -> Result<()> {
    use archive::Action;
    let (mut n_arch, mut n_dup, mut n_skip, mut b_arch, mut b_dup) = (0, 0, 0, 0, 0);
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
            "\narchive {n_arch} ({}), dedup {n_dup} ({}), skip {n_skip}; frees {}",
            human_bytes(b_arch),
            human_bytes(b_dup),
            human_bytes(b_arch + b_dup)
        );
    }
    Ok(())
}

fn ago(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}
