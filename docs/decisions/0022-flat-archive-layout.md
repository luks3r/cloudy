# 0022 Flat archive layout; dates in the manifest; selective runs

Status: accepted (supersedes the `<YYYY-MM>` level of 0006 and 0015)

Context: `<Category>/<YYYY-MM>/<name>` repeated the file's date in a folder, which file metadata already carries. Finder showed the archive time, not the file's dates. Before archiving real Downloads the user wants to pick items by hand.

Decision: New items go to `<Category>/<name>` (folders: `Folders/<name>`). A path holding other content, or lying inside or above an archived path, gets the next Finder-style name: `<stem> 2.<ext>`, `<stem> 3.<ext>`… (folders and names without extension: `<name> 2`). Manifest entries record the local file's `modified` and `created` (birth) times; Finder shows them (`created` falls back to `modified`, older entries to `archived_at`). rclone keeps the mtime on the remote too. `archive plan|run <paths>…` limits the run to those top-level source items; a path that is not one is an error. Existing entries keep their paths.

Consequences: Name collisions are common without the month level, so numbered names appear. A dedup still points at the first copy whatever its name. Plain-rclone recovery sees one folder per category.

Revisit when: a category grows too large to browse.
