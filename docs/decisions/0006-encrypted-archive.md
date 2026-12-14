# 0006 Archive: encrypted rclone files, manifest as truth, trash after verify

Status: accepted (extended by 0013: salt, prefix, mount; layout superseded by 0022)

Context: Main goal is freeing disk (Downloads clutter) by moving files to Google Drive. Provider must not read contents or names. Files must stay individually retrievable.

Decision: Archive = plain rclone files under `<Category>/<YYYY-MM>/<name>`, not restic. Encrypted by default via on-the-fly `:crypt` remote; obscured password passed in `RCLONE_CRYPT_PASSWORD` env, never argv/rclone.conf. Marker `.cloudy/archive-id` (encrypted) holds a random archive id and guards against wrong passwords (rclone skips undecryptable names silently). Per file: fingerprint (dev, ino, size, mtime, ctime) before hashing → `copyto --immutable` → `cryptcheck` → claim (atomic rename into a fresh exclusive dir + identity and SHA-256 check; a changed/replaced file is put back, never trashed; orphaned claims are never auto-deleted) → manifest append+fsync → OS trash of the claimed file. Duplicates are verified against their archived copy (symlink named like the remote) before trashing. JSONL manifest (plaintext SHA-256) is the source of truth: local file per archive id, mirrored to `.cloudy/manifests/<writer-id>.jsonl` (random per-machine id; hostname is display only).

Consequences: Recoverable with plain rclone + password (lose password = lose archive). Single remote copy; OS trash is the safety buffer. No per-file versioning. Remote dest taken by unknown content → file stays local, run reports failure. Accepted risk: a process already holding the file open can write to it after the claim's hash check; no path-based scheme prevents that, and a staged copy would not help (the original inode still goes to trash). Such bytes land in the OS trash, not deleted.

Revisit when: second copy needed, directories/bundles must be archived, or hydration (mount/File Provider) lands.
