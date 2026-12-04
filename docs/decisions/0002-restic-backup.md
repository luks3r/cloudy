# 0002 restic for backups, via rclone backend

Status: accepted

Context: Need encrypted, deduplicated, verifiable snapshots, recoverable without cloudy.

Decision: Drive restic with `--json`. Repo URL `rclone:<remote>:<path>`; provider flags passed via `-o rclone.args`. Default pack size 64 MiB to cut Drive API calls.

Consequences: Recovery possible with plain restic + rclone. cloudy parses restic JSON; restic version changes may need updates.

Revisit when: restic JSON output breaks, or a need restic can't meet (e.g. per-file archive access).
