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

## Gotchas
- Replacing the app bundle drops the pluginkit registration: rerun `pluginkit -a`.
- First listing after `add` can time out (ETIMEDOUT/EDEADLK) while the domain initializes.
- With the extension unregistered, a read of a dataless file once returned 0 bytes to `shasum` instead of an error. Unverified whether the tool or the system swallowed the error; check before trusting reads.
- `fileproviderctl` has no `evict` here; use the API.
