# 0010 Hexagonal workspace, invariants in types

Status: accepted (supersedes 0004)

Context: Archive safety (ADR-0006) depended on call order inside one module that mixed rclone, filesystem and policy; use cases could only be tested against real rclone. A daemon or a macOS app (ADR-0007, ADR-0008) will need the same logic without the CLI.

Decision: Cargo workspace. `crates/core` (`cloudy-core`): domain types, config schema, rules, manifest, state, ports (traits) and use cases (`archive`, `backup`); no IO, enforced by `crates/core/clippy.toml` (`disallowed-*`: `std::fs`, `Command`, `env::var`, `SystemTime::now`, print macros). `crates/cloudy`: adapters (`rclone`, `restic`, `local`, `state_file`) and the CLI. Static dispatch (generics), no trait objects. Values are parsed once into newtypes (`#[serde(try_from)]`); a `Config` that exists is valid. Proof tokens `ports::Verified` / `ports::Recorded` have crate-private constructors: `LocalFiles::claim` needs a verified copy, `LocalFiles::trash` a claimed and journaled one (compile_fail doctest). Workspace lints deny `unwrap`/`expect`/`panic`, lossy casts and `_` arms over enums.

Consequences: Use cases are tested with in-memory fakes; adapters keep their real-rclone tests. Adding a port method touches the fakes. `flake.nix` runs clippy as a check.

Revisit when: a second frontend (daemon, app) needs async ports, or the core needs IO it cannot get through a port.
