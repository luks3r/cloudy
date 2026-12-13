# 0004 Single crate until real boundaries appear

Status: superseded by 0010

Context: Early project; crate splits are cheap later, costly to undo when premature.

Decision: One binary crate, modules per concern.

Consequences: Fast iteration, one Cargo.toml.

Revisit when: a component needs separate build/test/reuse (daemon, FFI for macOS File Provider, shared lib).
