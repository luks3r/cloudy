# 0005 JSON state file until a catalog is needed

Status: accepted

Context: Phase 1 state = run history + upload ledger. Small, single writer.

Decision: `~/.local/state/cloudy/state.json`, atomic write (per-pid tmp + rename), last 500 runs kept. Jobs hold an exclusive file lock (`lock`) from state load to save, so backup and archive runs serialize.

Consequences: No DB dependency. Jobs never run in parallel.

Revisit when: catalog/search lands or concurrent writers appear → SQLite.
