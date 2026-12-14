# 0023 Seamless swap: Finder shows the archived item before the local one goes

Status: accepted (refines 0021)

Context: With `archive.links`, a link replaced the original before Finder had re-read the archive, so for up to a minute it led to a still-"uploading" folder (no read permission, red circle). The link's own times (now) moved it in a by-date sort.

Decision: After verify, `archive run` sets `Uploading::verified` (the checked hash) and emits `Event::Verified`. `cloudy serve` then shows the item as archived: readable, its contents fetched and hash-checked as usual, since the remote copy is complete. On macOS, `finder::Signaling` runs `Cloudy signal --wait` (working-set signal, then `waitForStabilization`), capped at 30 s. Only then claim → journal → trash → link; the original stays in place while waiting. The link gets the original's mtime (no-follow `utimensat`); macOS moves its birth time back along. Manifest `modified` of a folder is its own mtime, not its newest entry's.

Consequences: Each archived item waits for Finder, about 0.2 s, or up to 20 s when `cloudy serve` has to start cold. A verify that is not followed by a commit (changed file) leaves the item shown until the next signal drops it. The link's "Date Added" is still the swap time. While uploading, the item in Finder → Cloudy stays unreadable; the original in Downloads is untouched.

Revisit when: Finder writes (phase 3) replace links, or Date Added matters.
