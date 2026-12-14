# 0024 Bring back: an archived item replaces its link again

Status: accepted

Context: A link left by `archive.links` (ADR-0021) reads through, so uploads and opening work, but copying it (Finder, `cp -R`, `rsync`, `zip`) copies the link, and offline it fails. The item must come back as a real file on demand, without the next run archiving it again at once. iCloud-like placeholders in `~/Downloads` itself are a separate feature (whole folders in the Finder domain), not part of archive.

Decision: `cloudy archive bring-back <links>…`: the link's target, under the Finder domain, names the archive path; download into a temp dir beside the link, check against the manifest hash (tree hash for folders), set the manifest mtime, mark it with xattr `dev.cloudy.returned` = now, then `renamex_np(RENAME_SWAP)` with the link, so the path is never missing; if anything but a link to that archive item was there by then, swap back and leave both; delete the download only if what came back is provably it (same inode), else keep the temp dir and name it. The archive copy stays. `plan` skips a marked item until `min_age` has passed since the mark ("brought back Nd ago"); after that it goes back as a dedup (no upload). Finder: Cloudy.app declares an `NSServices` item "Bring Back from Cloudy" for `public.symlink`. LaunchServices starts the app for it; it runs `cloudy` through the login shell (`$SHELL -l`, paths as arguments), so cloudy and rclone are found wherever installed, so macOS asks once for Downloads access for Cloudy.app. Errors show in an alert.

Consequences: `cloudy serve` cannot do it: started through CloudyRunner, its child is not allowed to claim the Mach service, and without the runner it has no Downloads access. Birth time follows the mtime. No progress shown while a large item downloads. macOS only (links are).

Revisit when: synced folders (iCloud-like) land, or Finder writes (phase 3) make links unnecessary.
