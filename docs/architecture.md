# Architecture

Current state only. Decisions: `decisions/index.md`.

## Flow
```
HM module ──generates──▶ ~/.config/cloudy/config.toml
systemd timer / launchd StartCalendarInterval per job ──▶ cloudy {archive,backup} run
  default: backup hourly at :00, archive daily at 12:30 (`schedule.<job>.{hours,minute}`)
  macOS: launchd ──▶ ~/Applications/CloudyRunner.app ──spawn──▶ cloudy   (TCC identity, ADR-0008)
  macOS: cloudy holds `caffeinate -i -w <pid>` while running; rotates $CLOUDY_LOG_FILE at 5 MB

archive: lock ─▶ quota check ─▶ identify (.cloudy/archive-id) ─▶ plan (all items or
         `<paths>`; rules, age, `<Category>/<name>` (ADR-0022), fingerprint, sha256,
         dedup vs manifest; orphaned claims reported)
         ─▶ per item: <state>/uploading.json + Finder signal (badge, ADR-0021)
         ─▶ rclone copyto --immutable ─▶ :crypt over gdrive:<path>, under <prefix>/ (ADR-0013)
         ─▶ cryptcheck = Verified ─▶ uploading.json `verified` + `Cloudy signal --wait`
         (Finder shows it archived; ADR-0023) ─▶ claim (rename + identity)
         ─▶ journal append+fsync (with file times) = Recorded ─▶ OS trash
         ─▶ link at old path with the original's mtime (`archive.links`, macOS)
         ─▶ macOS: `Cloudy signal` (Finder shows new items)
         ─▶ mirror journal to .cloudy/manifests/<writer-id>.jsonl (one document per machine)
bring-back: Finder service (Cloudy.app) / CLI ─▶ link target = archive path ─▶ download
         beside it, hash-checked ─▶ mtime, xattr dev.cloudy.returned ─▶ swap with the
         link (RENAME_SWAP); plan skips it for min_age (ADR-0024)
files:   Finder ─▶ Cloudy.app extension (sandboxed) ─XPC dev.cloudy.serve─▶ launchd starts
         cloudy serve on demand (exits idle) ─▶ manifest tree (journal read per request,
         mirrors cached 60 s; working set = all
         manifest items, the only container a replicated extension re-syncs) | rclone lsf
         inside archived folders | rclone cat into the extension's fd, hash-checked (ADR-0020)
mount:   cloudy mount ─▶ exec rclone nfsmount (macOS) | mount (Linux) of the whole :crypt
         namespace at archive.mount.point; launchd KeepAlive / systemd Restart
backup:  lock ─▶ quota check ─▶ probe (password, cat config; offline = skipped)
         ─▶ restic backup --host <host> (--json, + canary file)
         ─▶ rclone serve restic --stdio ─▶ gdrive:<repo_path with {host}>
         ─▶ upkeep when due (ADR-0012): unlock stale ─▶ forget --prune (if retention)
            ─▶ check --read-data-subset + dump canary ─▶ alert? ─▶ desktop notification

state: ~/.local/state/cloudy/{state.json, lock, writer-id, canary, archive-<id>.jsonl,
       uploading.json (only while archive uploads)}
```

## Crates (ADR-0010)
`crates/core` (`cloudy-core`): no IO (enforced by its `clippy.toml`). `crates/cloudy`: adapters + CLI; depends on core, never the reverse.

| Core module | Owns |
|---|---|
| `types` | checked newtypes: `Sha256`, `ArchivePath`, `RelPath`, `AbsPath`, `RemoteDir`, `RepoPath` (`{host}`), `Host`, `Days`, `NonEmpty`, ids |
| `config` | TOML schema → valid `Config` (remotes resolved, `Encryption` enum) |
| `remote` | `Profile` (provider limits as data), resolved `Remote` |
| `rules` | archive rules, built-ins, `decide` (ADR-0011) |
| `category` | category of a file |
| `manifest` | archive entries, per-document parsing, sha/dest indexes, malformed-line count |
| `state` | run history, backup marks (last success/prune/check, canary), quota: 24 h block after a provider refusal, else upload ledger |
| `ports` | `ArchiveStore`, `LocalFiles`, `StateStore`, `Snapshots`, `Clock`, `Progress` (steps, items; ADR-0017); proof tokens `Verified`, `Recorded`; `Uploading` (ADR-0021) |
| `archive` | use cases: `plan`, `open`, `run`, `get`, `bring_back`, `verify_item` |
| `browse` | archive as a read-only tree for Finder: `children`, `all` (working set), `item`, `fetch`, sync `anchor` |
| `backup` | use case: `run` (probe, snapshot, upkeep), `alert`, `health` |

| Adapter (`crates/cloudy`) | Implements |
|---|---|
| `rclone` | `ArchiveRemote` (crypt keys in env), `ArchiveStore` (prefix, archive id/key check, upload with live stats, compare/download, list/read, mirrors); provider flags |
| `serve`, `xpc` | macOS `cloudy serve`: requests from the Finder extension; Mach service listener (the only `unsafe` code) |
| `finder` | macOS: `Cloudy signal` per uploaded item, `signal --wait` (≤30 s) after its verify, and after `archive run` (best effort); Finder domain path for links |
| `mount` | `cloudy mount`: stale-mount cleanup, exec rclone with VFS cache |
| `restic` | `Snapshots` (command, JSON status + summary, JSON stderr to text, exit classification, canary, marker excludes) |
| `local` | `LocalFiles` (scan, hash, claim/restore, OS trash, safe download target, links and swapping them back) |
| `state_file` | `StateStore` (JSON state, job lock, writer id, journal append+fsync), clock |
| `config_file`, `paths` | config load, host fallback (short hostname), XDG dirs |
| `power`, `log`, `notify` | macOS keep-awake, launchd log rotation, desktop notifications |
| `setup`, `secrets`, `doctor` | one-time setup (Proton Pass, OAuth client, Drive remote, keychain, repo; ADR-0014), read-only checks |
| `restore` | interactive restore: fzf picks, new folder in ~/Downloads, never overwrites |
| `ui` | `Progress` impl: live bar on a terminal (indicatif), sparse lines in logs; colour |
| `main` | CLI (clap), summary on a terminal / JSON otherwise (`--json`), exit codes |

## CLI
`archive plan|run|bring-back|find|get` · `backup run|restore` · `init` (restic repo) · `restic [--host H] <args>` · `mount` · `serve` (macOS) · `setup` · `doctor` · `status` · `health` · `config show`

## External
- `restic`, `rclone`, `fzf` on PATH (Nix wrapper provides them).
- macOS: `macos/CloudyRunner` (C, Xcode-built, user-installed; steps: `macos-runner.md`).
- macOS: `macos/Cloudy` (Swift host + File Provider extension + Finder service, `swiftc` + free signing, user-installed; steps: `macos-files.md`).
- `rclone.conf` mutable (OAuth refresh), mode 0600; holds only the base remote (made by `cloudy setup` or by hand). Crypt is built per call.
- Secrets: Proton Pass item (source) ─`setup`─▶ Keychain / Secret Service ◀─ `*_command` at run time.

## Outcomes
`success` · `partial` (some files failed / restic exit 3) · `quota_exhausted` (Drive 750 GB/day) · `skipped` (provider refused uploads in the last 24 h, or ledger says quota spent) · `failed`.

## Limits
- Archive: top-level non-empty regular files, and folders holding only regular files (ADR-0015). Age = max(birth time, mtime); folders: newest entry. A brought-back item waits `min_age` from its mark too (ADR-0024).

## Next
- Stale-file handling for rule-skipped entries (organize-style move to a local folder, or trash; needs its own ADR) + desktop notification.
- Proton Drive profile tuning.
- Several targets and app services (Immich): direction in ADR-0016.
- Synced folders: iCloud-like placeholders for whole folders (e.g. Downloads) in the Finder domain; a feature apart from archive (vision).
- Finder: link cleanup rules if links pile up. Phase 3: writes from Finder (needs an ADR). Phase 4: packaging, cert renewal check in `doctor`.
