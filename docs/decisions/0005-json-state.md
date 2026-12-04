# 0005 JSON state file until a catalog is needed

Status: accepted

Context: Phase 1 state = run history + upload ledger. Small, single writer.

Decision: `~/.local/state/cloudy/state.json`, atomic write (tmp + rename), last 500 runs kept.

Consequences: No DB dependency. Not safe for concurrent writers.

Revisit when: catalog/search lands or concurrent writers appear → SQLite.
