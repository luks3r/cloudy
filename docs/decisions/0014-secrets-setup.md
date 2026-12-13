# 0014 Secrets: generated into Proton Pass, copied to the OS credential store by `cloudy setup`

Status: accepted

Context: Every machine needs the same restic and archive keys plus a Drive sign-in; losing them loses the data. Unattended runs cannot unlock a password manager. rclone's shared Google OAuth client is retired, so each user needs their own.

Decision: `[setup]` names one Proton Pass item and a keychain service. `cloudy setup` (interactive, idempotent) creates the item with random secrets on the first machine and reads it on the others; walks through creating a Google OAuth client once (id/secret saved to the item); creates the Drive remote from the saved token or a browser sign-in (token then saved); copies secrets into Keychain / Secret Service (accounts `restic-password`, `archive-password`, `archive-salt`) and checks the config's `*_command`s print them; creates the restic repository if missing. It never replaces a differing secret. `cloudy doctor` checks the same things read-only.

Consequences: Recovery = Proton account + this repo's config. rclone.conf holds only the Drive token (mode 0600). Secrets briefly pass argv for `security add-generic-password` and `rclone config create` (single-user machines).

Revisit when: another password manager is needed (make the item store a port), or multi-user machines.
