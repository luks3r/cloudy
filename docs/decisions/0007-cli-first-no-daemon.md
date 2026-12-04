# 0007 CLI first, no daemon yet

Status: accepted

Context: Option of a client/daemon split (like Emacs server or hyprctl ↔ Hyprland). Current jobs are periodic batch work.

Decision: One binary, subcommands, scheduled by systemd timers / launchd agents. Job logic lives in core functions (`plan` → `run`) that take config and return data; CLI only parses args and prints.

Consequences: No IPC, no long-lived process to supervise. Adding a daemon later = new transport over the same core (`cloudy daemon` + unix socket, JSON lines).

Revisit when: hydration (FUSE/File Provider) or real-time FS events are needed.
