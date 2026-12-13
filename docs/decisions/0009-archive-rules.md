# 0009 Archive rules

Status: superseded by 0011

Context: Not everything in Downloads deserves remote space: git repos already live on remotes; installers (DMG, PKG…) are re-downloadable. Users need their own exclusions and exceptions without restating defaults.

Decision: `[[archive.rules]]`: `name` glob (`*`, `?`, case-insensitive) and/or `contains` (relative path that must exist inside the entry), `action` = `skip` | `archive` (+ optional `min_age_days`). User rules run first, then built-ins (`rules::builtin`: `contains .git`, installer globs); first match wins. An `archive` rule overrides a built-in skip. Rules only decide; they never delete. Own module `rules`.

Consequences: Plan shows the matching rule as the skip reason. No regex, no path globs, no size/age predicates yet. `partial_suffixes` stays separate (in-progress downloads, not policy).

Revisit when: directories get archived (rules must then apply inside trees), or an organize/stale-move step needs the same predicates.
