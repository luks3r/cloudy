# Architecture

Current state only. Decisions: `decisions/index.md`.

## Flow
```
HM module ──generates──▶ ~/.config/cloudy/config.toml
systemd timer / launchd agent per job ──▶ cloudy {archive,backup} run
  macOS: launchd ──▶ ~/Applications/CloudyRunner.app ──spawn──▶ cloudy   (TCC identity, ADR-0008)

archive: lock ─▶ identify (.cloudy/archive-id) ─▶ plan (rules, age, category,
         fingerprint, sha256, dedup vs manifest)
         ─▶ rclone copyto --immutable ─▶ :crypt over gdrive:Archive
         ─▶ cryptcheck ─▶ claim (rename + identity) ─▶ manifest append+fsync ─▶ OS trash
         ─▶ mirror manifest to .cloudy/manifests/<writer-id>.jsonl
backup:  restic (--json) ─▶ rclone serve restic --stdio ─▶ gdrive:restic

state: ~/.local/state/cloudy/{state.json, lock, writer-id, archive-<id>.jsonl}
```

## Modules (`src/`)
| Module | Owns |
|---|---|
| `main` | CLI (clap), output, exit codes |
| `paths` | XDG config/state dirs (same layout on macOS) |
| `config` | TOML schema, defaults, validation |
| `remote` | `Profile` (provider limits as data), restic repo URL, upload-limit detection |
| `store` | archive rclone I/O: crypt layer, archive id/key check, upload/verify/cat/rcat/download |
| `manifest` | archive JSONL entries, sha/dest indexes, local append+fsync |
| `archive` | plan / run / find / get, fingerprints, categories, trash |
| `rules` | archive rules: user + built-in skip/archive policy (ADR-0009) |
| `backup` | restic invocation, summary parsing, outcome |
| `state` | run history (all jobs), upload ledger, quota check, job lock, writer id |

## CLI
`archive plan|run|find|get` · `backup run` · `init` (restic repo) · `status` · `config show`

## External
- `restic`, `rclone` on PATH (Nix wrapper provides them).
- macOS: `macos/CloudyRunner` (C, Xcode-built, user-installed; steps: `macos-runner.md`).
- `rclone.conf` user-managed, mutable (OAuth refresh); holds only the base remote. Crypt is built per call.
- Passwords from `password_command` (Keychain / secret-tool / Proton Pass CLI).

## Outcomes
`success` · `partial` (some files failed / restic exit 3) · `quota_exhausted` (Drive 750 GB/day) · `skipped` (ledger says quota spent) · `failed`.

## Limits
- Archive: top-level non-empty regular files only; directories skipped. Age = max(birth time, mtime).

## Next
- Archive directories (whole-tree, settle by newest mtime).
- Stale-file handling for rule-skipped entries (organize-style move to a local folder, or trash) + desktop notification.
- Retention + `restic check` for backup.
- Proton Drive profile tuning.
