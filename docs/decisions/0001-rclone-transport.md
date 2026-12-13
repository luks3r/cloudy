# 0001 rclone is the transport for all remotes

Status: accepted (extended by 0016: services beyond rclone)

Context: Targets are Google Drive (primary) and Proton Drive (secondary). Native clients mean OAuth, chunking, pacing, reverse-engineered Proton API.

Decision: All remote I/O goes through rclone. Provider differences (daily upload cap, tps limit, flags) are fields of `remote::Profile`, not trait impls. A trait appears only for a second *kind* of backend (e.g. archive file store vs restic repo).

Consequences: One code path. Bound to rclone flag/behavior changes. Drive 750 GB/day handled via `--drive-stop-on-upload-limit` + local ledger.

Revisit when: rclone lacks a needed capability, or a provider needs logic beyond flags.
