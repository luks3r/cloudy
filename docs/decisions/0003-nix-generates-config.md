# 0003 Nix generates config; app is Nix-agnostic

Status: accepted

Context: Both machines move to Home Manager. Want declarative setup without tying the binary to Nix.

Decision: HM module writes `~/.config/cloudy/config.toml` and timers (systemd user / launchd agent). App reads TOML only. Paths are XDG on Linux and macOS (`$XDG_CONFIG_HOME` or `~/.config`, `$XDG_STATE_HOME` or `~/.local/state`). `rclone.conf` stays user-managed and mutable (rclone rewrites OAuth tokens).

Consequences: Works without Nix. Config schema change = update `crates/core/src/config.rs`, `examples/config.toml`, module docs.

Revisit when: secrets need declarative management (sops-nix/agenix).
