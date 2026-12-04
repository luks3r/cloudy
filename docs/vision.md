# Vision

Long-term direction, not a spec. Phases decide what is built.

## Goal
Autonomous personal data management across devices and remotes: backup, archive, on-demand hydration, classification, organization. Opinionated defaults, configurable, minimal intervention. iCloud-like feel where platform allows.

## Principles
- Data safety over efficiency and convenience.
- Observable: state, decisions, failures, reasons.
- Recoverable: interrupted ops, unavailable storage, device loss.
- Vendor independent: data recoverable with plain restic/rclone/age.
- Unavailable storage ≠ deleted data. Missing file ≠ intent to delete replicas.
- Detectors observe, policies decide, adapters execute. No destructive action without verification.

## Capabilities (eventual)
- Backup: restic, encrypted, deduplicated, retention, verification, restore tests.
- Archive: verified remote copy before local eviction; ≥2 copies.
- Hydration: Linux FUSE (rclone mount); macOS File Provider (deferred, no-cost path TBD).
- Classification: deterministic detectors (git, Steam, caches, deps) with evidence + confidence.
- Organization: optional, `organize` (Python) integration.
- Search: catalog-based, no hydration needed.
- Disaster recovery: rebuild from remotes + recovery kit.

## Phases
1. Backup: restic over rclone to Google Drive, HM module, both machines. ← current
2. Proton Drive profile.
3. Archive put/get with verification.
4. Linux hydration (read-only rclone mount).
5. Organize integration, catalog, search.
6. macOS native hydration.

## Constraints
- Zero cost. No paid accounts (incl. Apple Developer).
- No sudo for normal operation.
- Agent-driven development; docs token-lean.
