# Changelog

All notable changes to **grein** are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.10.0] - 2026-12-05

### Added
- **Profile Roots (`grein.db` & Root-as-Workspace):** Every depth-0 root in `ᛇ Grein` is now a workspace + profile container (`(workspace_root, profile_id)`), with legacy roots migrated automatically on startup and all child threads/shells inheriting their root's profile.
- **Two-Tier Profile Isolation & Podman Runtime:** Added `AgentIsolationPort` and `ContainerRuntimePort` with both `HostIsolatedConfigProvider` (scoped `GREIN_MCP_CONFIG` `mcp.json`, host env injection/scrubbing, `mcpServers` in ACP `session/new`, and per-profile `PolicyGate` tool globs & security tightening) and `PodmanPodIsolationProvider` (root Podman pods `grein-pod-<profile>-<shortid>`, read-only workspace/config mounts, MCP sidecars, stdio agent launch, and clean pod teardown).
- **`grein profile` CLI & `-p`/`--profile` Flag:** Added `grein profile list|show|create|edit|import|export|delete|default` (`$VISUAL`/`$EDITOR` TOML template round-trips), global `-p`/`--profile <NAME>` (composable with `--sandbox`), and an informational `container_runtime` (`podman`) check in `grein doctor`.
- **TUI Profile Badges, Picker & Guarded Switch Modal:** Added colored `[badge]` tags on non-default roots, status-bar profile pills (suppressed when only `"default"` is active), `P` / `/:profile` / `:profile` picker modal, `/:new --profile <name>`, `Default profile` in `Settings`, and a `y/n` `prompt_on_enter` modal when entering guarded profiles from another profile in `WRITE` mode.
- **`Alt+V` / `Option+V` Image Paste & WSLg Fixes:** Added `Alt+V` (Linux/WSL) and `Option+V` (macOS Option-as-Meta) image paste in `Composer`, kernel-release WSL detection for stripped `tmux`/daemon environments, and Windows Explorer `GetFileDropList()` support in `WslPowershellImageReaderBackend`.

### Fixed
- **WSLg `powershell.exe` Clipboard Fallback:** Fixed `read_image_with_backends` so empty or broken WSLg `wl-paste` / `xclip` sockets fall through to `powershell.exe` instead of short-circuiting or surfacing false `Connection refused` errors when no image is copied on Windows.

## [0.9.1] - 2026-12-05

### Added
- **WSL & Native Clipboard Image Capture:** Added `WslPowershellImageReaderBackend` (`powershell.exe` / `clip.exe` fallbacks) alongside macOS `pngpaste` / `osascript` JXA fixes, Wayland `wl-paste --no-newline`, X11 `xclip`, and dragged local image path detection (`BMP`/`TIFF` staged disk attachment fallback).
- **`PolicyGate` Smart Tool Matching & Rich Permission Modal:** Added `claudeToolName`-aware tool classification, `Safe defaults` / `Ask always` / `Auto-approve all` toggle in `Settings`, optional `policy.toml` overlays, `(1/N)` queued permission badges, and `[y/a/t/n/↑↓/1..9]` controls.
- **`Shift+Tab` Mode Cycling & Sibling Navigation:** `Shift+Tab` cycles ACP `mode` when no completion popup is active; sidebar `:` palette exposes `:mode`, `:model`, `:effort`, and `:<provider>` entries; preserved multi-root `cwd` inheritance on child spawns.

### Fixed
- **Markdown Rendering:** Preserved inline-code spans inside `[label](url)` links and fixed adaptive spacing around multi-line bullets.

## [0.9.0] - 2026-12-04

### Added
- **Transparent Auto-Server & Hot-Reload:** Launching `grein` auto-starts or attaches to the global background daemon (`$XDG_RUNTIME_DIR/grein/daemon.sock`) with exponential-backoff reconnection and `/:reload` / `/:reload --server` binary hot-swap (`exec()`).
- **Unified Global Storage & Non-Git Shadow Snapshots:** Migrated legacy per-workspace SQLite stores into `$XDG_STATE_HOME/grein/session.db` and added `RoutingWorkspaceIsolator` (`GitWorktreeDriver` + `ShadowCopyIsolator` copy-on-write snapshots).
- **VT100 CSI/CR Fidelity & Live Shimmer Checklists:** Fixed progress bar overwrites (`\r`, `CSI ?2026`, `CSI F/E/s/u`), added `TodoWrite`/`TaskCreate`/`TaskUpdate` live shimmer checklists, GFM box-drawn tables, and `Default` Option 1 hanging-indent list wrapping.
