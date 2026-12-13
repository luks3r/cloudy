# 0016 Several targets; services beyond rclone

Status: accepted (direction; nothing built yet)

Context: Goal: more than one backup repository / archive destination (Drive + Proton, 3-2-1) and storage services such as Nextcloud and Immich. Today: one `[backup]`, one `[archive]`, one `state.backup` (`BackupMarks`), and all IO through rclone (ADR-0001). `ArchiveStore` assumes path-addressed files plus `.cloudy/` marker and manifest mirrors.

Decision:
- Provider rclone reaches (Proton Drive, Nextcloud/WebDAV, S3, B2, SFTP) = new `Profile` data, no code. Nextcloud takes this path.
- Engines stay ports (`Snapshots`, `ArchiveStore`); use cases stay generic. A new engine or service = new adapter, never a branch in core.
- Several targets, built when the second one is needed: `backup` and `archive` become maps of named targets; state marks and quota keyed by target name; use cases run once per target. A second backup copy is its own repo (independent failure), not `restic copy`.
- Encryption is a per-target option, chosen by how far the provider is trusted: rclone crypt where the provider must not read contents (Google Drive, the original use), off where it adds nothing or breaks the service (self-hosted Nextcloud, end-to-end Proton Drive, Immich). rclone targets keep `encrypt = true` as default; off stays explicit.
- Services beyond rclone (Immich): new port kind (upload asset, verify by server checksum, find), not `ArchiveStore`; routed by category (e.g. `Images`). `Verified` / `Recorded` invariant unchanged.
- `ArchiveStore` splits into blob ops and manifest home (identify, mirrors) only when a target cannot hold `.cloudy/` files.

Consequences: No code until a second target is real. Config change is cheap (Nix regenerates it); state change needs serde defaults or a one-time migration.

Revisit when: the second target or the first non-rclone service is built.
