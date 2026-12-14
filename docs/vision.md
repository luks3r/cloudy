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
- Archive: encrypted by default; verified remote copy before local eviction.
- Hydration: Linux FUSE (rclone mount); macOS File Provider (free Apple Development signing, ADR-0018).
- Synced folders: a whole folder (e.g. Downloads) lives in the Finder domain, iCloud-like: files stay at their paths as placeholders, any app's read downloads them. Separate from archive, which moves settled items out and leaves links.
- Classification: deterministic detectors (git, Steam, caches, deps) with evidence + confidence.
- Organization: optional, `organize` (Python) integration.
- Search: catalog-based, no hydration needed.
- Disaster recovery: rebuild from remotes + recovery kit.
- Targets: several backup repos and archive destinations; rclone providers (Drive, Proton, Nextcloud, S3) and app services (Immich). ADR-0016.

## Phases
1. Archive: Downloads → encrypted Google Drive, dedup, trash after verify. ✓ (files + folders)
2. Backup: restic over rclone to Google Drive, upkeep, alerts, restore. ✓ ← hardening in daily use
3. macOS TCC wrapper app (stable identity for Downloads/Documents access). ✓ ADR-0008
4. Proton Drive profile.
5. Hydration: `cloudy mount` (rclone mount / nfsmount) ✓; organize integration; catalog, search.
6. macOS native hydration: File Provider extension, free signing works (ADR-0018); read-only Archive domain, upload badges, optional Downloads links built (ADR-0020, 0021). Gate for archiving real Downloads.
7. Several targets (second backup copy, second archive destination); Nextcloud profile; Immich for photos. ADR-0016.

## Constraints
- Zero cost. No paid accounts (incl. Apple Developer).
- No sudo for normal operation.
- Agent-driven development; docs token-lean.
