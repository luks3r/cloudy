# 0015 Archive whole folders as one unit

Status: accepted (resolves 0006's "directories" revisit; `<YYYY-MM>` level superseded by 0022)

Context: Most of a Downloads folder's size is folders (unpacked archives, projects). Per-file archiving inside them would scatter one thing across categories and months.

Decision: A top-level folder is archived as a unit at `Folders/<YYYY-MM>/<name>/…`, settled and filed by its newest entry. Skipped if it holds anything but regular files and folders (symlinks, sockets, unreadable entries) or no files; rules apply as to files (built-in `contains .git` keeps repos). Its fingerprint adds `tree`: a digest of every inner entry's dev, ino, size, mtime and ctime; `same_version` compares dev, ino and `tree` (a moved folder's own times may change). Its hash is a tree hash over `<relative path>\0<file sha256>` in path order. Upload `rclone copy --immutable --create-empty-src-dirs` (resumable); verify `[crypt]check --one-way`: every local file equal. Claim renames the folder into the claim dir and re-walks it; a changed tree is put back. Restore and `get` publish folders by rename after an existence check (only an empty folder made in that instant could be replaced). Manifest entries carry `folder: true`.

Consequences: Hashing reads a whole folder at plan time. A folder that keeps changing never settles. Empty subfolders are kept but not hashed.

Revisit when: per-file dedup inside folders matters, or bundles with symlinks (.app) should be archived.
