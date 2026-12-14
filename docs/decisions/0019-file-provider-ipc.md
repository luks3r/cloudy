# 0019 File Provider ↔ cloudy: XPC Mach service, launched on demand

Status: accepted (spike done; nothing built). Supersedes 0007.

Context: The File Provider extension (ADR-0018) is sandboxed and signed with a free cert (no provisioning profile); the archive logic, keys and rclone stay in cloudy (unsandboxed, Nix-built, ad-hoc signed). Spike results, `macos/spike-fileprovider/`: XPC Mach service ✓; localhost TCP ✓ (`network.client`); Unix socket outside the container ✗ (sandbox denies `network-outbound` even with a file exception); app-group container ✗ (the entitlement without a profile makes fileproviderd reject the extension; an ad-hoc process cannot create the group dir).

Decision: `cloudy serve` is a launchd agent with `MachServices` (`dev.cloudy.serve`), started on demand by the first XPC lookup and exiting when idle. The extension gets `temporary-exception.mach-lookup.global-name`. Contents move as file descriptors (`xpc_dictionary_set_fd`): the extension opens a file in its own container, cloudy writes (fetch) or reads (archive) it. Requests are XPC dictionaries; cloudy core stays IO-free behind ports.

Consequences: No always-on daemon; launchd supervises. No secrets, paths or tokens cross the sandbox. Rust needs the C XPC API (blocks via FFI) or a small Swift shim; decide when building phase 1. macOS only; Linux hydration (FUSE) talks to the same core in-process.

Revisit when: Apple drops temporary exceptions for non-App-Store apps, or a provisioning profile becomes free to use.
