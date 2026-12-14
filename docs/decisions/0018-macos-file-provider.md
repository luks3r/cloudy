# 0018 macOS hydration: File Provider extension, free signing

Status: accepted (read-only domain built: ADR-0020)

Context: The user archives real Downloads only once access feels like iCloud: placeholders, download on open, evict, Finder badges. Zero-cost rule: no paid Apple Developer account. Spike: `macos/spike-fileprovider/`.

Decision: macOS hydration is an `NSFileProviderReplicatedExtension` (app + `.appex`), signed with the free Apple Development certificate (personal team), built with `swiftc` + `codesign` like CloudyRunner (ADR-0008). Items use `contentPolicy = .downloadLazily`. Ad-hoc signing is not an option: pluginkit refuses it.

Consequences: Archived files live in Finder under Locations (`~/Library/CloudStorage/<App>-<Domain>`), not inside `~/Downloads`; leaving an alias in Downloads is an option to weigh. The sandboxed extension cannot run `rclone` from PATH: it needs cloudy over XPC/socket or a bundled rclone (next ADR). Certificate renewal yearly; reinstall needs `pluginkit -a`.

Revisit when: Apple changes free-account signing, or the extension needs a restricted entitlement.
