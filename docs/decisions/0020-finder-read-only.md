# 0020 Finder: read-only Archive domain served by `cloudy serve` in Rust

Status: accepted (phase 1 built). Settles the open question of 0019.

Context: ADR-0019 picked XPC but left open how cloudy speaks it: Rust over the C XPC API, or a Swift shim. Phase 1 of the File Provider plan: browse, open and evict archived files; no writes.

Decision: `cloudy serve` (Rust) listens on `dev.cloudy.serve` itself through `crates/cloudy/src/xpc.rs` (C API, handler blocks via `block2`). That file is the only `unsafe` code; the workspace lint is `deny` instead of `forbid` so it alone can allow it. Core `browse` maps the manifest to a tree: an item id is its archive path; folders above archived items come from paths; inside an archived folder (ADR-0015) the store lists (`rclone lsf`). A top-level file must match its manifest hash on fetch; files inside archived folders have no manifest hash and rely on crypt authentication. The manifest is cached 60 s; the sync anchor is path count + newest archive time, and a changed anchor makes the extension answer `syncAnchorExpired` (the system enumerates again). The app `macos/Cloudy` (host + extension `dev.cloudy.app.files`) stays separate from CloudyRunner, whose rebuild would cost its TCC grant. HM `services.cloudy.files.enable` adds the on-demand agent.

Consequences: One process holds manifest, keys and rclone; no second binary or per-request process (why not the Swift shim). Items offer no write, rename or delete capability. Any process of the same user can query the service (no peer code-signing check: the team id differs per user). New archive items show when the system asks again (phase 2: signal after `archive run`). Reinstalling the app needs `fileproviderd` restarted (`build.sh install` does it).

Revisit when: Finder writes (phase 3), or a peer check becomes worth a per-user requirement string.
