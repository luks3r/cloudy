# 0011 Archive rules v2: typed, explicit built-in override

Status: accepted (supersedes 0009)

Context: Under 0009 any user `archive` rule beat a built-in skip, so a broad rule (`name = "*"`, only to set an age) archived git repos and installers. Rule shape errors surfaced only at run time.

Decision: Same TOML shape plus `override_builtin` (default false). User rules first; the first matching user rule decides, but an `archive` rule wins over a matching built-in skip only with `override_builtin = true`; otherwise the skip reason names the flag. Rules parse into a tagged type (`Rule { matcher, policy }`): a rule needs `name` and/or `contains`; `min_age_days` and `override_builtin` exist only on `archive`; `contains` is a relative path without `..`; globs are validated. Built-ins stay `contains .git` and installer globs. Rules only decide; they never delete.

Consequences: Configs relying on implicit override (`*.pkg` → archive) need `override_builtin = true`. Trashing rule-skipped entries would need its own ADR.

Revisit when: directories get archived, or an organize step needs the same predicates.
