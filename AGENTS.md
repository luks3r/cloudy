# cloudy — agent guide

Personal archive (free disk: Downloads → encrypted Drive) + backup tool. Rust CLI + Nix Home Manager module. Linux (Arch) + macOS.
Pre-alpha, single user. Results over polish.

## Map
- `src/` — single crate. Module docs live in `//!` headers; read them before editing a module.
- `nix/module.nix` — HM module (`services.cloudy`). `flake.nix` — package, module, devShell.
- `macos/CloudyRunner/` — TCC runner app (ADR-0008). Build/grant: `docs/macos-runner.md`.
- `examples/config.toml` — reference config; keep in sync with `src/config.rs`.
- `docs/architecture.md` — current state. `docs/decisions/index.md` — ADR list. `docs/vision.md` — long-term goals.

## Commands
- `nix develop` — toolchain + restic + rclone.
- `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt`.
- `nix build` — packaged, wrapped binary (restic/rclone on PATH).

## Rules
- ADR = current decision, not law. User request conflicts with ADR → do it, mark ADR `superseded`, add new ADR, say so in reply.
- Architecture change → update `docs/architecture.md` + ADR in same commit.
- One fact, one place. Link, don't repeat. Docs terse; no prose padding.
- Provider quirks are data (`remote::Profile`), not new trait impls. See ADR-0001.
- App stays Nix-agnostic: Nix generates config, app reads it. See ADR-0003.
- Never delete user data or remote snapshots without explicit user request.
- Archive invariant: local file goes to OS trash only after remote verify + manifest fsync (ADR-0006). Archive encryption stays on by default.

## Docs format
- ADR: `docs/decisions/NNNN-slug.md`, ≤20 lines: Status, Context, Decision, Consequences, Revisit when. Add line to `index.md`.
- `architecture.md`: facts about what exists now. Plans go in `Next`.
