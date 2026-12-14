# Spike: File Provider with a free Apple ID

Throwaway. Question: can cloudy ship an iCloud-like File Provider extension
under the zero-cost rule (no paid Apple Developer account)? Answer: yes
(ADR-0018).

Build and try:
```sh
./build.sh                       # SIGN=- for ad-hoc
cp -R build/CloudySpike.app ~/Applications/
pluginkit -a ~/Applications/CloudySpike.app/Contents/PlugIns/CloudySpikeExt.appex
~/Applications/CloudySpike.app/Contents/MacOS/CloudySpike add     # remove | list | evict <name>
ls -lO ~/Library/CloudStorage/CloudySpike-CloudySpike             # dataless placeholders
/usr/bin/log show --last 5m --predicate 'subsystem == "dev.cloudy.spike"'   # zsh has a `log` builtin
```

## Findings (macOS 27.2, Xcode 27.2, 2026-12-14)
| Check | Result |
|---|---|
| Ad-hoc signed | refused: pluginkit never registers it, `add` fails -2001/-2014 |
| Free "Apple Development" cert (personal team) | works; no provisioning profile, only `app-sandbox` entitlement; cert valid 1 year |
| Build | `swiftc` + `codesign`, no Xcode project (`build.sh`) |
| Placeholders | dataless, full size listed, 0 bytes on disk |
| Open | `fetchContents` called, file materialized (20 MB in <1 s, generated) |
| Evict | `NSFileProviderManager.evictItem` (Finder "Remove Download") works with `contentPolicy = .downloadLazily`; default policy refuses ("content policy prevention"); open files: EBUSY |
| Finder | sidebar Locations entry, cloud badge on non-downloaded files |
| Location | only `~/Library/CloudStorage/<App>-<Domain>`; cannot place items inside `~/Downloads` |

## IPC across the sandbox (ADR-0019)
`Server/main.swift` stands in for cloudy (outside the app, ad-hoc signed, launchd agent with `MachServices`); `Ext/Probes.swift` tries each transport at extension start (log lines `PROBE`).

| Transport | Result |
|---|---|
| XPC Mach service + `temporary-exception.mach-lookup.global-name` | ✓ reply; ✓ file descriptor passed, server wrote into the extension's temp file; ✓ launchd starts the server on demand |
| localhost TCP + `network.client` | ✓ |
| Unix socket in `~/.local/state` + `temporary-exception.files.home-relative-path` | ✗ sandbox: `deny network-outbound` |
| Unix socket in app-group container | ✗ `application-groups` without a profile: fileproviderd rejects the extension (-2014); ad-hoc server cannot create the group dir |

No TCC dialog for any of them. Swift XPC gotcha: keep the listener in a global, or ARC cancels it and clients hang.

## Gotchas
- Replacing the app bundle drops the pluginkit registration: rerun `pluginkit -a`.
- First listing after `add` can time out (ETIMEDOUT/EDEADLK) while the domain initializes.
- With the extension unregistered, a read of a dataless file once returned 0 bytes to `shasum` instead of an error. Unverified whether the tool or the system swallowed the error; check before trusting reads.
- `fileproviderctl` has no `evict` here; use the API.
