# macOS Finder: Archive domain

Why: ADR-0018, 0019, 0020. Archived files show in Finder under Locations → Cloudy (`~/Library/CloudStorage/Cloudy-Archive`): placeholders, download on open, Remove Download. Read-only. Needs Xcode command line tools and the free Apple Development identity (`macos-runner.md` step 1); no paid account.

1. HM: `services.cloudy.files.enable = true;` (needs `settings.archive`), then switch. Adds the on-demand agent `cloudy serve` (Mach service `dev.cloudy.serve`; log `~/Library/Logs/cloudy-serve.log`).
2. Build + install: `macos/Cloudy/build.sh install` → `~/Applications/Cloudy.app`, registers the extension, restarts `fileproviderd` (other File Provider apps reconnect within seconds), adds the domain. Rerun only when `macos/Cloudy` changes.
3. Check: `ls ~/Library/CloudStorage/Cloudy-Archive` lists `<Category>/…`; opening a file downloads it; `ls -lO` shows `dataless` for files not downloaded.

While `archive run` uploads a file it shows in Finder with an upload badge (not openable until archived). `archive.links = true` leaves a symlink at the file's old path in `~/Downloads`, pointing at it here, with the original's date; it replaces the original only once Finder shows the item archived (ADR-0021, 0023).

Bring back: select links in Finder → right-click → Services → Bring Back from Cloudy (or `cloudy archive bring-back <links>…`). The item replaces its link, checked against the manifest; the archive keeps its copy; archive runs leave it for `min_age_days` (ADR-0024). First use: allow Cloudy access to Downloads. The menu item missing: `/System/Library/CoreServices/pbs -update`, or enable it in System Settings → Keyboard → Keyboard Shortcuts → Services → Files and Folders. Needs `cloudy` on your login shell's PATH.

Host commands: `~/Applications/Cloudy.app/Contents/MacOS/Cloudy add | remove | list | evict <archive path> | signal [--wait]` (no arguments: Finder services) (`signal`: show newly archived items now, `archive run` does it itself; `--wait`: until Finder caught up; after pointing `settings.archive` at another archive: `remove`, then `add`).

Trouble:
- Listing times out: is the agent loaded (`launchctl print gui/$UID/org.nix-community.home.cloudy-serve`)? Errors are in its log; extension lines: `/usr/bin/log show --last 5m --predicate 'subsystem == "dev.cloudy.app"'` (zsh has a `log` builtin).
- `Cloudy add` fails with -2001/-2014 after a reinstall: `killall fileproviderd`, then `Cloudy add`.
- Remove: `Cloudy remove`, delete the app, disable `files.enable`.
