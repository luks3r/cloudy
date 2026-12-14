# cloudy

Personal backup and archive for macOS and Linux, on Google Drive, encrypted.

- **Backup**: restic snapshots of your home, hourly by default, with retention, monthly integrity check and restore test, desktop alerts when something breaks.
- **Archive**: old files and folders from Downloads move to an encrypted Drive folder, verified before they go to the OS trash; browse everything at `~/Archive` (mounted, files download on open).

Status: pre-alpha, single user. Design: `docs/architecture.md`, decisions: `docs/decisions/`.

## Install (Home Manager)
```nix
inputs.cloudy.url = "github:luks3r/cloudy";
# home-manager module:
imports = [ inputs.cloudy.homeModules.default ];
services.cloudy = {
  enable = true;
  settings = { /* examples/config.toml as Nix */ };
  macosRunner = "${config.home.homeDirectory}/Applications/CloudyRunner.app"; # macOS, docs/macos-runner.md
  files.enable = true; # macOS: archive in Finder, docs/macos-files.md
};
```
Without Nix: `cargo build --release`, put `restic`, `rclone`, `fzf` on PATH, write `~/.config/cloudy/config.toml` (`examples/config.toml`), schedule `cloudy backup run` / `cloudy archive run`.

## First run, per machine
1. `cloudy setup`: Proton Pass secrets (made on the first machine, read on the others), Google sign-in, keychain, repository.
2. macOS: grant CloudyRunner.app Full Disk Access (setup opens the pane).
3. `cloudy doctor`: everything green?

## Day to day
| | |
|---|---|
| `cloudy backup run` / `archive run` | run now, with progress; `--json` for the run record |
| `cloudy status` / `cloudy health` | recent runs / one line per job, exit 1 if attention needed |
| `cloudy backup restore [--host H]` | pick files from a snapshot into `~/Downloads/Restored <date>` |
| `cloudy archive plan` | what the next archive run would move, and why not the rest |
| `cloudy archive plan\|run <paths>…` | only these items of a source folder |
| `cloudy archive bring-back <links>…` | put archived items back in place of their links (macOS; also Finder → Services) |
| `cloudy archive find <text>` / `get <path>` | search the archive manifest / download a file or folder |
| `cloudy restic <args>` | plain restic against this machine's repository |
| Finder → Locations → Cloudy (macOS) | browse the archive; files download on open, Remove Download frees space; upload badge while archiving; `archive.links` leaves a link in Downloads |

Losing everything else: `docs/recovery.md`.
