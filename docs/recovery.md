# Recovery without cloudy

Everything is readable with plain `rclone` and `restic` plus the secrets in the Proton Pass item named in `[setup]` (fields below). Keep the Proton account password, recovery phrase and 2FA backup codes on paper.

| Field | Used for |
|---|---|
| `password` | restic repository password |
| `archive_password`, `archive_salt` | rclone crypt `password`, `password2` of the archive |
| `drive_client_id`, `drive_client_secret` | the Google OAuth client; **required**: scope `drive.file` only sees files this client made |
| `drive_token` | saved sign-in (optional; without it rclone opens a browser) |

## 1. Drive remote
```sh
rclone config create gdrive drive scope=drive.file client_id=<drive_client_id> client_secret=<drive_client_secret>
```

## 2. Backup (restic)
Repository: `rclone:gdrive:<backup.repo_path, {host} = machine name>` (default `cloudy/backup/<host>`).
```sh
export RESTIC_REPOSITORY=rclone:gdrive:cloudy/backup/<host> RESTIC_PASSWORD_COMMAND='printf %s "<password>"'
restic snapshots
restic restore latest --target ~/restored --include /Users/me/Documents
```

## 3. Archive (rclone crypt)
```sh
rclone config create archive crypt remote=gdrive:<archive.path, default cloudy/archive> password=<archive_password> password2=<archive_salt> --obscure
rclone lsf archive:<archive.prefix>/          # Category/name (older items: Category/YYYY-MM/name)
rclone copy archive:<archive.prefix>/Documents ~/restored
```
Original paths and SHA-256 of every archived item: `archive:<prefix>/.cloudy/manifests/*.jsonl` (one per machine). Folders (`"folder":true`) hash as SHA-256 over `<relative path>\0<file sha256>\n` in path order (ADR-0015).
