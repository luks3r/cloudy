# 0013 Archive shares its crypt namespace with the user; mounted at ~/Archive

Status: accepted (extends 0006)

Context: The machine already has an encrypted Drive folder (`encrypted/files`, crypt with password + salt) that people browse and fill by hand through a mount. cloudy should archive into it, not into a second silo, and replace the shell script that mounts it.

Decision: `archive.salt_command` feeds crypt `password2` via `RCLONE_CRYPT_PASSWORD2`. `archive.prefix` puts cloudy's files and `.cloudy/` in one folder of the namespace; the rest belongs to the user. Wrong-key check: no marker + empty decrypted namespace over a non-empty raw folder; data in cloudy's folder without a marker is refused. `cloudy mount` serves the whole namespace read-write at `archive.mount.point` (macOS `rclone nfsmount`, Linux `rclone mount`; full VFS cache), keys from the same commands, never rclone.conf. Backups always exclude the mount point.

Consequences: Archived files are browsable at `~/Archive/<prefix>/…` on every machine. Hand edits under the prefix bypass the manifest (`find`/`get` may then miss or fail). Mount and archive run are separate rclone processes; Drive change polling (1 min) reconciles them.

Revisit when: a File Provider replaces the mount, or the manifest must track user files.
