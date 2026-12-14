# 0021 Finder: upload badges while archiving, optional links in Downloads

Status: accepted (swap order and link times refined by 0023)

Context: Phase 2 of the Finder plan (ADR-0020). The user wants a file being archived to show in Finder at once, with an upload badge, and the option to keep something at its old path in `~/Downloads`.

Decision: Before each upload `archive run` writes the item (`ports::Uploading`: dest, size, folder) to `<state>/uploading.json` through `StateStore::set_uploading`, clears it after verify/commit, and signals Finder per item (`finder::Signaling` progress, macOS). `cloudy serve` shows that item only while a job holds the job lock (a killed run's leftover is ignored): `Manifest::mark_uploading` adds a provisional entry, `browse` marks its node `uploading` (version `uploading`, anchor suffix `-up:<dest>`), fetch refuses it. The extension sets `isUploading`, no capabilities. `archive.links = true` (off by default) leaves a symlink at the old path to the item in the Finder domain after the trash (`LocalFiles::leave_link`, never replaces; macOS only, Linux reports an error). Top-level symlinks are never planned (`EntryKind::Link`), so links are not listed or archived.

Consequences: No byte progress in Finder (remote items have none); the CLI and log keep it. A badge-file write failure never stops a run. The serve probe takes the job lock shared for an instant; a job starting at that moment waits that instant. Links pile up until deleted by hand; deleting one never touches the archive.

Revisit when: Finder writes (phase 3), or links need cleanup rules.
