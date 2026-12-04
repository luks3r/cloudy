//! CLI entry. Exit codes: 0 success/skipped, 1 failed, 3 partial, 75 quota exhausted.

mod backup;
mod config;
mod paths;
mod remote;
mod state;

use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::{Parser, Subcommand};

use config::Config;
use state::{Outcome, State};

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
    /// Run backups and inspect history.
    #[command(subcommand)]
    Backup(BackupCmd),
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
    /// Show recent runs.
    Status {
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        json: bool,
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
        Cmd::Backup(BackupCmd::Run { dry_run }) => {
            let run = backup::run(&load()?, dry_run)?;
            println!("{}", serde_json::to_string(&run)?);
            return Ok(match run.outcome {
                Outcome::Success | Outcome::Skipped => ExitCode::SUCCESS,
                Outcome::Partial => ExitCode::from(3),
                Outcome::QuotaExhausted => ExitCode::from(75),
                Outcome::Failed => ExitCode::FAILURE,
            });
        }
        Cmd::Backup(BackupCmd::Status { limit, json }) => {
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
                        "{:>6} ago  {:<15} {:>10}  {}  {}",
                        ago(now.saturating_sub(r.finished)),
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
