//! Interactive restore (`cloudy backup restore`): pick a snapshot, then
//! files and folders, with fzf. They land in a new folder under
//! `~/Downloads`; nothing existing is ever overwritten.

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::restic::Restic;

#[derive(Deserialize)]
struct Snapshot {
    short_id: String,
    time: String,
    hostname: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct Node {
    struct_type: String,
    #[serde(default)]
    path: String,
    #[serde(default, rename = "type")]
    kind: String,
}

/// Restore picked paths of `snapshot` (picked too, if `None`) into a new
/// folder under `downloads`; returns that folder.
pub fn interactive(restic: &Restic, snapshot: Option<String>, downloads: &Path) -> Result<PathBuf> {
    ensure!(
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
        "restore is interactive; run it in a terminal"
    );
    let snap = match snapshot {
        Some(s) => s,
        None => {
            let out = restic
                .command()
                .args(["snapshots", "--json"])
                .stderr(Stdio::inherit())
                .output()
                .context("spawn restic")?;
            ensure!(out.status.success(), "restic snapshots: {}", out.status);
            let mut snaps: Vec<Snapshot> = serde_json::from_slice(&out.stdout)?;
            snaps.sort_by(|a, b| b.time.cmp(&a.time));
            let lines = snaps.iter().map(|s| {
                format!(
                    "{}  {}  {}  {}",
                    s.short_id,
                    s.time.get(..16).unwrap_or(&s.time),
                    s.hostname,
                    s.tags.join(",")
                )
            });
            let picked = fzf(
                lines,
                &["--prompt", "snapshot> ", "--header", "newest first"],
            )?;
            match picked.first().and_then(|l| l.split_whitespace().next()) {
                Some(id) => id.to_owned(),
                None => bail!("nothing picked"),
            }
        }
    };

    let mut ls = restic
        .command()
        .args(["ls", "--json", &snap])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("spawn restic")?;
    let stdout = ls.stdout.take().context("restic ls stdout")?;
    let nodes = BufReader::new(stdout)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Node>(&l).ok())
        .filter(|n| n.struct_type == "node")
        .map(|n| {
            if n.kind == "dir" {
                format!("{}/", n.path)
            } else {
                n.path
            }
        });
    let picks = fzf(
        nodes,
        &[
            "--multi",
            "--prompt",
            "restore> ",
            "--header",
            "TAB selects several, Enter restores; nothing is overwritten",
        ],
    )?;
    let _ = ls.kill();
    let _ = ls.wait();
    ensure!(!picks.is_empty(), "nothing picked");

    let target = new_dir(downloads, &format!("Restored {}", stamp()?))?;
    for p in &picks {
        let name = Path::new(p.trim_end_matches('/'))
            .file_name()
            .context("path without a name")?;
        let dest = target.join(name);
        if let Some(dir) = p.strip_suffix('/') {
            eprintln!("restoring folder {dir}");
            let status = restic
                .command()
                .arg("restore")
                .arg(format!("{snap}:{dir}"))
                .arg("--target")
                .arg(&dest)
                .status()?;
            ensure!(status.success(), "restic restore {dir}: {status}");
        } else {
            eprintln!("restoring file {p}");
            let file = std::fs::File::create_new(&dest)
                .with_context(|| format!("create {}", dest.display()))?;
            let status = restic
                .command()
                .args(["dump", &snap, p])
                .stdout(file)
                .status()?;
            ensure!(status.success(), "restic dump {p}: {status}");
        }
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener).arg(&target).status();
    Ok(target)
}

/// Lines picked in fzf; empty when cancelled.
fn fzf(lines: impl Iterator<Item = String>, args: &[&str]) -> Result<Vec<String>> {
    let mut child = Command::new("fzf")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("spawn fzf (is it on PATH?)")?;
    if let Some(mut stdin) = child.stdin.take() {
        for l in lines {
            // fzf closes stdin once the user picks; stop feeding then.
            if writeln!(stdin, "{l}").is_err() {
                break;
            }
        }
    }
    let out = child.wait_with_output()?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect())
}

/// `2026-12-13 18.05`, local time.
fn stamp() -> Result<String> {
    let out = Command::new("date").arg("+%Y-%m-%d %H.%M").output()?;
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// `parent/name`, or `parent/name 2`, ... whichever does not exist yet.
fn new_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    for n in 1.. {
        let p = if n == 1 {
            parent.join(name)
        } else {
            parent.join(format!("{name} {n}"))
        };
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("create {}", p.display())),
        }
    }
    bail!("no free folder name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_dir_never_reuses() {
        let d = tempfile::tempdir().unwrap();
        let a = new_dir(d.path(), "Restored x").unwrap();
        let b = new_dir(d.path(), "Restored x").unwrap();
        assert_ne!(a, b);
        assert!(b.ends_with("Restored x 2"));
    }
}
