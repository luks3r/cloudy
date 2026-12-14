# 0017 Progress port; human output on a terminal

Status: accepted

Context: `backup run` and `archive run` were silent for hours, then printed a JSON line. Core does no IO (ADR-0010), but only core knows the steps (probe, upkeep) and items. Byte progress is only visible inside the restic/rclone adapters.

Decision: `ports::Progress` receives `Event::Step` (phase) and `Event::Item` (archive item n/of); `()` ignores them. Use cases emit; the CLI's `ui::Ui` renders. Byte progress stays in adapters: restic `--json` status lines (`RESTIC_PROGRESS_FPS=2`), rclone `--use-json-log --stats 1s` on uploads, fed to the same `Ui`. On a terminal: indicatif bar on stderr, finished steps kept as lines with durations, restic upkeep output captured. Elsewhere: one line per step, transfer at most once a minute, tool output passed through. Run results: summary on a terminal, JSON record otherwise or with `--json`. Colour only on a terminal without `NO_COLOR`. restic's JSON stderr is turned into text, for display and the run message.

Consequences: Scripts and launchd logs keep JSON records. Events are best effort; reporting never fails a run. indicatif is a dependency.

Revisit when: a daemon or GUI needs the events (serialize `Event`).
