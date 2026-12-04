# 0006 Archive: encrypted rclone files, manifest as truth, trash after verify

Status: accepted

Context: Main goal is freeing disk (Downloads clutter) by moving files to Google Drive. Provider must not read contents or names. Files must stay individually retrievable.

Decision: Archive = plain rclone files under `<Category>/<YYYY-MM>/<name>`, not restic. Encrypted by default via on-the-fly `:crypt` remote; obscured password passed in `RCLONE_CRYPT_PASSWORD` env, never argv/rclone.conf. Encrypted canary `.cloudy/key-check` guards against wrong passwords (rclone skips undecryptable names silently). Upload with `--immutable`, verify with `cryptcheck`/`check`, append+fsync manifest, then OS trash. JSONL manifest (plaintext SHA-256) is the source of truth; per-host mirror at `.cloudy/manifests/<host>.jsonl`. Dedup by manifest hash.

Consequences: Recoverable with plain rclone + password (lose password = lose archive). Single remote copy; OS trash is the safety buffer. No per-file versioning. Remote dest taken by unknown content → file stays local, run reports failure.

Revisit when: second copy needed, directories/bundles must be archived, or hydration (mount/File Provider) lands.
