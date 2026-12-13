# 0012 Backup upkeep: opt-in retention, check + canary restore test, quiet offline skips

Status: accepted

Context: A backup that is never pruned fills the remote; one never read back may be unrestorable; a scheduled job that fails silently is worse than none. Deleting snapshots is destructive.

Decision: After each successful snapshot, `backup run` does upkeep when due: `forget --prune` for this host every `prune_every_days`, only when `retention` is set (empty = never forget); `check --read-data-subset` plus a restore test (`dump` of a canary file written before the snapshot) every `check_every_days`. Stale locks are removed (`unlock`, never `--remove-all`) first. Upkeep failure fails the run. A probe (`cat config`) before the snapshot skips the run when the password command fails or the repository is unreachable. The core decides alerts: failed runs, and no successful backup for `alert_after_days`; the CLI sends a desktop notification.

Consequences: Prune and check add minutes to some runs. Canary lives in the state dir and is always backed up. Skips are logged, not alerted, until they pile up.

Revisit when: a daemon exists (upkeep could run on its own schedule), or restic adds native canaries.
