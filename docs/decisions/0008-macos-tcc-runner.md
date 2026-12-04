# 0008 macOS TCC runner app

Status: accepted

Context: TCC grants (Downloads, Documents) bind to a code identity. Launchd agents exec cloudy from `/nix/store`; its path and ad-hoc cdhash change on every update, so grants silently vanish (EPERM). The Nix wrapper makes the store `bash` the identity TCC sees.

Decision: `macos/CloudyRunner`, a tiny C app (Xcode, bundle id `io.github.luks3r.cloudy.runner`) installed by copy to `~/Applications`, signed with the free Apple Development identity (ad-hoc fallback). It `posix_spawn`s `cloudy` and waits, never `exec`: the spawned child keeps the app as TCC *responsible process*, so the grant covers cloudy, restic and rclone. HM option `services.cloudy.macosRunner` puts it before cloudy in launchd `ProgramArguments`.

Consequences: One grant survives Nix updates (verified: two store paths with different cdhashes, both attributed to the runner in tccd logs). Building needs Xcode; Nix cannot build or sign it. Ad-hoc builds need a re-grant after each runner rebuild; Apple Development builds do not.

Revisit when: cloudy needs a GUI or File Provider (link logic into a real app), or Apple changes responsibility inheritance.
