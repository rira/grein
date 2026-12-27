# Grein Architecture

> Authoritative architectural reference for the 5-crate **grein** workspace: hexagonal ports and drivers, constructor dependency injection, multi-provider ACP runtime isolation, zero-bundling typestate plugin bootstrap, client-daemon JSON-RPC 2.0 transport, and SQLite persistence.
> See also: [`README.md`](../README.md) · [`FEATURES.md`](./FEATURES.md) · [`KEYBINDINGS.md`](./KEYBINDINGS.md)

---

## 1. 5-Crate Workspace & Dependency Inversion

The workspace (`Cargo.toml`) is organized into five crates with strict inward dependency inversion toward `grein-core`:

```mermaid
flowchart TB
    CLI["grein-cli<br/>(Bootstrap, Engine, Multi-Provider Runtime, Daemon RPC, CLI, Subagent Watcher)"]
    TUI["grein-tui<br/>(Ratatui 2-Mode UI, Agent Picker, Keymap, Themes, Selection, Autocomplete)"]
    ACP["grein-acp<br/>(ACP Stdio Driver, Framing, Permission Policy Gate)"]
    WS["grein-workspace<br/>(Git Worktrees, Shadow Snapshots, VT100 PTY, Shell Exec)"]
    CORE["grein-core<br/>(Domain Kernel: model, dag, sync, anchor, blackboard, port::{dto, outbound}, storage, prefs)"]

    CLI --> TUI
    CLI --> ACP
    CLI --> WS
    CLI --> CORE
    TUI --> CORE
    ACP --> CORE
    WS --> CORE
```

### Crate Responsibilities & Dependency Boundaries

| Crate | Path | Depends On (Workspace) | Primary Responsibility |
| :--- | :--- | :--- | :--- |
| **`grein-core`** | [`crates/grein-core`](../crates/grein-core) | *(none — zero sibling or UI/async runtime deps)* | Pure-tree DAG domain (`model` incl. `ThreadKind::Group`, `workspace_root`, `profile_id`, `dag`, `sync`, `anchor`, `blackboard`, `error`), `profiles` (`ProfileConfig`, TOML/JSON template codecs, `EnvVarSpec`), global & legacy XDG path resolution (`paths`), shared DTOs & outbound traits (`port::{dto, outbound}` incl. `ProfileSummary`, `AgentSessionSummary`, `AgentSessionListResult`, `ImageAttachment`, `ChromeVisibilityPrefs`, `KeymapProfilePref`, `ServerInfo`), SQLite DAG storage (`storage::sqlite` incl. `migrate.rs` & `profile_root_migrate.rs`), and global preferences (`prefs`) |
| **`grein-acp`** | [`crates/grein-acp`](../crates/grein-acp) | `grein-core` | ACP v1 protocol framing/types (`DriverEvent` incl. `claude_tool_name`, `raw_input`, `parent_tool_use_id`, `UsageUpdate`, `AcpUsage`, `AcpInitializeResult.mcp_capabilities`, `AcpSessionCapabilities`, `mcp` server specs, flattened grouped `configOptions`), `AgentDriver` (`new_session_with_mcp`, `list_sessions`, `load_session`, `resume_session`) / `AgentDriverFactory` SPI, `AcpStdioDriver` (`stdio/driver.rs`, `stdio/session_router.rs`) / `StdioAgentDriverFactory`, and `PermissionPolicyPort` / `PolicyGate` (`allow_tools`/`deny_tools` globs + `SecurityPolicyPatch`) |
| **`grein-workspace`** | [`crates/grein-workspace`](../crates/grein-workspace) | `grein-core` | Hybrid `RoutingWorkspaceIsolator` (`routing.rs`) dispatching branch-named Git worktrees under `$XDG_DATA_HOME/grein/worktrees/` and non-Git `$XDG_CACHE_HOME/grein/shadow/` snapshots, bounded read-only Git inspection (`git.rs` `run_git_readonly` 3 s timeout), Two-Tier container SPI (`container::{port, podman}.rs`: `ContainerRuntimePort` & `PodmanCliRuntime` with `sanitize_pod_name`), environment detection (`environment`), workspace file enumeration (`files`), interactive VT100 PTY (`pty_session`), and bounded shell execution (`shell`, `shell_vt.rs`) |
| **`grein-tui`** | [`crates/grein-tui`](../crates/grein-tui) | `grein-core` | Ratatui 2-mode (`WRITE` / `MANAGE`) + pre-launch `launch_menu` UI (`app` incl. `command_registry.rs`, `workspace_label.rs`, `slash_extra.rs`, `render_cache.rs`, `split_ops.rs`, `split_mouse.rs`, `App::copy_active_selection`), split-screen layout engine (`split.rs`: `SplitState`, `SplitLayout`, `SplitDirection`, `PinSlotPickerModal`), runner loop (`runner`, `runner/reconnect.rs`, `runner/dispatch_clipboard.rs`, dirty-flag coalescing & Kitty `Release` filtering), rendering (`render`, `render/split_panes.rs`, `render/pane_telemetry.rs`, `render/pin_modal.rs`, `render/palette_modal.rs`, `render/permission_modal.rs`, `render/group_pane.rs`, `render/checklist.rs`, `render/chrome.rs` with viewport slicing & 2s `ToastState`), grouped tool-call transcript rendering, `AgentPickerModal`, `ProfilePickerModal`, `SessionPickerModal`, floating `/`, `/:` & `!` command/path autocomplete popup, Two-Tier Autocomplete (`CompletionProvider` / `AutocompleteHost` / `AutocompleteFactory` / `AutocompleteCache`), Two-Tier Keymap (`keymap/{spi,provider}`), 19 theme presets & 32 color tokens (`Themes \| Colors \| Settings` modal), pane-scoped selection, Two-Tier Runtime Terminal Engine, async/isolated native clipboard (`clipboard`, `clipboard_image`), and `TuiEnginePort` / `PreferencesPort` |
| **`grein-cli`** | [`crates/grein-cli`](../crates/grein-cli) | `grein-core`, `grein-acp`, `grein-workspace`, `grein-tui` | Unified `grein` binary: composition root (`bootstrap`, `bootstrap/launch_menu.rs`, `bootstrap/reload.rs`), auto-server spawn lock & legacy migration (`daemon_spawn.rs`), `--sandbox` overlay (`sandbox_prefs.rs`), host discovery (`discovery.rs`), typestate `PluginRegistry`, pairwise adapters (`bootstrap/adapter`), segregated inbound engine ports (`engine/ports.rs`), provider-agnostic `InProcessEngine` (`engine/in_process/` incl. `workspace_roots.rs`, `ListenerToolTracker` & `ClaudeTaskTracker`), `UnixSocketEngineClient` with exponential-backoff reconnection, Unix socket daemon & PID lifecycle, `SubagentWatcher`, Two-Tier Host Terminal Setup Engine (`terminal/`), headless commands, and `doctor` |

Notice that `grein-core` uses only synchronous foundational crates (`chrono`, `rusqlite`, `serde`, `serde_json`, `thiserror`, `tracing`, `uuid`) and does **not** depend on `tokio`, `ratatui`, `crossterm`, `grein-acp`, `grein-workspace`, or `grein-tui`. Neither `grein-tui`, `grein-acp`, nor `grein-workspace` depends on any sibling outer crate.

---

## 2. Hexagonal `port` / `adapter` / `driver` / `plugin` Triad

**grein** separates business orchestration from infrastructure I/O through three layers:

1. **Inbound & Outbound Ports** define capability contracts (`async_trait` or synchronous traits) over shared `grein_core::port::dto` types.
2. **App-Operated Drivers** implement outbound ports against concrete I/O backends (SQLite, stdio ACP processes, Git CLI, Unix PTYs, filesystem shadow snapshots, OS clipboards, pagers).
3. **Pairwise Bridges & Plugins** (`crates/grein-cli/src/bootstrap/`) discover host capabilities and assemble drivers into `InProcessEngine` and `grein-tui`.

### Inbound Ports

#### Engine Inbound Ports (`crates/grein-cli/src/engine/ports/mod.rs`)

Instead of a monolithic RPC interface, `GreinEngine` composes twelve Interface-Segregation-Principle (ISP) use-case traits:

| Port Trait | Responsibility |
| :--- | :--- |
| **`ThreadUseCasePort`** | `ensure_main_thread`, `fork_thread`, `fork_thread_with_title`, `fork_thread_with_provider`, `create_root_thread`, `create_root_thread_in_cwd`, `create_root_with_profile`, `create_root_with_profile_and_provider`, `create_agent_thread`, `create_group`, `create_group_in_cwd`, `rename_thread`, `list_threads`, `get_transcript`, `get_thread_transcript`, `get_thread_transcripts`, `merge_thread`, `merge_thread_with_summary`, `snapshot`, `thread_metadata`, `delete_thread`, `reset_thread_session`, `set_thread_cwd`, `focus_or_create_workspace_root`, `focus_or_create_workspace_for_mode`, `focus_or_create_workspace_for_mode_and_profile` |
| **`ProfileUseCasePort`** | `list_profiles`, `set_default_profile` |
| **`ServerInfoPort`** | `server_info` |
| **`AgentSessionPort`** | `list_agent_sessions`, `resume_agent_session` |
| **`AgentTurnPort`** | `send_turn`, `send_turn_for_thread`, `send_turn_with_attachments`, `enqueue_thread_turn`, `edit_queued_turn`, `remove_queued_turn`, `resume_turn_queue`, `steer_thread_turn`, `list_turn_queues`, `resolve_permission`, `cancel_turn`, `agent_metadata`, `agent_options`, `set_agent_config`, `list_agent_providers`, `switch_thread_provider`, `submit_side_question`, `close_side_question`, `provider_quota`, `list_subagents`, `subagent_transcript`, `dismiss_subagent`, `dismiss_terminal_subagents`, `list_execution_spans` |
| **`ShellUseCasePort`** | `run_shell_command` (inline `!cmd` execution) |
| **`TerminalPtyUseCasePort`** | `create_terminal`, `pty_write`, `pty_resize`, `pty_snapshot`, `pty_scroll`, `pty_restart` |
| **`WorktreeUseCasePort`** | `ensure_thread_worktree`, `list_worktrees`, `switch_thread_worktree`, `remove_worktree`, `worktree_diff_preview`, `worktree_diff_stats`, `prune_worktrees` |
| **`AutocompleteContextPort`** | `list_recent_user_prompts`, `list_workspace_files` |
| **`EngineEventPort`** | `ping`, `subscribe_events` (bounded `mpsc::Receiver<EngineStreamEvent>`), `set_tool_approval_policy` |
| **`RaceUseCasePort`** | `start_race`, `list_races`, `preflight_race_winner`, `resolve_race_winner`, `cancel_race` |
| **`SnapshotUseCasePort`** | `list_snapshots`, `create_snapshot`, `snapshot_diff`, `rewind_and_fork_snapshot`, `restore_snapshot`, `set_snapshot_pinned` |

- **`GreinEngine`** is the blanket supertrait combining all twelve traits (`+ Send + Sync`), with `DaemonEngine` retained as a backwards-compatible supertrait alias.
- `ports/mod.rs` also defines supporting engine SPI traits: `AgentIsolationPort`, `PolicyResolverPort`, `ProviderQuotaPort`, and `UtcClockPort`.
- Three concrete types implement all twelve use-case traits: `InProcessEngine` (local execution), `UnixSocketEngineClient` (remote daemon Unix socket), and `EngineClient` (thin `Arc<dyn GreinEngine>` wrapper).

#### TUI Inbound Ports (`crates/grein-tui/src/engine_port.rs`)

- **`TuiEnginePort`**: Defines the TUI-facing async engine boundary (`hydrate_session`, `send_turn`, `send_turn_with_attachments`, `fork_thread`, `fork_branch`, `fork_branch_with_provider`, `merge_thread`, `merge_thread_with_summary`, `resolve_permission`, `resolve_permission_decision`, `cancel_turn`, `reset_thread_session`, `run_shell_command`, `delete_thread`, `thread_metadata`, `create_root`, `create_root_in_cwd`, `create_root_with_profile`, `set_thread_cwd`, `create_agent_thread`, `create_group`, `rename_thread`, `list_profiles`, `set_default_profile`, `agent_options`, `set_agent_config`, `list_agent_providers`, `switch_thread_provider`, `list_agent_sessions`, `resume_agent_session`, PTY lifecycle methods, worktree methods, preference persistence methods, autocomplete context queries, and `subscribe_events`).
- **`PreferencesPort`**: Standalone async preferences SPI (`load_preferences`, `save_theme_preference`, `save_theme_color_override`, `save_keybinding_preference`, `remove_keybinding_preference`, `save_ui_pref`). Injected into `App` via `TuiServices::preferences` (defaulting to `NoopPreferencesPort` inside standalone `App::new()`, or bridged in `runner/mod.rs` to `EnginePreferencesBridge` delegating to `TuiEnginePort` when `!app.services.has_custom_preferences()`). Additionally, `TuiServices` carries an optional `preference_repo: Option<Arc<dyn PreferenceRepository>>` (`with_preference_repo`) and `sandbox_mode: bool` (`with_sandbox_mode`) so `SaveChromeVisibility`, `SaveKeymapProfile`, and `SaveBangInteractiveShell` (`runner/dispatch.rs`) persist directly to `ChromeVisibilityPrefs` (`"chrome"`) and `UserPrefsStore` (`"ui"`), falling back to `PreferencesPort::save_ui_pref` for `keymap_profile` and `bang_interactive_shell`.

All shared DTOs (`HydratedSession`, `HydratedThread`, `HydratedTurn`, `ThreadSummary`, `TranscriptEntry`, `ThreadKind` (`Agent` | `Terminal` | `Group`), `ThreadMeta`, `ServerInfo`, `ImageAttachment`, `AgentProviderInfo`, `AgentSessionSummary`, `AgentSessionListResult`, `WorktreeEntry`, `PtyScreenSnapshot`, `PtyCell`, `PtyColor`, `PtyMouseMode`, `PtyMouseEncoding`, `SubagentSnapshot`, `SubagentStatus`, `PlanEntry`, `PlanEntryStatus`, `ContextUsage`, `AgentConfigOption`, `AgentConfigChoice`, `AgentSlashCommand`, `AgentOptionsSnapshot`, `AgentMetaEntry`, `UserPreferencesSnapshot`, `EngineControlEvent`, `EngineStreamEvent` / `TuiEngineEvent` incl. `DaemonDisconnected` / `DaemonReconnected`) live in [`crates/grein-core/src/port/dto/mod.rs`](../crates/grein-core/src/port/dto/mod.rs) and are re-exported into `grein-tui::engine_port` and `grein-cli::engine::types`. Specifically:
- **`ThreadMeta` & `ThreadKind::Group`**: `ThreadMeta` carries `kind: ThreadKind` (`Agent`, `Terminal`, or structural `Group` folder), `workspace_root: Option<String>` (canonical primary repo or non-Git directory anchoring each root workspace), `git_remote: Option<String>` (`org/repo` slug parsed via `inspect_git_remote_org_repo` for `format_agent_pane_title` in [`group_pane.rs`](../crates/grein-tui/src/render/group_pane.rs) and sidebar root labels in [`workspace_label.rs`](../crates/grein-tui/src/app/workspace_label.rs)), and `agent_provider: Option<String>` (alongside `ThreadSummary` and `HydratedThread`, using `#[serde(default)]` / `skip_serializing_if` for wire backwards compatibility).
- **`ContextUsage` & Live Checklists**: `ContextUsage { used_tokens, window_tokens }` (with `percent()`) and `PlanEntry { content, status: PlanEntryStatus, priority }` populate `AgentMetaEntry.{plan_entries, context_usage}` and stream via `EngineStreamEvent::{PlanUpdated, ContextUsageUpdated}`.
- **`AgentProviderInfo`**: Carries `id`, `plugin_id`, `display_name`, `kind`, `available`, `executable`, `is_default`, and `install_hint` so the UI and headless clients remain decoupled from host plugin types.

### Outbound Ports & App-Operated Drivers

| Crate | Outbound Port | Concrete Driver(s) | Underlying Mechanism |
| :--- | :--- | :--- | :--- |
| `grein-core` | `SessionRepository` (+ `DagStorage`) | `SqliteStorage` (`SqliteDagStorage`) | Global SQLite WAL store (`session.db`) in `$GREIN_STATE_DIR/session.db` or `$XDG_STATE_HOME/grein/session.db` via `grein-core::paths` (`storage/sqlite/{mod,threads,nodes,migrate,profile_root_migrate}.rs`), including `workspace_root`, `profile_id`, lossless Profile Root migration, `migrated_workspaces`, and `update_thread_agent_provider` |
| `grein-cli` | `AgentIsolationPort` | `HostIsolatedConfigProvider`, `PodmanPodIsolationProvider` | [`bootstrap/profile_runtime.rs`](../crates/grein-cli/src/bootstrap/profile_runtime.rs): scoped `GREIN_MCP_CONFIG` (`mcp.json`), env scrubbing & ACP `mcpServers`, or per-root Podman pods via `ContainerRuntimePort` (`PodmanCliRuntime`) |
| `grein-core` / `grein-cli` | `PreferenceRepository` | `UserPrefsStore`, `LazyPrefsRepository`, `SandboxPreferenceRepository` | SQLite WAL store in `$GREIN_CONFIG_DB` or `$XDG_CONFIG_HOME/grein/grein.db` (default `~/.config/grein/grein.db`; defers file creation until write; `SandboxPreferenceRepository` overlays an in-memory map on a read-only config DB), including per-token `set_theme_color_override` and `chrome` visibility preferences |
| `grein-core` | `SettingsCodec` | `TomlSettingsCodec`, `JsonSettingsCodec` | TOML and JSON preference/theme import & export codecs |
| `grein-acp` | `AgentDriver` / `AgentDriverFactory` | `AcpStdioDriver` / `StdioAgentDriverFactory` | JSON-RPC 2.0 stdio subprocesses (`agy acp --stdio`, `claude-agent-acp` / `claude-code-acp`, custom) incl. `stdio/driver.rs` & `stdio/session_router.rs` (`session/list`, `session/load`, `session/resume`) |
| `grein-acp` | `PermissionPolicyPort` | `PolicyGate` | Evaluates & remembers `AllowOnce`, `AlwaysThread`, `AlwaysSession`, `Deny` |
| `grein-workspace` | `WorkspaceIsolationPort` | `RoutingWorkspaceIsolator` (`GitWorktreeDriver`, `ShadowCopyIsolator`) | Hybrid router dispatching Git workspaces to branch-named `$GREIN_DATA_DIR/worktrees/` (`$XDG_DATA_HOME/grein/worktrees/`) and non-Git directories to copy-on-write `$GREIN_CACHE_DIR/shadow/` (`$XDG_CACHE_HOME/grein/shadow/`) anchored per workspace root |
| `grein-workspace` | `GitInspectorPort` | `GitCliInspector` | `git worktree list`, `git status`, `inspect_git_remote_org_repo` (`parse_remote_org_repo`), `git ls-files` / workspace file discovery via bounded 3 s `run_git_readonly` (`run_command_with_timeout` + `mpsc::channel` pipe drain in `git.rs`) |
| `grein-workspace` | `TerminalPtyHandle` / `PtySpawnerPort` | `InteractivePtySession` / `UnixPtySpawner` | POSIX PTY pair (`posix_openpt`, `disable_pty_ixon` clearing `IXON`, `COLUMNS`/`LINES` scrubbing), `vt100` 1,000-row buffer + `csi_compat.rs` (`CSI F/E/s/u/?1047/?1048`, `CSI 3 J`, `CSI ?2026`), query scanner, `OSC 7` / OS cwd |
| `grein-workspace` | `ShellExecutorPort` | `PtyShellExecutor` | One-shot PTY command execution (`GREIN_BANG=1`, `~/.config/grein/shellrc`, optional `zsh -i +m -o no_zle -c`, `ShellVtEmulator` CSI/CR rendering) with 30 s timeout & 64 KiB cap |
| `grein-cli` | `SubagentObserverPort` | `SubagentWatcher` (`AntigravityBrainObserver`), `NoopSubagentObserver` | Read-only tailer over `~/.gemini/antigravity-cli/brain` child transcripts |
| `grein-tui` | `ClipboardPort` (`ClipboardWriterBackend`, `ClipboardReaderBackend`) | `ChainedClipboardDriver` (`Osc52Backend`, `CommandClipboardBackend`), `clipboard_image` | Immediate `OSC 52` (`copy_osc52_only`, `tmux`-aware) + `tokio::task::spawn_blocking` (`dispatch_clipboard.rs`) native `pbcopy` / `wl-copy` / `xclip` / `xsel` / `clip.exe` (`Stdio::null()` detached writer pipes + bounded `mpsc::channel` pipe drains preventing daemonized `wl-copy` hangs) and native image readers (`pngpaste` / `osascript` macOS, `wl-paste` Wayland, `xclip` X11) |
| `grein-tui` | `PagerRunner` | `DefaultPagerRunner` | Pipes diff payloads to `$PAGER` (default `less -R`) |

### Private Libraries & ISP Encapsulation

All third-party parsers, codecs, OS shims, and rendering engines remain strictly private implementation details behind domain-owned Interface Segregation Principle (ISP) ports and helpers — no third-party types appear in public crate APIs or cross-crate DTOs, and every external crate uses a permissive license (`MIT` / `Apache-2.0` / `BSD` / `ISC`) with pure-Rust builds for offline Nix reproducibility:

| Crate | ISP Port / Boundary | Private Library Backend(s) | Scope & Rationale |
| :--- | :--- | :--- | :--- |
| `grein-core` | [`SettingsCodec`](../crates/grein-core/src/port/outbound/mod.rs), [`paths.rs`](../crates/grein-core/src/paths.rs) | `toml`, `libc` | Preference/theme TOML codec (preserving `= null` unsets), shared XDG config root resolution, `libc::geteuid` |
| `grein-acp` | [`PolicyConfigDecoder`](../crates/grein-acp/src/policy/mod.rs), [`policy/command.rs`](../crates/grein-acp/src/policy/command.rs), [`stdio/process.rs`](../crates/grein-acp/src/stdio/process.rs) | `toml`, `shell-words`, `tokio-util` (`codec`) | Policy overlay TOML decoding, POSIX word tokenization, bounded lossy NDJSON line framing |
| `grein-workspace` | [`TextDiffer`](../crates/grein-workspace/src/diff.rs), [`WorkspaceFileEnumerator`](../crates/grein-workspace/src/files.rs), [`ShellQuoter`](../crates/grein-workspace/src/shell/mod.rs), [`ExecutableLocator`](../crates/grein-workspace/src/environment.rs) | `similar`, `ignore`, `walkdir`, `shlex`, `which`, `wait-timeout`, `tempfile` | Line-level unified diffs, `.gitignore`/`.ignore` file discovery, POSIX quoting, `PATH` lookups, bounded subprocess waits, atomic `.shadow-meta.json` writes |
| `grein-tui` | [`CodeSyntaxHighlighter`](../crates/grein-tui/src/syntax/mod.rs), [`MarkdownDocumentParser`](../crates/grein-tui/src/markdown/mod.rs), [`AnsiLineRenderer`](../crates/grein-tui/src/markdown/ansi.rs), [`TextDisplayMetrics`](../crates/grein-tui/src/render/chrome.rs), [`FuzzyMatcher`](../crates/grein-tui/src/fuzzy.rs) | `syntect` (`default-fancy`), `two-face` (`syntect-fancy`), `pulldown-cmark`, `vte`, `base64`, `wait-timeout`, `lru`, `unicode-width`, `unicode-truncate` | Pure-Rust TextMate syntax highlighting, GFM block/inline markdown + cell metadata preservation, VTE ANSI/CR rendering, clipboard base64/timeout, LRU shell-path cache, shared DP fuzzy matching, Unicode display widths |
| `grein-cli` | [`UtcClockPort`](../crates/grein-cli/src/engine/ports/mod.rs), [`discovery.rs`](../crates/grein-cli/src/discovery.rs), [`alacritty.rs`](../crates/grein-cli/src/terminal/providers/alacritty.rs), [`daemon_ctl.rs`](../crates/grein-cli/src/daemon_ctl.rs) | `toml`, `toml_edit`, `base64`, `chrono`, `which`, `tempfile`, `tokio-util` (`codec`), `libc` | Agent manifest TOML decoding, comment-preserving Alacritty TOML imports, attachment base64 decoding, RFC 3339 timestamps, executable lookup, atomic writes, `flock`/signal control via `libc`, NDJSON `serde_json::Deserializer` streaming |

Intentional non-adoptions: raw POSIX PTY setup (`pty_session/`, preserving `try_write_bytes`, `IXON` clearing, `2x2` size clamps, and `csi_compat.rs`), `*`-only command policy globs with `$()`/backtick extraction (`policy/command.rs`), multi-backend clipboard drivers (`wl-copy`, `clip.exe`/`powershell.exe`, `pbcopy`/`osascript`, `xclip`/`xsel`, `OSC 52` instead of `arboard`), and copyleft/MPL-2.0/C-linked crates (`nucleo-matcher`, `ansi_colours`, `onig`).

### Pairwise Bridges (`bootstrap/adapter/` & `engine/rpc.rs`)

- **`EngineClientPort<E>`** ([`crates/grein-cli/src/bootstrap/adapter/tui_to_engine.rs`](../crates/grein-cli/src/bootstrap/adapter/tui_to_engine.rs) & [`crates/grein-cli/src/bootstrap/adapter/providers.rs`](../crates/grein-cli/src/bootstrap/adapter/providers.rs)): Adapts any `E: GreinEngine + Send + Sync + 'static` plus an `Arc<dyn PreferenceRepository>` into `TuiEnginePort`. Handles `InitialSessionMode::Terminal` vs `InitialSessionMode::Agent` hydration, synthesizes fallback events when no live stream is attached, reconciles synchronous turn RPC errors with async `EngineStreamEvent::Error` emissions via `suppressed_sync_errors` / `buffered_sync_errors`, and bridges multi-provider operations:
  - `list_agent_providers` degrades `-32601` / unsupported engine errors (`is_unsupported_engine_error`) to `Ok(Vec::new())`.
  - `create_agent_thread` falls back to `create_root_thread_in_cwd` / `create_root_thread` on unsupported engines when `parent_thread_id.is_none() && agent_provider.is_none()`.
  - `fork_branch_with_provider` falls back to `fork_thread_with_title` when `agent_provider.is_none()`.
  - `switch_thread_provider` emits `ThreadMetadataUpdated`, `AgentConfigUpdated`, and `AgentCommandsUpdated` when no live stream is attached.
- **`LazyPrefsRepository`** ([`crates/grein-cli/src/bootstrap/adapter/mod.rs`](../crates/grein-cli/src/bootstrap/adapter/mod.rs)): Wraps `UserPrefsStore` behind lazy on-disk opening so read-only queries (`theme()`, `keybindings()`, `ui_prefs()`, `get("ui", "default_agent_provider")`) return empty/default values without touching disk when `grein.db` does not yet exist.
- **`dispatch_json_rpc`** ([`crates/grein-cli/src/engine/rpc/mod.rs`](../crates/grein-cli/src/engine/rpc/mod.rs)): Bridges newline-delimited JSON-RPC 2.0 requests from `daemon.rs` and `standalone.rs` to `&dyn GreinEngine` (routed across `rpc/{threads,agent,pty_worktree,spans,races,snapshots}.rs`).

---

## 3. Constructor DI, Zero-Bundling Plugins & Multi-Provider ACP Architecture

**grein** enforces a zero-bundling host plugin model across two strict architectural tiers:

- **Zero-Bundling Packaging (`flake.nix`):** [`flake.nix`](../flake.nix) builds `grein` hermetically (`src` filtered via `pkgs.lib.fileset.toSource`, `nativeBuildInputs = [ pkgs.pkg-config ]`, `buildInputs = [ pkgs.sqlite ]`, `nativeCheckInputs = [ pkgs.python3 pkgs.git ]`) without bundling external ACP agent binaries (`agy`, `claude-agent-acp`, `claude-code-acp`). Host plugins are discovered at runtime and missing providers remain visible with optional `install_hint` guidance.
- **Tier 2 (`bootstrap/` + `discovery.rs`):** Discovers host binaries/TOML declarations, wraps each provider in an `AgentPlugin` inside `FrozenPluginRegistry`, and injects `RegisteredAgentProvider` descriptors plus `PreferenceRepository` into `EngineDependencies`.
- **Tier 1 (`engine/in_process/`):** `EngineRuntime` has zero hardcoded knowledge of `agy`, `claude`, or custom binaries; every provider runs inside an isolated `AcpProviderRuntime` keyed by `provider_id`.

```mermaid
flowchart LR
    subgraph T2["Tier 2: bootstrap/ & discovery.rs (Zero-Bundling Host Plugins)"]
        DISC["discovery.rs<br/>($GREIN_ACP_BIN, [[agents]], PATH)"]
        REG["FrozenPluginRegistry<br/>(AgyAgentPlugin, ClaudeAgentPlugin, CustomAcpAgentPlugin)"]
        DEPS["EngineDependencies<br/>{ providers, prefs }"]
        DISC --> REG --> DEPS
    end

    subgraph T1["Tier 1: engine/in_process/ (Provider-Agnostic Runtime)"]
        RT["EngineRuntime<br/>(providers, provider_order, prefs)"]
        PROV_A["AcpProviderRuntime (id: alpha)<br/>driver_factory, DriverSlot, subagent_observer"]
        PROV_B["AcpProviderRuntime (id: beta)<br/>driver_factory, DriverSlot, subagent_observer"]
        STATE["EngineState<br/>default_config[provider_id][config_id]<br/>active_acp_sessions[thread_id].provider_id"]
        DEPS --> RT
        RT --> PROV_A
        RT --> PROV_B
        RT --> STATE
    end
```

### Tier 1: Provider-Agnostic `EngineRuntime` & `AcpProviderRuntime` Isolation

- **`EngineDependencies`** ([`crates/grein-cli/src/engine/in_process/mod.rs`](../crates/grein-cli/src/engine/in_process/mod.rs)): Accepts `storage`, `agent_factory`, `policy: Option<Arc<dyn PermissionPolicyPort>>`, `pty_spawner`, `workspace`, `git_inspector`, `shell`, `subagent_observer`, `cwd`, `acp_config`, **`providers: Vec<RegisteredAgentProvider>`**, **`prefs: Option<Arc<dyn PreferenceRepository>>`**, **`container_runtime: Option<Arc<dyn ContainerRuntimePort>>`**, and **`profile_name: Option<String>`**. `EngineRuntime` instantiates `host_isolation: Arc<dyn AgentIsolationPort>` (`HostIsolatedConfigProvider`) and `podman_isolation: Arc<dyn AgentIsolationPort>` (`PodmanPodIsolationProvider`) from `container_runtime`.
  - `build_engine_dependencies` ([`crates/grein-cli/src/bootstrap/mod.rs`](../crates/grein-cli/src/bootstrap/mod.rs)) populates `providers` exclusively from `FrozenPluginRegistry::agent_plugins()` and injects `prefs: Some(build_prefs_repository(config))` (`LazyPrefsRepository`).
  - `EngineDependencies::for_storage` passes `providers: Vec::new()` and `prefs: None`; when `deps.providers` is empty and `deps.acp_config` is `Some(cfg)`, `build_provider_registry` ([`crates/grein-cli/src/engine/in_process/providers.rs`](../crates/grein-cli/src/engine/in_process/providers.rs)) synthesizes a fallback `"default"` (`agent.default`) `AcpProviderRuntime` from `deps.agent_factory` and `deps.subagent_observer`.
- **Per-Provider `AcpProviderRuntime` Isolation** (`engine/in_process/providers.rs`):
  - Stores provider metadata (`id`, `plugin_id`, `display_name`, `kind`, `available`, `executable`, `args`, `auth_method`, `install_hint`), **`driver_factory: Arc<dyn AgentDriverFactory>`**, **`subagent_observer: Arc<dyn SubagentObserverPort>`**, and **`acp_driver: AsyncMutex<Option<DriverSlot>>`** (`DriverSlot { driver: Arc<dyn AgentDriver>, generation: u64 }`).
  - Each provider lazily spawns, initializes, authenticates, monitors (`current_driver_if_running`, `invalidate_driver_if_dead`), closes/cancels sessions (`close_session_if_running`, `cancel_session`), and shuts down (`shutdown_driver`) its own ACP subprocess independently — allowing concurrent sibling threads on different providers in the same workspace without cross-talk.
  - At `InProcessEngine::with_dependencies`, every provider's `subagent_observer` attaches an emitter to `tui_subscribers`; thread deletion clears the thread across all observers (`clear_thread_from_all_observers`) and engine shutdown drains all provider drivers and observers (`shutdown_all_drivers`, `shutdown_all_observers`).
- **Session, Tool, Checklist & Telemetry Isolation (`EngineState`, `ActiveAcpSession`, `ListenerToolTracker`, `ClaudeTaskTracker`):**
  - `ActiveAcpSession` records `provider_id: String`, `session_id: String`, `driver_gen: u64`, `model`, `mode`, `config_options`, `available_commands`, `pending_landmarks`, `plan_entries: Vec<PlanEntry>`, `context_usage: Option<ContextUsage>`, `supports_image_prompts: bool`, `cmd_tx`, and `listener_handle`. Sessions are evicted and re-established whenever `s.provider_id != provider.id || s.driver_gen != driver_gen || s.cmd_tx.is_closed()`.
  - **Startup Notification Buffering & Grouped `configOptions` (`driver.rs`, `protocol.rs`, `acp.rs`):** `AcpStdioDriver` buffers up to `MAX_EARLY_EVENTS_PER_SESSION = 64` early `session/update` notifications per session inside `PersistentSinkState::early_events` until `EngineRuntime::ensure_acp_session_for_thread` inserts `ActiveAcpSession` and calls `driver.subscribe_session` so startup commands, mode, model, and effort telemetry are never lost. `deserialize_config_choices` flattens grouped ACP `configOptions` arrays (`options` objects), and `deserialize_scalar_to_string` normalizes scalar/bool/number values.
  - **ACP Session List, Load, Resume & Eager Hydration (`stdio/driver.rs`, `stdio/session_router.rs`, `profile_sessions.rs`, `threads.rs`):** `AgentDriver` (`list_sessions`, `load_session`, `resume_session`) and `AcpStdioDriver` (`crates/grein-acp/src/stdio/driver.rs`) implement ACP `session/list`, `session/load` (buffering replayed notifications into `early_events` and persisting transcript turns via `drain_load_replay_events`), and `session/resume` gated by `sessionCapabilities.{list, load, resume}` / `loadSession`. `InProcessEngine::agent_options_impl` eagerly hydrates `available_commands` on active Agent threads, while `EngineRuntime::compute_thread_metadata_async` runs Git metadata inspection inside `tokio::task::spawn_blocking` backed by `run_git_readonly`'s 3-second bounded timeout so slow mounts (such as WSL DrvFs) never stall Tokio runtime workers.
  - **Image Prompt Routing (`acp_turns.rs`):** When `supports_image_prompts` (`/agentCapabilities/promptCapabilities/image`) is true, Composer image attachments are forwarded as ACP `image` content blocks (`mimeType` + base64 `data`); otherwise `acp_turns.rs` writes each attachment to `<state_dir>/attachments/<node_id>.<ext>` and prepends `[Attached image: <path>]` to the prompt text.
  - **`ListenerToolTracker` & `ClaudeTaskTracker` (`engine/in_process/{listener_tools,task_tracker}.rs`):** `DriverEvent::{ToolCall, ToolCallUpdate}` carry `claude_tool_name`, `raw_input`, and `parent_tool_use_id`. `ListenerToolTracker` routes child tool events with `parent_tool_use_id` into the matching `Agent`/`Task` or `invoke_subagent` `SubagentSnapshot` activity strip instead of parent transcript blocks, and emits `ToolInvoked` / `ToolProgress` / `ToolResult` with millisecond timestamps (`started_at_ms`, `completed_at_ms`). `ClaudeTaskTracker` translates `TodoWrite`, `TaskCreate`, and `TaskUpdate` inputs into `PlanEntry` snapshots emitted via `EngineStreamEvent::PlanUpdated`.
  - **Context Usage Telemetry (`listener.rs`):** `DriverEvent::UsageUpdate` and `DriverEvent::PromptCompleted { usage: Some(AcpUsage), .. }` update `ActiveAcpSession::context_usage` and stream `EngineStreamEvent::ContextUsageUpdated` to drive the status-bar `ctx X/Y (%)` gauge.
  - `EngineState::default_config: HashMap<String, HashMap<String, String>>` is partitioned as `HashMap<provider_id, HashMap<config_id, value>>`: setting a default via `set_agent_config(..., set_default = true)` stores it under `resolved_provider_id` so one provider's default model/mode never leaks onto another provider.
  - `EngineState::pending_thread_config: HashMap<String, HashMap<String, String>>` stores per-thread pending overrides and is cleared when `switch_thread_provider` changes a thread's provider, alongside `reset_thread_acp_session` (which clears `threads.acp_session_id` in SQLite and closes the previous provider's session — also invoked directly by `/clear` / `/:clear` via `ThreadUseCasePort::reset_thread_session`).
- **Provider Resolution & Default Precedence** (`resolve_runtime_for_thread` & `effective_available_default_provider`):
  1. Explicit `thread.agent_provider` resolves case-insensitively across `id` → `plugin_id` → `display_name` (`find_provider`). Unregistered IDs return `EngineError::InvalidParams`; registered unavailable providers (`!p.available`) return `EngineError::InvalidParams` including `install_hint` when present.
  2. When `thread.agent_provider` is `None`, `effective_available_default_provider()` checks `prefs.get("ui", "default_agent_provider")` (requiring `p.available`), then falls back to `default_provider_id` / first available entry in `provider_order`.
  - `ensure_main_thread`, `create_agent_thread` (when `agent_provider` is omitted), and `fork_thread_with_provider` (inheriting parent's `agent_provider` when omitted or overriding when provided) persist the resolved `agent_provider` on the created thread.
- **`TuiServices`** (`crates/grein-tui/src/app/types.rs`, default Tier 2 wiring in `crates/grein-tui/src/service_wiring.rs`): Injects `clipboard: Arc<dyn ClipboardPort>`, `pager: Arc<dyn PagerRunner>`, `preferences: Arc<dyn PreferencesPort>`, `preference_repo: Option<Arc<dyn PreferenceRepository>>` (`with_preference_repo`), `sandbox_mode: bool` (`with_sandbox_mode`), `attached_to_daemon: bool` (`with_attached_to_daemon`), `server_version_mismatch: Option<(String, String)>` (`with_server_version_mismatch`), and `terminal: Arc<dyn TerminalAdapter>` into `App::with_services` / `run_with_engine_and_services` (defaulting to `ChainedClipboardDriver::default()`, `DefaultPagerRunner::new()`, `NoopPreferencesPort`, `None`, `false`, `false`, `None`, and `terminal::providers::default_adapter(&TerminalEnv::from_env())`).

### Tier 2: Discovery Priority, `AgentPlugin` Metadata & Typestate `PluginRegistry`

`PluginRegistry<State>` (`crates/grein-cli/src/bootstrap/registry.rs`) enforces registration-before-execution at compile time using zero-sized `Building` and `Frozen` marker types:

```mermaid
stateDiagram-v2
    [*] --> Building : PluginRegistryBuilder::new()
    Building --> Building : register_workspace_plugin() / register_agent_plugin()<br/>(validates non-empty, unique plugin id)
    Building --> Frozen : freeze() -> FrozenPluginRegistry
    Frozen --> Running : start_all() (in registration order;<br/>rolls back started plugins on failure)
    Running --> Stopped : shutdown_all() (reverse LIFO drain)
    Stopped --> [*]
```

#### Discovery Priority & Configuration Precedence (`crates/grein-cli/src/discovery.rs` & `bootstrap/mod.rs`)

1. **`$GREIN_ACP_BIN` Override:** If set and empty/whitespace, `BootstrapConfig::acp_explicitly_disabled()` disables ACP agent registration; if non-empty, `CustomAcpAgentPlugin::from_env` registers `agent.custom.env` using `$GREIN_ACP_ARGS` and `$GREIN_ACP_AUTH_METHOD`.
2. **`[[agents]]` / `[agent]` TOML Configuration (`resolve_agents_configuration`):** Parses `name`, `kind`, `executable` / `path`, and `command` tables; when non-empty, overrides `$PATH` discovery.
3. **`$PATH` Discovery (`discover_acp_agents`):** Scans `DISCOVERY_CANDIDATES` candidate-first across every `$PATH` directory:
   - `AcpAgentKind::Agy`: `["agy"]`
   - `AcpAgentKind::Claude`: `CLAUDE_NATIVE_ACP_STEMS` (`["claude-agent-acp", "claude-code-acp"]`) — searches native ACP adapters (`claude-agent-acp` first, then `claude-code-acp`) across `$PATH` without invoking the standalone `claude` CLI; `claude_acp_args` returns empty args (`[]`).
4. **Always-Registered Built-Ins:** `build_registry` always registers both `AgyAgentPlugin` (`agent.agy`) and `ClaudeAgentPlugin` (`agent.claude`) even when absent from `$PATH` (`executable_path = None`, `available: false`) so `list_agent_providers` can surface readiness and `install_hint` metadata, followed by any extra resolved entries (`CustomAcpAgentPlugin::from_discovered`).

#### `AgentPlugin` Metadata & Registered Plugins (`bootstrap/plugins.rs` & `bootstrap/registry.rs`)

`AgentPlugin` extends `LifecyclePlugin` with `kind() -> AcpAgentKind`, `short_name() -> String`, `display_name() -> String`, `install_hint() -> Option<String>`, `executable_path() -> Option<&Path>`, `is_available() -> bool`, `driver_factory()`, `acp_backend_config(cwd)`, and `subagent_observer()`. `FrozenPluginRegistry::agent_plugin_by_name` resolves queries case-insensitively by `id`, `short_name`, or `kind_from_label`.

| Plugin Struct | Plugin ID | `short_name` / `display_name` | Trait | Role & Metadata |
| :--- | :--- | :--- | :--- | :--- |
| **`GitWorktreePlugin`** | `workspace.git_worktree` | — | `WorkspacePlugin` | Selected when `EnvironmentDetector` detects `WorkspaceEnvironment::GitRepository`; provides `RoutingWorkspaceIsolator` + `GitCliInspector` |
| **`ShadowCopyPlugin`** | `workspace.shadow_copy` | — | `WorkspacePlugin` | Selected when `EnvironmentDetector` detects `WorkspaceEnvironment::NonGitDirectory`; provides `RoutingWorkspaceIsolator` + `GitCliInspector` |
| **`CustomAcpAgentPlugin`** | `agent.custom.env` / `agent.custom.<idx>.<stem>` | `<stem>` / `Custom (<stem>)` | `AgentPlugin` | Wraps `$GREIN_ACP_BIN` or custom `[[agents]]` / extra discovered entries; `install_hint: None`; pairs with `StdioAgentDriverFactory` + kind-matched observer (`AntigravityBrainObserver` for `Agy`, `ClaudeSubagentObserver` for `Claude`, `NoopSubagentObserver` for `Custom`) |
| **`AgyAgentPlugin`** | `agent.agy` | `agy` / `Antigravity (agy)` | `AgentPlugin` | Discovered `agy` (`acp --stdio`, default `oauth-personal` auth); `install_hint: None`; pairs with `StdioAgentDriverFactory` + `AntigravityBrainObserver` (`SubagentWatcher`) + `AgyCliQuotaProvider`, shutting down the watcher on `shutdown()` |
| **`ClaudeAgentPlugin`** | `agent.claude` | `claude` / `Claude Code` | `AgentPlugin` | Discovered `claude-agent-acp` → `claude-code-acp` (`[]` args); `install_hint: Some("npm install -g @agentclientprotocol/claude-agent-acp (or: NIXPKGS_ALLOW_UNFREE=1 nix shell --impure nixpkgs#claude-agent-acp)")`; pairs with `StdioAgentDriverFactory` + `ClaudeSubagentObserver`, shutting down the observer on `shutdown()` |

`run_cli` hydrates `launch_menu::resolve_launch_plan` when `--menu` is passed (before creating `SandboxTempDir` or starting plugins), builds `BootstrapConfig::from_env`, constructs and freezes the registry via `build_registry(&config)`, runs `registry.start_all().await`, dispatches the active CLI subcommand (auto-server or sandbox TUI, daemon, attach, headless inspection, `terminal`, `keys`, `doctor`, settings/theme/profile), and guarantees `registry.shutdown_all().await` before returning.

---

## 4. Two-Tier Terminal Architecture (Runtime & Host Setup)

Terminal integration follows the Universal Two-Tier Component Architecture across both the interactive TUI runtime (`grein-tui`) and host configuration CLI (`grein-cli`), keeping Tier 1 lifecycle hosts, registries, and byte decoders completely decoupled from concrete Tier 2 terminal/multiplexer implementations.

### Two-Tier Runtime Terminal Engine (`crates/grein-tui/src/terminal/` & `terminal_decoder/`)

```mermaid
flowchart LR
    subgraph T2["Tier 2: terminal/providers/ (Pluggable Leaf Adapters)"]
        GEN["GenericXtermProvider<br/>(generic.rs)"]
        APPS["Terminal & Multiplexer Adapters<br/>(apple-terminal, iterm2, ghostty, kitty,<br/>wezterm, alacritty, tmux, zellij)"]
        DEF["default_registry() / default_adapter()"]
        GEN --> DEF
        APPS --> DEF
    end

    subgraph T1["Tier 1: terminal/ & terminal_decoder/ (Provider-Agnostic Runtime)"]
        ENV["TerminalEnv<br/>(env.rs + $GREIN_TERMINAL)"]
        REG["TerminalRegistry<br/>(registry.rs)"]
        SPI["TerminalAdapter SPI<br/>(port.rs)"]
        HOST["TerminalSessionHost<br/>(host.rs + panic restore)"]
        DEC["UnixRawInputReader +<br/>TerminalInputDecoder +<br/>KittyProbeScanner"]
        ENV --> REG
        DEF --> REG
        REG --> SPI --> HOST
        HOST <-->|"bounded KKP probe &<br/>pending_input_bytes"| DEC
    end
```

- **Tier 1 SPI & Environment Model ([`crates/grein-tui/src/terminal/port.rs`](../crates/grein-tui/src/terminal/port.rs), [`env.rs`](../crates/grein-tui/src/terminal/env.rs)):**
  - **`TerminalAdapter`**: Defines `kind() -> TerminalKind`, `display_name()`, `matches(&TerminalEnv) -> Option<u8>`, `capabilities(&TerminalEnv) -> TerminalCapabilities` (`ColorCapability::{TrueColor, Xterm256}`, `KeyboardProtocolPolicy::{None, KittyDisambiguate, ModifyOtherKeys, BoundedProbeKitty { timeout_ms }}`, `osc52_clipboard`, `focus_events`, `bracketed_paste`), `protocol_plan(&TerminalEnv, &TerminalSessionOptions) -> TerminalProtocolPlan`, `encode_osc52(&str) -> String`, and `diagnostic_hints(&TerminalEnv) -> Vec<TerminalHint>`.
  - **`TerminalKind`**: Covers `AppleTerminal` (`apple-terminal`), `ITerm2` (`iterm2`), `Ghostty` (`ghostty`), `Kitty` (`kitty`), `WezTerm` (`wezterm`), `Alacritty` (`alacritty`), `Tmux` (`tmux`), `Zellij` (`zellij`), and `GenericXterm` (`generic-xterm`) with kebab-case `FromStr`/`Display` parsing.
  - **`TerminalEnv`**: Captures `TERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `COLORTERM`, `KITTY_WINDOW_ID`, `GHOSTTY_RESOURCES_DIR`, `WEZTERM_EXECUTABLE`, `TMUX`, `ZELLIJ`, `ZELLIJ_SESSION_NAME`, `STY`, locale (`LC_ALL`/`LC_CTYPE`/`LANG`), and `$GREIN_TERMINAL` (`grein_terminal_override`).
- **Tier 1 Registry & Session Host ([`registry.rs`](../crates/grein-tui/src/terminal/registry.rs), [`host.rs`](../crates/grein-tui/src/terminal/host.rs)):**
  - **`TerminalRegistry`**: Holds `Vec<Arc<dyn TerminalAdapter>>`, honoring `$GREIN_TERMINAL` (`resolve_by_kind`) before selecting the highest-scoring `matches(&TerminalEnv)` candidate (`resolve` / `resolve_or_err`), with zero concrete provider imports.
  - **`TerminalSessionHost`**: Enters raw mode, writes alternate-screen/bracketed-paste/mouse-capture/focus-change sequences plus `TerminalProtocolPlan::enter_bytes`, executes bounded KKP probing when `probe_kitty_timeout_ms` is set (clearing `enter_bytes`/`leave_bytes` when unsupported and preserving early input in `take_pending_input_bytes()`), tracks `ActiveTerminalModes`, installs a global panic-restore hook, and guarantees `leave_bytes` + mode teardown flush before `disable_raw_mode` (`restore_with_writer`). `run_with_engine_and_services` (`lib.rs`) and `TerminalGuard` (`runner/mod.rs`) wrap `TerminalSessionHost`.
- **Pure-Byte Unix Input Decoder ([`crates/grein-tui/src/terminal_decoder/`](../crates/grein-tui/src/terminal_decoder/mod.rs)):**
  - **`TerminalInputDecoder`** (`parser.rs`): Byte-at-a-time state machine (`Ground`, `EscPending`, `Csi`, `Ss3`, `Delimited`, `X10Mouse`, `BracketedPaste`, `Utf8`) producing `DecodedInput { event: Event, raw_bytes: Vec<u8> }`. Decodes `modifyOtherKeys` format 2 (`CSI 27;<mod>;<code>~`), rxvt Shift/Ctrl arrows (`CSI a..d`, `SS3 a..d`), standard/modified `SS3` sequences (`\x1bO2A`, `\x1bO1;2C`), leading-semicolon `CSI` params (`\x1b[;2A`), Kitty Keyboard Protocol (`CSI <cp>[:<shifted>];<mod>[:<kind>]u` with Press/Repeat/Release, functional/keypad/media/modifier codepoints), SGR/X10 mouse events, bracketed paste (`\x1b[200~...\x1b[201~`), focus events, and UTF-8/`Alt+char` chords.
  - **`KittyProbeScanner`** (`parser.rs`): Scans `CSI ?<flags>u` (`KittyFlags(u8)`) and Primary Device Attributes `CSI ?...c` (`PrimaryDeviceAttributes`) while preserving interleaved user keystrokes in `buffered_bytes`.
  - **`UnixRawInputReader`** (`unix_reader.rs`): Uses `libc::poll` + `libc::read` with `25 ms` `ESC_IDLE_TIMEOUT` to distinguish lone `Esc` from split-packet escape sequences, `SA_RESTART`-free `SIGWINCH` resize wakeup, `push_initial_bytes` replay, and `probe_kitty_keyboard(timeout_ms)` sending `\x1b[?u\x1b[c` bounded by `DA1` or timeout.
- **Tier 2 Leaf Providers (`crates/grein-tui/src/terminal/providers/`):**
  - Concrete `TerminalAdapter` implementations (including baseline `GenericXtermProvider` in `generic.rs` and app/multiplexer-specific adapters) wired at the composition boundary via `default_registry()` / `default_adapter(&TerminalEnv)`.

### Two-Tier Host Terminal Setup Engine (`crates/grein-cli/src/terminal/`)

```mermaid
flowchart LR
    subgraph T2["Tier 2: crates/grein-cli/src/terminal/providers/"]
        INST["8 Declarative Terminal Installers<br/>(apple-terminal, iterm2, ghostty, kitty,<br/>wezterm, alacritty, tmux, zellij)"]
    end

    subgraph T1["Tier 1: crates/grein-cli/src/terminal/"]
        SPI["TerminalSetupProvider &<br/>ConfigFsPort SPIs"]
        HOST["TerminalSetupHost<br/>(status, dry-run, apply, revert)"]
        CLI["grein terminal status / setup"]
        INST --> SPI --> HOST --> CLI
    end
```

- **Tier 1 Setup SPIs & Host (`crates/grein-cli/src/terminal/`):**
  - **`TerminalSetupProvider` SPI:** Abstracts terminal/multiplexer host config inspection, readiness evaluation, and idempotent apply/revert planning behind a trait boundary.
  - **`ConfigFsPort` SPI:** Abstracts host configuration filesystem reads, writes, and backups so dry-run previews and integration tests execute deterministically without mutating real user config directories.
  - **`TerminalSetupHost`:** Resolves `<app|auto>` providers solely through `TerminalSetupProvider` and executes `grein terminal status [--json]` and `grein terminal setup <app|auto> [--dry-run | --apply | --revert] [--json]` without referencing concrete Tier 2 installer structs.
- **Tier 2 Declarative Installers (`crates/grein-cli/src/terminal/providers/`):**
  - Implements declarative configuration inspection, backups, apply rules, and revert rules across all 8 supported terminals and multiplexers (`apple-terminal`, `iterm2`, `ghostty`, `kitty`, `wezterm`, `alacritty`, `tmux`, `zellij`).

### Two-Tier Pluggable Keymap Profiles (`crates/grein-tui/src/keymap/`)

Keymaps follow the same Universal Two-Tier Component Architecture so Tier 1 key-dispatch, preset definitions, app state, and modal rendering remain free of `#[cfg(target_os = ...)]` platform branches:

- **Tier 1 Keymap SPI & Dispatcher ([`spi.rs`](../crates/grein-tui/src/keymap/spi.rs), [`mod.rs`](../crates/grein-tui/src/keymap/mod.rs), [`presets.rs`](../crates/grein-tui/src/keymap/presets.rs)):**
  - **`KeymapProfileProvider`**: Abstracts platform profile metadata (`id()`, `display_name()`, `preset_kind() -> KeymapPreset`) and profile default bindings (`default_bindings() -> Vec<(BindableAction, Vec<KeyChord>)>`).
  - **`Keymap::from_provider`:** Materializes a `Keymap` from any resolved `KeymapProfileProvider`, layers persisted `"keybinding"` overrides, and supports live switching (`Auto` / `macOS` / `Linux`) directly from the `Settings` tab.
- **Tier 2 Platform Leaf Plugins ([`provider/mod.rs`](../crates/grein-tui/src/keymap/provider/mod.rs), [`macos.rs`](../crates/grein-tui/src/keymap/provider/macos.rs), [`linux.rs`](../crates/grein-tui/src/keymap/provider/linux.rs)):**
  - **`MacOsKeymapProvider`** (`id: "macos"`, `KeymapPreset::MacOs`) and **`LinuxKeymapProvider`** (`id: "linux"`, `KeymapPreset::Standard`), selected via `resolve_provider(profile: Option<&str>)`. Both delegate `default_bindings()` to `standard_default_bindings()` with zero `Alt+` defaults, while `#[cfg(target_os = ...)]` detection is isolated exclusively inside `keymap/provider/mod.rs` and verified by `arch_rules_test` Rule 7.

### Two-Tier Context-Aware Autocomplete (`crates/grein-tui/src/autocomplete/`)

Composer and popup completion follows the Universal Two-Tier Component Architecture so tokenization, caching, and mode filtering stay decoupled from individual completion sources:

- **Tier 1 SPI, Host & Cache ([`spi.rs`](../crates/grein-tui/src/autocomplete/spi.rs), [`host.rs`](../crates/grein-tui/src/autocomplete/host.rs), [`cache.rs`](../crates/grein-tui/src/autocomplete/cache.rs)):**
  - **`CompletionProvider` SPI & `CompletionMode`:** Defines `id()`, `supports(CompletionMode)`, and `complete(&CompletionRequest<'_>, &mut Vec<Suggestion>)` over `BorrowedAutocompleteContext` (zero-copy workspace file/prompt/transcript slices plus `cwd`, `home`, and `path_env`) for `CompletionMode::LlmPlusShell`, `CompletionMode::Shell`, and `CompletionMode::GreinCommand`.
  - **`AutocompleteHost` & `AutocompleteCache`:** Extracts cursor tokens (`extract_active_token`), dispatches supporting providers up to `MAX_MATCHES` (12), caches hashed 256 KB transcript tokens (`TranscriptTokenCache`) and popup candidate lists (`PopupCacheKey`), and avoids redundant buffer cloning across keystrokes.
- **Tier 2 Factory & Pluggable Providers ([`provider/mod.rs`](../crates/grein-tui/src/autocomplete/provider/mod.rs)):**
  - **`AutocompleteFactory::for_mode(CompletionMode)`** assembles mode-scoped provider pipelines from **`GreinCommandProvider`** (`/:<cmd>`), **`AgentSlashProvider`** (`/clear`, `/resume`, ACP commands), **`ShellPathProvider`** (`!cmd` `$PATH` binaries, shell builtins, `~/` / `./` / `../` / `/` directory drill-down & popup candidates), **`WorkspaceAndFsProvider`** (`@file`, workspace paths, Git branches, Agent `~/` paths), **`PromptHistoryProvider`** (col-0 recall + `Shell`-scoped history tokens), **`TranscriptSymbolProvider`**, and **`EnglishDictionaryProvider`** (O(log N) binary-searched 6,878-word sorted `COMMON_WORDS`).

### Split-Screen Layout & Multi-Pane Rendering (`crates/grein-tui/src/`)

- **Pure State & Geometry (`split.rs`):** `SplitState` manages up to `MAX_PINNED_PANES = 3` pinned `ThreadId`s alongside 1 live `active_stage` across five `SplitLayout` presets (`Single`, `TwoEqual`, `ThreeLeftOneRightTwo`, `ThreeLeftTwoRightOne`, `FourGrid`) and `SlotId::{Slot1..Slot4}`. `compute_split_rects` maps the workspace `Rect` to `SplitPaneSlot` entries (`📌 #N` / `Stage`), `SplitDirection` (`Up`/`Down`/`Left`/`Right`) drives geometric neighbor lookup for `Ctrl+Shift+Arrows`, `pin_with_assignment` and `unpin` enforce `4→3→2→1` layout collapse and focus reconciliation, `sync_active_selection` focuses already-pinned threads without duplicating them onto `active_stage`, `remove_thread` cleans up deleted contexts, and `PinSlotPickerModal` builds contextual ASCII-preview slot choices.
- **Command, Key & Mouse Orchestration (`app/split_ops.rs`, `app/split_mouse.rs`, `app/mouse.rs`):** `split_ops.rs` handles `MANAGE · GREIN` `p` (toggle unpin or open `PinSlotPickerModal`), `w` / `focus_next_pane` / `focus_prev_pane` pane focus cycling, `Ctrl+Shift+Arrows` directional split navigation, `PinSlotPickerModal` navigation (`1`–`4`, arrows/`hjkl`, `Tab`, `Enter`, `Esc`), and `:pin` / `:unpin` / `:unpin-all` (`/:pin`, `/:unpin`, `/:unpin-all`) parsing and PTY snapshot/resize queuing. `split_mouse.rs` and `mouse.rs` route clicks (deferring split focus changes during drag selection), wheel scrolling, and drag/double-click/triple-click selections to the targeted pane, while `App::copy_active_selection` handles explicit copy via `Ctrl+Shift+C`, `Cmd+C`, `Ctrl+C`, and right-click.
- **Multi-Pane, Per-Pane Telemetry & Modal Rendering (`render/split_panes.rs`, `render/pane_telemetry.rs`, `render/composer.rs`, `render/panes.rs`, `render/chrome.rs`, `render/pin_modal.rs`, `render/quick_switcher_modal.rs`, `app/quick_switcher.rs`):** `pane_telemetry.rs` formats width-tiered `format_agent_footer_line` and `format_shell_footer_line` footers (honoring `ChromeVisibilityPrefs` and dropping lower-priority segments on narrow panes without mid-token clipping) attached as `title_bottom` onto focused `Composer` borders, unfocused/preview Agent `Transcript` borders, and `>_` Shell borders, while `chrome.rs` keeps the bottom status bar right side strictly global (`split` layout badge, `group`, `{n} subagents`). `split_panes.rs` renders each `SplitPaneSlot` (`📌 #N` / `Stage` headers, focused-only `Composer`, 100%-height unfocused pinned Agent transcripts, concurrent live PTY views, and per-pane `AppAction::PtyResize` emission), while `pin_modal.rs` and `quick_switcher_modal.rs` render the `PinSlotPickerModal` ASCII layout overlay and `Ctrl+Shift+O` multi-token fuzzy `QuickSwitcherModal`.

---

## 5. Auto-Server, Daemon, Reconnect, Reload, Sandbox & Launch Menu

**grein** supports three runtime execution topologies over the same `GreinEngine` interface:

1. **Transparent Auto-Server + Attached TUI (`grein`, default):** `daemon_spawn.rs` (`ensure_background_daemon_running`) acquires an atomic spawn lock (`daemon.spawn.lock`), starts a detached `grein daemon start` process logging to `$XDG_STATE_HOME/grein/daemon.log` if `$XDG_RUNTIME_DIR/grein/daemon.sock` is not yet reachable (with bounded `ETXTBSY` retry on freshly written executables), migrates legacy per-workspace DBs into `$XDG_STATE_HOME/grein/session.db`, and attaches via `UnixSocketEngineClient` (`run_attached_tui_session`). Startup invokes `session.focus_workspace` for the launch directory and compares `session.ping` `version` against the client binary. Exiting via `/:quit` / `:q` cleanly detaches; `/:reload` / `/:reload --server` (`bootstrap/reload.rs`) hot-swap the TUI binary via Unix `exec()` (stripping `--menu` and forwarding active `-p <profile>` while restarting the server first on `--server`).
2. **Ephemeral In-Process Sandbox (`grein --sandbox`, plus `grein --menu` pre-launch picker):** `EngineClientPort` holds `Arc<InProcessEngine>` directly in-memory against an isolated `SandboxTempDir` `session.db` (`grein --menu` hydrates profiles/themes read-only via `LazyPrefsRepository` and lets the user choose **Server** vs **Sandbox**, **Shell** vs **Agent**, and **Profile** before initializing sandbox or daemon state). Passing **`--sandbox`** activates `SandboxPreferenceRepository` (`crates/grein-cli/src/sandbox_prefs.rs` — read-only global config overlay + ephemeral temp `session.db` cleaned up on exit) and displays a **`SANDBOX`** pill in the footer. (`crates/grein-cli/src/standalone.rs` remains an internal channel/test harness for programmatic callers such as `InProcessClient`.)
3. **Explicit Daemon + Attach (`grein daemon` + `grein attach`):** `run_daemon_with_engine` (`daemon.rs`) binds `$XDG_RUNTIME_DIR/grein/daemon.sock` (or `--socket` / `--db`), accepts concurrent socket connections tracked in a `tokio::task::JoinSet` (capped by a `Semaphore` of 256 connections), and tears down active tasks cleanly on shutdown. `daemon_ctl.rs` manages background daemon lifecycle commands (`grein daemon start|stop|restart|status`) using `pid_path_for_socket` (`with_extension("pid")`, yielding `<stem>.pid` for `.sock` sockets such as `daemon.pid` for `daemon.sock`, otherwise `<socket>.pid`).

### Shared, Persistent PTY & Dedicated Connections (`UnixSocketEngineClient` & `engine/reconnect.rs`)

Long-running agent turns (`session.send_turn` / `session.send_thread_turn`) stay open waiting for turn completion. To prevent turn execution or socket setup overhead from head-of-line blocking interactive PTY I/O, metadata refreshes, provider queries, or cancellation, `UnixSocketEngineClient` (`crates/grein-cli/src/engine/socket_client.rs`, `socket_client_ports.rs`, `socket_client_race.rs`, `socket_client_snapshot.rs`, `reconnect.rs`) splits traffic across dedicated connection paths and automatically recovers from transient daemon disconnects:

- **Shared `io: AsyncMutex<Option<SocketIo>>` (`call` / `call_typed`):** Used for `session.ping`, `session.ensure_main_thread`, `session.get_transcript` (when `thread_id` is omitted), and `session.agent_metadata`.
- **Persistent `pty_write_io: Arc<AsyncMutex<Option<SocketIo>>>` (`call_pty_write`):** Keeps a persistent socket dedicated to `session.pty_write` with automatic reconnect on stale EOF/socket errors, paired on the engine side with compact `{}` `PtyCell` serde (`grein-core`), leading-edge immediate PTY flushing, 500 ms throttled `poll_os_cwd()`, memory-first active-session lookup, and inline non-blocking `try_write_bytes` (<= 4 KiB).
- **Dedicated per-call `UnixStream` (`call_dedicated` / `call_dedicated_typed`):** Opens a fresh connection bypassing `self.io` for `session.focus_workspace`, `session.create_root_thread`, `session.create_group`, `session.fork_thread`, `session.rename_thread`, `session.list_threads`, `session.get_transcript` (with `thread_id`), `session.merge_thread`, `session.set_thread_cwd`, `session.thread_metadata`, `session.delete_thread`, `session.reset_thread`, `profiles.list`, `profiles.set_default`, `session.send_turn`, `session.send_thread_turn`, turn-queue RPCs (`enqueue`/`edit`/`remove`/`resume`/`steer`/`list_turn_queues`), `session.list_agent_providers`, `session.list_agent_sessions`, `session.resume_agent_session`, `session.switch_thread_provider`, `session.agent_options`, `session.set_agent_config`, `session.side_question`, `session.close_side_question`, `session.provider_quota`, subagent/span RPCs, `permissions.resolve`, `policy.set_approval_mode`, `session.cancel`, `session.shell`, remaining `TerminalPtyUseCasePort` methods (`create_terminal`, `pty_resize`, `pty_snapshot`, `pty_scroll`, `pty_restart`), all `WorktreeUseCasePort` methods (incl. `worktree_diff_stats`), `AutocompleteContextPort` methods, and all `RaceUseCasePort` / `SnapshotUseCasePort` methods. Idempotent dedicated calls retry automatically on transient connection drops (`is_idempotent_rpc`).
  - **Stale-Daemon `-32601` Fallback:** `UnixSocketEngineClient::parse_rpc_response` (`is_optional_stale_empty_list_rpc`) degrades `-32601` (`Method not found`) on `session.list_agent_providers`, `session.list_recent_prompts`, `session.list_workspace_files`, `session.list_turn_queues`, `session.execution_spans`, `session.worktree_diff_stats`, `session.list_races`, and `session.list_snapshots` (and their short aliases) to `[]`, allowing newer TUI clients to attach cleanly to older daemons.
- **Dedicated event stream & Auto-Reconnect (`session.subscribe_events`):** Sends `{"jsonrpc":"2.0","id":1,"method":"session.subscribe_events","params":{}}`, receives `{"result":{"subscribed":true}}`, and streams newline-delimited `EngineStreamEvent` frames continuously into a bounded `mpsc::channel(1024)`. On EOF/disconnect, `reconnect.rs` emits `EngineStreamEvent::DaemonDisconnected`, backs off exponentially (`50 ms` → `500 ms` up to `30 s`), re-subscribes on reconnect, and emits `EngineStreamEvent::DaemonReconnected` so `runner/reconnect.rs` re-hydrates session state and refreshes `@file` autocomplete automatically.

### JSON-RPC 2.0 Methods (`crates/grein-cli/src/engine/rpc/mod.rs`)

| Primary Method | Accepted Alias | Purpose |
| :--- | :--- | :--- |
| `session.ping` | — | Health check & server handshake (`{"pong": true, "version", "protocol_version", "pid", "started_at"}`) |
| `session.focus_workspace` | `focus_workspace` | Focus existing workspace root matching `cwd` (canonical repo/dir, optional `kind` and `profile_id`) or create one |
| `session.ensure_main_thread` | — | Return or initialize primary root agent thread |
| `session.create_root_thread` | `session.create_root` | Create root or sibling agent/terminal/group thread (`title`, `cwd`, `parent_thread_id`, `agent_provider` / `provider`, `profile_id`, `kind`, `rows`, `cols` optional) |
| `profiles.list` | `session.list_profiles` | List configured `ProfileSummary` records (with `is_default`, `backend`, `mcp_count`, `prompt_on_enter`) |
| `profiles.set_default` | `session.set_default_profile` | Persist global default profile (`name` / `profile_id`) |
| `session.create_group` | `create_group` | Create structural `ThreadKind::Group` folder (`title`, `parent_thread_id`, `cwd` optional) |
| `session.fork_thread` | — | Fork branch from `parent_node_id` / `source_thread_id` (`title` and `agent_provider` / `provider` optional; routes to `fork_thread_with_provider` when provider is supplied) |
| `session.rename_thread` | — | Update or clear thread `custom_name` |
| `session.set_thread_cwd` | `set_thread_cwd` | Persist updated working directory `cwd` for `thread_id` (`/:cd <path>`) and invalidate stale ACP session |
| `session.list_threads` | — | List all `ThreadSummary` records |
| `session.thread_metadata` | — | Fetch `Vec<ThreadMeta>` (`kind`, `cwd`, `git_branch`, `git_remote`, `git_dirty`, `agent_provider`, parent linkage) |
| `session.delete_thread` | — | Delete thread and return `next_active_thread_id` |
| `session.get_transcript` | — | Fetch trunk transcript (`thread_id` optional) |
| `session.send_turn` | — | Send prompt (`thread_id` optional) |
| `session.send_thread_turn` | — | Send prompt (`attachments: Vec<ImageAttachment>` optional) to explicit `thread_id` |
| `session.enqueue_thread_turn` | — | Enqueue prompt (with optional `attachments`) onto thread turn queue |
| `session.edit_queued_turn` | — | Edit prompt text of a queued turn (`thread_id`, `queue_id`, `prompt`) |
| `session.remove_queued_turn` | — | Remove a queued turn (`thread_id`, `queue_id`) |
| `session.resume_turn_queue` | — | Resume paused turn queue execution on `thread_id` |
| `session.steer_thread_turn` | — | Steer active thread with a queued high-priority turn (`thread_id`, `prompt`, optional `attachments`) |
| `session.list_turn_queues` | — | List pending turn queues across threads |
| `session.merge_thread` | — | Join branch into parent (`target_thread_id` / `target_id` and `summary` optional) |
| `session.cancel` | — | Cancel active ACP turn on `thread_id` |
| `session.reset_thread` | `reset_thread` | Clear `acp_session_id` / active ACP session & reset thread transcript (`/clear`, `/:clear`) |
| `session.shell` | — | Execute bounded `!cmd` shell command on `thread_id` |
| `session.agent_metadata` | — | Fetch model, mode, options, and commands across active ACP sessions |
| `session.agent_options` | — | Fetch `AgentOptionsSnapshot` for `thread_id` |
| `session.set_agent_config` | — | Apply ACP `config_id`/`value` (`set_default` optional; scoped per `provider_id`) |
| `session.list_agent_providers` | `list_agent_providers` | List registered `AgentProviderInfo` records sorted with active default first (`-32601` degrades to `[]` in `UnixSocketEngineClient` & `EngineClientPort`) |
| `session.list_agent_sessions` | `list_agent_sessions` | List discoverable ACP sessions (`thread_id`, optional `cwd`) via `AgentDriver::list_sessions`, returning `AgentSessionListResult` |
| `session.resume_agent_session` | `resume_agent_session` | Attach/resume an ACP session (`thread_id`, `session_id`, optional `cwd`, `title`) via `session/load` (with history replay) or `session/resume` |
| `session.switch_thread_provider` | `switch_thread_provider` | Persist `agent_provider` (`provider` / `agent_provider` param) on `thread_id`, clear `pending_thread_config`, reset ACP session, emit `ThreadMetadataUpdated`, and return `{"provider": resolved}` |
| `session.side_question` | — | Dispatch side-question prompt (`context_mode`, optional `thread_id`, `question_id`, `acp_session_id`) |
| `session.close_side_question` | — | Close side-question ACP session (`acp_session_id`, optional `thread_id`) |
| `session.provider_quota` | `provider_quota` | Fetch `Option<ProviderQuotaSnapshot>` for active or specified `thread_id` |
| `session.list_subagents` | `list_subagents` | List observed subagents grouped by `thread_id` |
| `session.subagent_transcript` | `subagent_transcript` | Fetch `Option<SubagentTranscriptSnapshot>` for (`thread_id`, `subagent_id`) |
| `session.dismiss_subagent` | `dismiss_subagent` | Dismiss a subagent entry (`thread_id`, `subagent_id`) |
| `session.dismiss_terminal_subagents` | `dismiss_terminal_subagents` | Dismiss completed/failed subagents on `thread_id` |
| `session.execution_spans` | `execution_spans` | Fetch `Vec<ExecutionSpan>` timeline entries for `thread_id` |
| `permissions.resolve` | — | Resolve pending tool permission (`request_id`, `allow` / `decision`, optional `option_id` / `scope`) |
| `policy.set_approval_mode` | `session.set_approval_policy` | Update live `tool_approval_policy` (`mode` / `policy`: `safe` \| `ask` \| `auto`) |
| `session.create_terminal` | `create_terminal` | Spawn interactive PTY terminal thread |
| `session.pty_write` | `pty_write` | Write raw input bytes to PTY |
| `session.pty_resize` | `pty_resize` | Resize PTY (`rows`, `cols`) |
| `session.pty_snapshot` | `pty_snapshot` | Capture live `PtyScreenSnapshot` |
| `session.pty_scroll` | `pty_scroll` | Scroll PTY scrollback buffer by `delta` |
| `session.pty_restart` | `pty_restart` | Restart exited PTY in persisted `cwd` |
| `session.ensure_thread_worktree` | `ensure_thread_worktree` | Allocate branch worktree or shadow directory |
| `session.list_worktrees` | `list_worktrees` | Discover worktrees across active/known repos |
| `session.switch_thread_worktree` | `switch_thread_worktree` | Attach `thread_id` to `target_path` / `path` (resetting ACP if needed) |
| `session.remove_worktree` | `remove_worktree` | Remove non-primary worktree (`force` optional) |
| `session.worktree_diff_preview` | `worktree_diff_preview` | Return git or shadow diff preview for `path` |
| `session.worktree_diff_stats` | `worktree_diff_stats` | Return git/shadow `+N -M` `WorktreeDiffStat` rows (optional `thread_ids`) |
| `session.prune_worktrees` | `prune_worktrees` | Prune stale worktree registrations |
| `session.list_recent_prompts` | `list_recent_prompts` | Query recent user prompts for Tier 2 autocomplete |
| `session.list_workspace_files` | `list_workspace_files` | List up to 5,000 workspace files for Tier 1 autocomplete |
| `session.start_race` | `start_race` | Start parallel multi-racer race (`StartRaceRequest`) |
| `session.list_races` | `list_races` | List persisted `RaceSnapshot` records |
| `session.preflight_race_winner` | `preflight_race_winner` | Preflight winner mergeability (`race_id`, `winner_thread_id`) |
| `session.resolve_race_winner` | `resolve_race_winner` | Apply winning racer and finalize race (`ResolveRaceWinnerRequest`) |
| `session.cancel_race` | `cancel_race` | Cancel running race (`race_id`) |
| `session.list_snapshots` | `list_snapshots` | List workspace snapshots (optional `thread_id`) |
| `session.create_snapshot` | `create_snapshot` | Capture workspace snapshot (`CreateSnapshotRequest`) |
| `session.snapshot_diff` | `snapshot_diff` | Diff snapshot against optional `compare_to` or live tree |
| `session.rewind_and_fork_snapshot` | `rewind_and_fork_snapshot` | Fork a new worktree/thread at snapshot state (`RewindAndForkRequest`) |
| `session.restore_snapshot` | `restore_snapshot` | Restore snapshot in place (`RestoreSnapshotRequest`) |
| `snapshots.pin` | `session.set_snapshot_pinned`, `set_snapshot_pinned` | Toggle snapshot pin protection (`snapshot_id`, `pinned`) |
| `session.subscribe_events` | — | Upgrade connection to `EngineStreamEvent` push stream |

`daemon.rs` also retains legacy line-mode commands (`ping`, `send_turn:<prompt>`, `list_entries`) for backwards compatibility with minimal test clients.

---

## 6. Persistence & Modular Guardrails

### XDG Storage Layout (`grein-core::paths`) & Session DAG Database (`session.db`)

All per-workspace state is resolved out-of-tree by `grein-core::paths` and anchored to the primary Git repository root (leaving zero `.grein/` directory pollution or `.git/info/exclude` edits inside project repositories). Non-empty `GREIN_*_DIR` overrides take top priority ahead of `XDG_*` (used directly as the base directory without appending `/grein`):

- **Global Session DAG DB (`session.db`):** `$GREIN_STATE_DIR/session.db` → `$XDG_STATE_HOME/grein/session.db` → `$HOME/.local/state/grein/session.db` (legacy per-workspace `workspaces/<slug>-<hash>/session.db` files are automatically migrated losslessly on startup)
- **Global Daemon Socket & Log:** `$GREIN_RUNTIME_DIR/daemon.sock` → `$XDG_RUNTIME_DIR/grein/daemon.sock` → `<tmp>/grein-<uid_or_hash>/daemon.sock` (daemon log at `$GREIN_STATE_DIR/daemon.log` / `$XDG_STATE_HOME/grein/daemon.log`)
- **Git Worktrees:** `$GREIN_DATA_DIR/worktrees/` → `$XDG_DATA_HOME/grein/worktrees/` → `$HOME/.local/share/grein/worktrees/`
- **Non-Git Shadow Copies:** `$GREIN_CACHE_DIR/shadow/` → `$XDG_CACHE_HOME/grein/shadow/` → `$HOME/.cache/grein/shadow/`
- **User Preferences:** `$GREIN_CONFIG_DB` → `$GREIN_CONFIG_DIR/grein.db` → `$XDG_CONFIG_HOME/grein/grein.db` → `$HOME/.config/grein/grein.db` (`grein-core::paths::config_base_dir()` resolves `$GREIN_CONFIG_DIR` ahead of `$XDG_CONFIG_HOME/grein`; `UserPrefsStore::default_prefs_db_path()` checks `$GREIN_CONFIG_DB` → `$XDG_CONFIG_HOME/grein/grein.db` → `$HOME/.config/grein/grein.db`)

Implemented in [`crates/grein-core/src/storage/sqlite/`](../crates/grein-core/src/storage/sqlite/) (`mod.rs`, `threads.rs`, `nodes.rs`, `migrate.rs`, `profile_root_migrate.rs`), configured with:
- `PRAGMA foreign_keys = ON`
- `PRAGMA journal_mode = WAL`
- `PRAGMA busy_timeout = 5000`

Schema and idempotent `PRAGMA table_info(threads)` column migrations (including `ALTER TABLE threads ADD COLUMN agent_provider TEXT`, `workspace_root TEXT`, `profile_id TEXT`, `SessionRepository::update_thread_agent_provider`, and `migrate_legacy_root_threads_to_profile_roots` in [`profile_root_migrate.rs`](../crates/grein-core/src/storage/sqlite/profile_root_migrate.rs)):

| Table | Key Columns | Constraints & Indexes |
| :--- | :--- | :--- |
| **`nodes`** | `id`, `parent_id`, `role`, `content`, `created_at` | `FOREIGN KEY (parent_id) REFERENCES nodes(id) ON DELETE RESTRICT`; `idx_nodes_parent_id` |
| **`threads`** | `id`, `parent_node_id`, `anchor_id`, `active_leaf_id`, `status`, `created_at`, `title`, `acp_session_id`, `merged`, `parent_thread_id`, `kind`, `cwd`, `custom_name`, `agent_provider`, `workspace_root`, `profile_id` | Foreign keys on `parent_node_id` & `active_leaf_id` (`ON DELETE RESTRICT`); `idx_threads_parent_node`; additive column migrations for legacy DBs (`threads.agent_provider TEXT`, `threads.workspace_root TEXT`, `threads.profile_id TEXT`) |
| **`migrated_workspaces`** | `legacy_key`, `source_path`, `migrated_at` | Primary key `legacy_key` tracking idempotent legacy `workspaces/<slug>-<hash>/session.db` imports |
| **`anchors`** | `id`, `level`, `title`, `slug`, `line_number`, `created_at` | Parsed Markdown heading anchors |
| **`node_anchors`** | `node_id`, `anchor_id` | Composite PK `(node_id, anchor_id)` with `ON DELETE CASCADE` |
| **`blackboard_entries`** | `id`, `key`, `value`, `kind`, `created_at` | Unique `idx_blackboard_entries_key_unique`, `idx_blackboard_entries_kind` |

### Global Preferences Store (`UserPrefsStore`)

Implemented in [`crates/grein-core/src/prefs/store/mod.rs`](../crates/grein-core/src/prefs/store/mod.rs) with path resolution precedence:
1. `$GREIN_CONFIG_DB` (if non-empty)
2. `$XDG_CONFIG_HOME/grein/grein.db`
3. `$HOME/.config/grein/grein.db`

Uses `PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;` on disk and stores records in:

```sql
CREATE TABLE IF NOT EXISTS preferences (
    namespace TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (namespace, key)
);
CREATE TABLE IF NOT EXISTS profiles (
    name TEXT PRIMARY KEY,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
```

- **Namespaces & Tables:** `theme` (`name` + 32 `THEME_COLOR_FIELDS` palette slot overrides, including `table_border`, `table_header`, `heading`, `user_text`, `inline_code`, `inline_code_bg`, and `code_comment`, updated or cleared atomically per token via `UserPrefsStore::set_theme_color_override` and `validate_theme_color_override`), `keybinding` (`BindableAction` canonical name → chord list), `ui` (`sidebar_mode`, `sidebar_min_pct`, `sidebar_max_pct`, `sidebar_fixed_cols`, `sidebar_fixed_pct`, `sidebar_overflow`, `composer_autocomplete`, **`default_agent_provider`**, **`default_profile`**, **`tool_approval_policy`**, **`keymap_profile`**, **`bang_interactive_shell`**, **`bang_shell_rc`**), **`chrome`** (`ChromeVisibilityPrefs`: 9 footer checkboxes + 4 transcript/header checkboxes), and the **`profiles`** table (`ProfileConfig` JSON definitions managed via `grein profile` CLI and `ProfilePickerModal`).
  - `("ui", "default_agent_provider")` is read by `EngineRuntime::effective_available_default_provider()` via `PreferenceRepository` (`LazyPrefsRepository` or `SandboxPreferenceRepository` under `--sandbox`) and persisted from the TUI via `PreferencesPort::save_ui_pref` (`TuiServices::preferences` / `EnginePreferencesBridge`).
  - `PreferencesPort::save_theme_color_override(token, Some(value) | None)` persists individual token color overrides or deletes them when reset, leaving `theme.name` and sibling token overrides intact.
- **Theme Tokens & Markdown Formatting (`grein-tui`):**
  - `THEME_COLOR_FIELDS` (`crates/grein-tui/src/theme/mod.rs`) defines 32 customizable `ThemePalette` tokens (`bg`, `panel_bg`, `status_bar_bg`, `selection_bg`, `selection_fg`, `selection_bar`, `border_focused`, `border_unfocused`, `table_border`, `table_header`, `heading`, `text`, `user_text`, `inline_code`, `inline_code_bg`, `code_comment`, `muted`, `ghost_text`, `accent`, `accent_secondary`, `user_accent`, `dirty`, `success`, `error`, `warning`, `diff_add`, `diff_del`, `diff_hunk`, `pill_write_bg`, `pill_write_fg`, `pill_manage_bg`, `pill_manage_fg`).
  - `render_user_markdown_lines_with_width_and_theme`, `render_markdown_lines_with_width_and_theme`, `table::render_table`, and `inline::parse_inline_spans_with_theme_and_arrow` format user and assistant turns with `user_text`, `inline_code`, `highlight_code_line_with_comment_color` (`code_comment`), `heading`, `accent_secondary` shared across ordered (`1.`) / unordered (`•`) list markers and directional arrows (`→`, `←`, `↔`, `->`, `=>`), `muted` italic blockquotes, `table_border` horizontal rules and GFM box-drawn table borders (`╞═══╪═══╪═══╡` header divider), and `table_header` bold headers rendered on elevated `status_bar_bg` rows, while placing `❯` above leading code fences cleanly and rendering unlabeled and `console`/`text` (`Lang::Plain`) code fences with `╭───` / `╭─ <lang> ─` / `╰───` borders and `│ ` gutters in `muted`/`inline_code`. `style_composer_markdown` / `layout_composer_visual_rows_styled` mirror inline and fenced markdown styling in the Composer with raw delimiters preserved in `muted` and exact byte-stop invariance.
- **Portability:** `TomlSettingsCodec` and `JsonSettingsCodec` power `grein settings export|import` and `grein theme export|import` with merge-patch or `--replace` transactional updates.

### Modular Discipline & Automated Contract Verification

- **`< 1,000`-Line Source Discipline:** Every `src/**/*.rs` file across all five crates stays strictly under 1,000 lines (enforced automatically by `arch_rules_test` Rule 4), with cohesive splits across `storage/sqlite/`, `engine/in_process/`, `bootstrap/`, `pty_session/`, `stdio/`, `app/`, `render/` (including `group_pane.rs`, `checklist.rs`, `chrome.rs`), and `runner/`.

#### Contract & Guardrail Test Suites

| Suite / Module | Location | Verified Contracts & Invariants |
| :--- | :--- | :--- |
| **`arch_rules_test`** | [`crates/grein-cli/tests/arch_rules_test.rs`](../crates/grein-cli/tests/arch_rules_test.rs) | DIP `grein_tui` isolation (Rule 1), pure domain `rusqlite` ban (Rule 2), `TTC-004` test-double segregation (Rule 3), `< 1,000`-line source ceiling (Rule 4), `< 100`-line `main.rs` (Rule 5), **Rule 6 (`TTC-003` Terminal Tier 1 Hosts No Concrete Providers)** forbidding concrete terminal/link-opener providers in `grein-tui/src/terminal/{host,registry,osc8_backend}.rs`, `grein-tui/src/render/screen_links.rs`, `grein-tui/src/link_opener/mod.rs`, and `grein-cli/src/terminal/host.rs`, **Rule 7 (`TTC-005` Keymap Tier 1 No `target_os`)** forbidding `target_os` checks in `keymap/{mod,spi,presets}.rs`, `link_opener/mod.rs`, `terminal/osc8_backend.rs`, `app/**`, and `render/**` outside `keymap/provider/mod.rs`, **Rule 8 (`TTC-006` Engine No Bootstrap or Concrete Isolation Providers)** forbidding `PodmanCliRuntime`, `HostIsolatedConfigProvider`, `PodmanPodIsolationProvider`, `profile_runtime`, `bootstrap`, and `AgyCliQuotaProvider` inside `grein-cli/src/engine/**`, **Rule 9 (`rule_9_workspace_crate_dag`)** enforcing the workspace crate dependency DAG, and **Rule 10 (`rule_10_production_safety_comments`)** requiring `// SAFETY:` documentation on production `unsafe` blocks |
| **`tui_layer_isolation_test`** | [`crates/grein-tui/tests/tui_layer_isolation_test.rs`](../crates/grein-tui/tests/tui_layer_isolation_test.rs) | Prevents upward `runner` or concrete Tier 2 provider references in `grein-tui/src/app/**` production code (`app_production_code_has_no_upward_runner_or_concrete_provider_refs`) and enforces the `< 950`-line source file ceiling across `grein-tui/src/**` (`grein_tui_src_files_stay_under_950_lines`) |
| **`terminal_host_contract_test`** | [`crates/grein-tui/tests/terminal_host_contract_test.rs`](../crates/grein-tui/tests/terminal_host_contract_test.rs) | `TerminalRegistry` priority & `$GREIN_TERMINAL` override resolution, `TerminalKind` kebab-case round-trips, `TerminalSessionHost` enter/leave flush ordering before `disable_raw_mode`, and `TerminalGuard` / `TuiServices::terminal` wiring |
| **`terminal_decoder_test`** | [`crates/grein-tui/tests/terminal_decoder_test.rs`](../crates/grein-tui/tests/terminal_decoder_test.rs) | `TerminalInputDecoder` & `UnixRawInputReader`: `modifyOtherKeys` format 2, rxvt arrows, modified `SS3`, leading-semicolon `CSI`, split-packet `ESC` buffering (`25 ms` idle flush), Kitty Press/Repeat/Release & `KittyProbeScanner`, SGR/X10 mouse, bracketed paste, and `raw_bytes` preservation |
| **`hex_bootstrap_di_test`** | [`crates/grein-cli/tests/hex_bootstrap_di_test.rs`](../crates/grein-cli/tests/hex_bootstrap_di_test.rs) | Typestate `PluginRegistry` rollback/drain, `EngineDependencies` constructor DI, and `ChainedClipboardDriver` trait objects |
| **`multi_provider_acp_test`** | [`crates/grein-cli/tests/multi_provider_acp_test.rs`](../crates/grein-cli/tests/multi_provider_acp_test.rs) | `FrozenPluginRegistry` → `EngineDependencies::{providers, prefs}` injection, concurrent multi-provider turns & shutdown, per-provider `default_config` isolation, `switch_thread_provider` SQLite persistence & session reset, `("ui", "default_agent_provider")` precedence, JSON-RPC / `UnixSocketEngineClient` roundtrips, `-32601 -> []` stale fallback, and `EngineClientPort` event emission |
| **`agent_provider_picker_test`** | [`crates/grein-tui/tests/agent_provider_picker_test.rs`](../crates/grein-tui/tests/agent_provider_picker_test.rs) | `/:agent` composer autocomplete & sibling creation, `:agent` / dynamic `:<provider>` palette suggestions (verifying retired `A` is a no-op) & windowed scroll, `AgentPickerModal` rendering & `install_hint` notices, `[<provider>]` sidebar/status badges, and runner persistence of `default_agent_provider` strictly via `TuiServices::preferences` (`PreferencesPort`) |
| **`discovery_test`** | [`crates/grein-cli/tests/discovery_test.rs`](../crates/grein-cli/tests/discovery_test.rs) | `$PATH` discovery, `[[agents]]` / `[agent]` TOML parsing, malformed/missing config fallbacks |
| **Outbound & DTO contracts** | [`crates/grein-core/tests/port_contracts_test.rs`](../crates/grein-core/tests/port_contracts_test.rs), [`crates/grein-acp/tests/port_contracts_test.rs`](../crates/grein-acp/tests/port_contracts_test.rs), [`crates/grein-workspace/tests/port_contracts_test.rs`](../crates/grein-workspace/tests/port_contracts_test.rs) | `SessionRepository`, `PreferenceRepository`, `AgentDriver`, `WorkspaceIsolationPort`, `AgentProviderInfo`, and backwards-compatible DTO serde defaults |
| **Bootstrap & adapter unit suites** | [`crates/grein-cli/src/bootstrap/mod.rs`](../crates/grein-cli/src/bootstrap/mod.rs), [`registry.rs`](../crates/grein-cli/src/bootstrap/registry.rs), [`plugins.rs`](../crates/grein-cli/src/bootstrap/plugins.rs), [`bootstrap/adapter/`](../crates/grein-cli/src/bootstrap/adapter/mod.rs) | `build_registry` ordering, `agent_plugin_by_name`, `claude-agent-acp` / `claude-code-acp` arg derivation, and `EngineClientPort` adapter wiring |
| **`v07_groups_header_keys_test` & `v07_tui_tools_ctx_test`** | [`crates/grein-tui/tests/v07_groups_header_keys_test.rs`](../crates/grein-tui/tests/v07_groups_header_keys_test.rs), [`crates/grein-tui/tests/v07_tui_tools_ctx_test.rs`](../crates/grein-tui/tests/v07_tui_tools_ctx_test.rs) | Structural `Group` folders & `Group Overview` pane, `✦ org/repo` agent headers, `BindableAction::{NewTerminal, NewRootTerminal}` (and retired `S`/`w` no-ops in Worktrees), `Ctrl+G+z` zoom symmetry, grouped tool-call cards & `Ctrl+O`, `ctx X/Y (%)` gauge & `/:usage`/`/:context`, `/:term --root`, `/:color`/`/:setting`, clean shell borders, and VS16/VS15 PTY wide-char rendering |
| **`v07_cli_engine_test` & `live_checklist_*_test`** | [`crates/grein-cli/tests/v07_cli_engine_test.rs`](../crates/grein-cli/tests/v07_cli_engine_test.rs), [`crates/grein-cli/tests/live_checklist_engine_test.rs`](../crates/grein-cli/tests/live_checklist_engine_test.rs), [`crates/grein-tui/tests/live_checklist_ui_test.rs`](../crates/grein-tui/tests/live_checklist_ui_test.rs) | `create_group` engine/RPC persistence, `git_remote` population, `ClaudeTaskTracker` (`TodoWrite`/`TaskCreate`/`TaskUpdate`), `ListenerToolTracker` (`parent_tool_use_id` subagent routing & `Agent`/`Task` isolation), `UsageUpdate` / `PromptCompleted.usage` context telemetry, and `checklist.rs` rendering |
| **`fences_and_settings_polish_test`** | [`crates/grein-tui/tests/fences_and_settings_polish_test.rs`](../crates/grein-tui/tests/fences_and_settings_polish_test.rs) | Unlabeled & `console`/`text` code fences, `UserTurn` leading fence `❯` placement & `# User:` roundtrip, `Colors` tab `Ctrl+V`/bracketed paste, preset-preserve override retention, `/:color` & `/:setting` aliases, and `?` Help modal layout fit |
| **`v08_*` contract suites** | [`crates/grein-tui/tests/v08_colon_commands_images_test.rs`](../crates/grein-tui/tests/v08_colon_commands_images_test.rs), [`v08_chrome_telemetry_settings_test.rs`](../crates/grein-tui/tests/v08_chrome_telemetry_settings_test.rs), [`crates/grein-cli/tests/v08_cli_engine_test.rs`](../crates/grein-cli/tests/v08_cli_engine_test.rs) | Composer `/:<cmd>` vs ACP `/<cmd>` separation, `/clear` / `/:clear` session reset, clipboard image chip attachment & ACP/staged attachment fallback, `ChromeVisibilityPrefs` persistence & footer/header gating, `KeymapProfileProvider` switching, `GREIN_BANG=1`/`shellrc`/interactive zsh, `daemon start\|stop\|restart\|status`, and `--sandbox` config/state isolation |
| **`v09_*` & migration suites** | [`crates/grein-core/tests/global_migration_test.rs`](../crates/grein-core/tests/global_migration_test.rs), [`crates/grein-cli/tests/v09_auto_server_test.rs`](../crates/grein-cli/tests/v09_auto_server_test.rs) | Unified global `session.db` & lossless legacy `workspaces/` migration, `session.focus_workspace`, `session.ping` version/protocol handshake, `--menu` / `--sandbox` flags, socket auto-reconnect, `/:reload` / `/:reload --server`, `RoutingWorkspaceIsolator`, VT100 CSI/CR compatibility, Option 1 markdown bullet wrapping/copy, and shimmer checklist header |
| **`v091_*`, `v010_*` & `v0101_*` suites** | [`crates/grein-cli/tests/v091_permissions_test.rs`](../crates/grein-cli/tests/v091_permissions_test.rs), [`v091_permissions_ux_test.rs`](../crates/grein-tui/tests/v091_permissions_ux_test.rs), [`v091_clipboard_image_test.rs`](../crates/grein-tui/tests/v091_clipboard_image_test.rs), [`v010_profiles_engine_test.rs`](../crates/grein-cli/tests/v010_profiles_engine_test.rs), [`v010_profile_cli_test.rs`](../crates/grein-cli/tests/v010_profile_cli_test.rs), [`v010_profiles_ux_test.rs`](../crates/grein-tui/tests/v010_profiles_ux_test.rs), [`v0101_command_palette_test.rs`](../crates/grein-tui/tests/v0101_command_palette_test.rs), [`v0101_keybind_diet_test.rs`](../crates/grein-tui/tests/v0101_keybind_diet_test.rs), [`v0101_launch_menu_test.rs`](../crates/grein-tui/tests/v0101_launch_menu_test.rs), [`v0101_launch_modes_test.rs`](../crates/grein-cli/tests/v0101_launch_modes_test.rs) | `PolicyGate` safe/ask/auto rules & TOML overlays, permission queue badge & thread scope, WSL/Wayland/X11 clipboard image detection, `ProfileConfig` / `AgentIsolationPort` / Podman pods, `grein profile` CLI, Profile Roots migration & `ProfilePickerModal`, centered Command Palette & multi-level `Tab` completion, retired `Alt+`/legacy keybind diet, `--menu` launch picker, and retirement of `--agent`/`--standalone` |
| **`v0103` session resume, modal & freeze suites** | [`crates/grein-acp/src/stdio/tests_v0103.rs`](../crates/grein-acp/src/stdio/tests_v0103.rs), [`crates/grein-cli/src/engine/tests/acp_sessions.rs`](../crates/grein-cli/src/engine/tests/acp_sessions.rs), [`crates/grein-tui/tests/v0103_permission_modal_test.rs`](../crates/grein-tui/tests/v0103_permission_modal_test.rs) | ACP `session/list`/`session/load`/`session/resume` framing & capability parsing, `list_agent_sessions` / `resume_agent_session` engine & RPC replay/dedup, bounded scrollable `Permission Required` modal layout/scrolling, and `wl-copy` / `git` bounded timeout & pipe-drain invariants |
| **`v0110` performance, two-tier autocomplete & toast suites** | [`crates/grein-cli/tests/pty_perf_test.rs`](../crates/grein-cli/tests/pty_perf_test.rs), [`crates/grein-tui/tests/v0110_render_perf_and_dopamine_test.rs`](../crates/grein-tui/tests/v0110_render_perf_and_dopamine_test.rs), [`crates/grein-tui/tests/v0110_shell_path_completion_test.rs`](../crates/grein-tui/tests/v0110_shell_path_completion_test.rs) | Compact `{}` `PtyCell` serialization ratio, persistent `pty_write` socket reuse & reconnect recovery, leading-edge PTY flushes, throttled CWD polling, `TranscriptRenderCache` hits & viewport slicing, Kitty `Release` skip, 2 s `ToastState` expiry + `TurnCompleted` duration formatting, Two-Tier `AutocompleteFactory` modes, `!cmd` `$PATH` + `~/...` popup drill-down, and `ETXTBSY` script spawn hardening |
| **`v0120` dopamine polish, composer UX, `/resume` & table cell suites** | [`crates/grein-cli/tests/v0120_diffstats_and_join_test.rs`](../crates/grein-cli/tests/v0120_diffstats_and_join_test.rs), [`v0120_resume_and_table_copy_test.rs`](../crates/grein-tui/tests/v0120_resume_and_table_copy_test.rs), [`v0120_composer_prompt_and_history_test.rs`](../crates/grein-tui/tests/v0120_composer_prompt_and_history_test.rs), [`v0120_dopamine_badges_flash_osc_test.rs`](../crates/grein-tui/tests/v0120_dopamine_badges_flash_osc_test.rs), [`v0120_headers_join_receipt_test.rs`](../crates/grein-tui/tests/v0120_headers_join_receipt_test.rs) | Gated dirty `git diff --numstat`, `DecisionLandmark::parse`, stale-daemon `-32601` / `R` reload UX, `TableRowMeta` cell-scoped drag & triple-click copy, `ᛇ ` Composer gutter, `ComposerHistory` `↑`/`↓` recall, `DopamineState` unread badges & 150 ms copy flash, Two-Tier `TerminalAdapter::encode_notification` (`OSC 9`/`99`/tmux DCS), live `+N -M` headers, `JoinLandmark` cards, and toggleable inline `TurnReceipt` blocks |
| **Packaging & flake hygiene** | [`crates/grein-cli/tests/flake_test.rs`](../crates/grein-cli/tests/flake_test.rs), [`crates/grein-cli/tests/formula_test.rs`](../crates/grein-cli/tests/formula_test.rs), [`crates/grein-cli/tests/nix_flake_test.rs`](../crates/grein-cli/tests/nix_flake_test.rs), [`crates/grein-workspace/tests/flake_test.rs`](../crates/grein-workspace/tests/flake_test.rs), [`crates/grein-workspace/tests/dev_shell_test.rs`](../crates/grein-workspace/tests/dev_shell_test.rs) | `flake.nix` `packages.default` / `apps.default` / `devShells.default` / `doCheck = true` / explicit `pkgs.<attr>`, absence of duplicate in-repo `Formula/grein.rb` (`rira/homebrew-tap` single source of truth), SHA-pinned `release.yml` hardening, and `SPECIFICATION.md` naming |
