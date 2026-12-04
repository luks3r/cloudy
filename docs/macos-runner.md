# macOS runner: build and grant

Why: ADR-0008. Needs Xcode; no sudo, no paid account.

1. Signing identity (once): Xcode → Settings → Accounts → add Apple ID → Manage Certificates → `+` Apple Development. `security find-identity -v -p codesigning` must list it; if not (`errSecInternalComponent` on sign), import the [WWDR G3 intermediate](https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer): `security import AppleWWDRCAG3.cer -k ~/Library/Keychains/login.keychain-db`. Without an identity `install.sh` signs ad-hoc; it still works, but each runner rebuild needs a new grant.
2. Build + install: `macos/CloudyRunner/install.sh` → `~/Applications/CloudyRunner.app` (a copy, never a store symlink). Rerun only when `macos/CloudyRunner` changes.
3. HM: `services.cloudy.macosRunner = "${config.home.homeDirectory}/Applications/CloudyRunner.app";`, then switch.
4. Grant (once): `launchctl kickstart gui/$UID/org.nix-community.home.cloudy-archive`, then click Allow on the "CloudyRunner … Downloads folder" prompt. Unattended alternative: System Settings → Privacy & Security → Full Disk Access → `+` CloudyRunner.app.
5. Check: `~/Library/Logs/cloudy-archive.log` has no `Operation not permitted`.

Remove stale grants for `bash` or `.cloudy-wrapped` in Privacy & Security → Files & Folders; they break on the next Nix update anyway.
