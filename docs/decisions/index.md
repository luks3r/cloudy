# Decisions

| # | Title | Status |
|---|---|---|
| [0001](0001-rclone-transport.md) | rclone is the transport for all remotes; provider quirks as data | accepted |
| [0002](0002-restic-backup.md) | restic for backups, via rclone backend | accepted |
| [0003](0003-nix-generates-config.md) | Nix generates config; app is Nix-agnostic; XDG paths on all OSes | accepted |
| [0004](0004-single-crate.md) | Single crate until real boundaries appear | superseded by 0010 |
| [0005](0005-json-state.md) | JSON state file until a catalog is needed | accepted |
| [0006](0006-encrypted-archive.md) | Archive: encrypted rclone files, manifest as truth, trash after verify | accepted |
| [0007](0007-cli-first-no-daemon.md) | CLI first, no daemon yet | superseded by 0019 |
| [0008](0008-macos-tcc-runner.md) | macOS TCC runner app spawns cloudy | accepted |
| [0009](0009-archive-rules.md) | Archive rules: user globs before built-ins (git, installers), first match wins | superseded by 0011 |
| [0010](0010-hexagonal-workspace.md) | Hexagonal workspace: pure core + adapters; invariants in types | accepted |
| [0011](0011-archive-rules-v2.md) | Archive rules v2: typed, built-in skips need explicit override | accepted |
| [0012](0012-backup-upkeep.md) | Backup upkeep: opt-in retention, check + canary restore test, quiet offline skips | accepted |
| [0013](0013-shared-archive-namespace.md) | Archive shares its crypt namespace (salt, prefix); `cloudy mount` at ~/Archive | accepted |
| [0014](0014-secrets-setup.md) | Secrets: generated into Proton Pass, copied to the OS credential store by `cloudy setup` | accepted |
| [0015](0015-archive-folders.md) | Archive whole folders as one unit (tree fingerprint, tree hash) | accepted |
| [0016](0016-targets-and-services.md) | Several targets; rclone providers as data, per-target encryption, services (Immich) as a new port | accepted (direction) |
| [0017](0017-progress-output.md) | Progress port; summary on a terminal, JSON otherwise | accepted |
| [0018](0018-macos-file-provider.md) | macOS hydration: File Provider extension signed with a free Apple Development cert | accepted (spike) |
| [0019](0019-file-provider-ipc.md) | File Provider ↔ cloudy over an on-demand XPC Mach service; contents as file descriptors | accepted (spike) |
| [0020](0020-finder-read-only.md) | Finder: read-only Archive domain; `cloudy serve` speaks XPC in Rust (only `unsafe` module) | accepted |
| [0021](0021-finder-uploads-and-links.md) | Finder: upload badges while archiving; optional symlinks left in Downloads (`archive.links`) | accepted |
| [0022](0022-flat-archive-layout.md) | Flat `<Category>/<name>` layout, file dates in the manifest, `archive run <paths>` | accepted |
| [0023](0023-seamless-swap.md) | Finder shows a verified item as archived (and cloudy waits for it) before the link replaces the original; links keep the original's mtime | accepted |
| [0024](0024-bring-back.md) | `archive bring-back` (Finder service in Cloudy.app) swaps a link for its checked item; runs leave it `min_age` again | accepted |
