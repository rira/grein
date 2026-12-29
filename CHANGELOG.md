# Changelog

All notable changes to **grein** are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.25.3] - 2026-12-29

### Security
- **`PolicyGate` Shell & Write-Containment Bypasses (`grein-acp`):** Added `ShellKeywordUnwrapper` (`if`, `then`, `elif`, `else`, `while`, `until`, `do`, `coproc`), stripped unquoted redirections anywhere inside simple commands (preserving substitution checks), tracked heredoc delimiters (`<<`/`<<-`) so body quotes never desynchronize subsequent commands, closed `env -S` (`\_`/`\c`), `taskset -c`/`--cpu-list`, and inline/repeated `fish -c` wrapper bypasses, tokenized `COMMAND_SAFETY_RULES` matching against `words` instead of single-space substrings, and added `unique_write_target()` rejecting multi-key/trimmed-whitespace write-containment bypasses.
- **Podman Host Environment Isolation (`grein-workspace`):** `start_sidecar` now passes container `spec.env` through a private `0600` temporary `--env-file` (cleaned up on drop) instead of injecting values into the host `podman` CLI environment.
- **Subagent Transcript Path-Traversal Guard (`grein-cli`):** Added `is_safe_conversation_id` enforcing a single normal path component (rejecting `/`, `\`, `..`, and `\0`) in `extract_created_subagent` and `child_transcript_path`.

### Fixed
- **SQLite Lock Safety, WAL Read Atomicity & DAG Invariants (`grein-core`):** Avoided unconditional `open()`+`close()` on already-`0600` DB/WAL/SHM/journal files in `UserPrefsStore::open` to preserve POSIX `fcntl` locks, rejected trailing `/`, `\`, `/.`, and `/..` paths before mutating parent directory permissions, wrapped multi-query `RaceSnapshot` reads in a read transaction, prevented self-parenting/cycles in `reparent_child_threads`/`replace_thread_root`/`insert_thread_with_conn`, switched `link_node_anchor` to `ON CONFLICT ... DO NOTHING` so FK errors propagate, ordered `list_recent_user_prompts` by `created_at DESC, rowid DESC`, and fixed `compute_leaf_first_prune_ids` handling of cyclic/self-parented `Turn` spans.
- **Gitlink Restore Protection, Shadow Merge-Back & PTY Teardown (`grein-workspace`):** Switched git snapshot restore diffs to `--raw -z` to skip `160000` gitlinks (submodules/nested git repos), added `--no-color`/`--no-textconv` to `diff_tree_binary`, protected skipped directories against `remove_dir_all` file-vs-dir collisions in `copy_file_cow`/`copy_directory_recursive`, walked path components with `symlink_metadata` in `remove_deleted_entries`, passed remaining deadline/cancel into shadow diff stats with cleanup on error/cancel, shared `is_protected_name` in `diff.rs`, and fixed Linux zombie-leader PGID checks in PTY teardown.
- **ACP Shutdown & Channel Teardown Races (`grein-acp`):** Prevented concurrent `terminate()`/`shutdown()` calls from aborting active `exit_monitor_handle` (serializing `AcpStdioDriver::shutdown()`), and updated `into_channels()` to detect closure independently of a blocked `writer_handle` before signalling kill.
- **IPC Framing, Canonical Thread Locks & Bounded Engine Lifecycle (`grein-cli`):** Took `SocketIo` ownership during `UnixSocketEngineClient` writes/reads and validated JSON-RPC response `id`, bounded `PrepareSolicited` waits in `thread_ops`/`race_service` with `invalidate_wedged_session`, canonicalized `thread_id` across `agent_config`, `thread_ops`, `worktree_service`, and `pty_service`, made missing parent threads non-fatal in race landmark insertion after patch apply, re-verified PID match under `spawn.lock` before unlinking `daemon.pid`, tracked adopted Podman pods in `managed_pods`, bounded `list_sessions`/`SideQuestionService` RPCs and `respond_permission`, closed live ACP sessions in `PartialSessionGuard::drop`, and bounded `SideQuestionStore::cancelled_qids` via `in_flight_qids`.
- **TUI Tool Card Finalization, Resumed State Reset & Preview Toggle (`grein-tui`):** Finalized unfinished `ToolCall` cards on `TurnCompleted`, `ThreadStatusChanged("idle" | "error")`, and `ThreadError`, reset `thread_statuses`/permissions/plans in `apply_resumed_thread`, restored `"connecting"` and `thread_turn_started_ms` on the `apply_user_turn_started` `bound == true` path, aligned `Ctrl+O` plan collapse to the previewed thread, and cleared `trace_inspector` on session hydration/reconnect.

## [0.25.2] - 2026-12-29

### Fixed
- **Bounded, Cancellable Pre-Turn Shadow Snapshots & Startup Lock Preemption (`grein-workspace`, `grein-cli`):** Added shared `is_skipped_shadow_dir` filtering across copy, diff, and restore to skip nested `.git` repos and unambiguous generated directories (`node_modules`, `target`, `.venv`, etc., without skipping `dist`, `build`, or `vendor`), enforced `10,000` files / `256 MiB` / `5s` deadline caps plus cooperative `AtomicBool` cancellation on `ShadowCopyIsolator`, emitted `"connecting"` before `capture_pre_turn_snapshot`, released `agent_options`'s `_turn_guard` before `wait_for_available_commands`, preempted in-flight `agent_options` startup on turn/cancel, and made queue-worker lock acquisition cancellable.
- **Post-Cancel Wedged Session Recovery & Engine Hang Hardening (`grein-cli`):** Updated `invalidate_wedged_session` to clear stale persisted `acp_session_id` in SQLite, invalidate dead drivers, and force-invalidate sole-owner drivers on `close_session` timeout while preserving shared drivers with sibling sessions; cleared stale `acp_session_id` on live-driver resume failures/timeouts and deferred persistence until after `activate_session_for_thread`; drained and cancelled pending permissions in `reset_thread_acp_session`; filtered `cancel_session` and `close_session_if_running` by `driver_gen`; closed the cancel-before-send race via atomic `dispatch_state` and deferred `"waiting"` until after `StartSolicited` ack; bounded `PrepareSolicited`/`StartSolicited`/`AbortSolicited` acks, Phase 2 `done_rx` completion (without killing slow Phase 1 tool calls/thinking), and `respond_permission` calls; added a 50ms `SessionListener` event-drain slice with multi-command drain; and supervised queue workers so panics mark thread `Error`, pause the queue, and allow clean recovery.
- **Preview Plan Strip & Phase Transition Hardening (`grein-tui`):** Parameterized plan and subagent strip layout/rendering by `display_thread_id` in single-pane preview mode (and aligned `split_panes.rs`), started `UserTurnStarted` in `"connecting"` to avoid `"waiting"` flicker, seeded `thread_turn_started_ms` on `"connecting"` and `"waiting"`, guarded empty `StreamChunk` events across all stream styles, and kept untargeted `TuiEngineEvent::Error` / `apply_runner_error(None)` notice-only without mutating the active thread.

## [0.25.1] - 2026-12-28

### Fixed
- **Turn Queue Sticky-Paused & Drain Respawn (`grein-cli`, #172):** Restored prior `paused` state after `steer()` completes, avoided sticky `paused = true` when cancelling on an empty queue, respawned drain workers on `end_delete_pause`/`rollback_steer_cancel`/`remove`, and added `shutting_down` guards across queue mutations.
- **SessionListener Backpressure & EventBus Resilience (`grein-cli`, #173):** Bounded `SessionListener` event draining before servicing control commands (preserving `CancelSolicited` vs `AbortSolicited` reasons, active+deferred aborts, and `SyncLeaf` FIFO order), skipped per-child `PreEdit` snapshots for child subagent tool calls, diffed subagent transcript spans to reduce burst volume, raised `EventBus` capacity to 4096, and added bounded standalone resubscribe with exponential backoff.
- **Idle-Cancel Reconciliation, Unsolicited Permissions & TUI Queue Sync (`grein-core`, `grein-cli`, `grein-tui`, #174):** Added `EngineStreamEvent::PermissionsCleared`, awaited bounded concurrent permission cancellation across turn/delete/startup-cancel paths, guarded idle-cancel fallback reconciliation under `thread_locks` against active sessions/turns/queues, stripped ghost `local-pending-*` queue entries, fixed deferred edit draft restoration, and purged stale permissions across turn/status transitions while keeping subagent poller events non-activity.
- **`exec_reload` Socket Flake (`grein-cli`, #171):** Added async `seed_stale_unix_socket` helper with bounded retry backoff to eliminate the `exec_reload` Unix socket test flake.

## [0.25.0] - 2026-12-27

> **Note:** `v0.25.0` supersedes the unpublished `v0.24.0` tag and includes all `0.24.0` security, stability, and architectural changes (`#152`–`#165`) below.

### Added
- **Attach-Only Remote Daemon Sessions (`grein-cli`, `grein-tui`, #167):** Added `grein --remote <host>` (and `--remote-socket <path>`) to attach to an already-running remote `grein` daemon over SSH Unix-socket forwarding with `BatchMode=yes`, private `0o700` staging directory, graceful `SIGTERM`/`SIGHUP` handling, `ConnectionRefused`/`NotFound` retry via `from_verified_stream`, `REMOTE <host>` TUI badge, and guards blocking `--sandbox`/`--menu`/`--profile`/non-TTY/`/:reload --server`/stale-daemon restarts in remote mode.

### Changed
- **CI & Release Pipeline Hardening (`.github/workflows/`, `crates/grein-cli`, #168):** Added SHA-pinned `Swatinem/rust-cache` across CI and Release workflows, set `RUST_TEST_THREADS=2` on macOS to reduce contention flakes, and split macOS release builds into parallel `x86_64-apple-darwin` (native + tests) and `aarch64-apple-darwin` (cross-compiled) jobs with unified `codesign`/`lipo`/`minos` checks. Updated `formula_test.rs` with step-scoped and order-independent matrix assertions.

### Fixed
- **macOS Clipboard, Daemon PID & ACP Event Races (`grein-tui`, `grein-cli`, `grein-workspace`, #169):** Raised `paste_deadline` (`50ms` -> `500ms`), drained shutdown tasks concurrently under a single `500ms` deadline, ordered `commands_settled` after `AgentCommandsUpdated` emission, moved atomic `0o600` `write_pid_file` and identity-captured `bind_socket_with_private_permissions` into a unified `spawn_blocking` startup task with `pid_written`-gated `CancelStartupGuard` cleanup (extracting `daemon_tests.rs` to stay under the 1,000-line ceiling), and hardened 8 flaky test suites across `grein-tui`, `grein-cli`, and `grein-workspace`.

## [0.24.0] - 2026-12-27

### Security
- **Block `file://` Links by Default (`grein-tui`, #158):** `file://` links are now blocked by default to prevent accidental local-file execution/opening, alongside stricter link opening, OSC52, async I/O, panic hygiene, and hang fixes (WS-7).
- **Stricter `PolicyGate` & Worktree Containment (`grein-acp`, #153):** Tightened `PolicyGate` auto-allow rules, enforced worktree write containment, and added secret redaction (WS-1).
- **Block Unsafe Podman Profile Flags (`grein-workspace`, #154):** Rejected unsafe Podman profile flags including `host` network, `--log-driver`, and `--oom-kill-disable`, alongside snapshot containment, async offload, and git hygiene hardening (WS-2).

### Added
- **Non-Destructive Stalled Turn Detection (`grein-core`, `grein-cli`, `grein-tui`, #165):** Detects turns with 10 minutes of zero ACP activity (excluding `RunningTools`) as `stalled · silent Xm` without cancelling them, and surfaces them under Control Tower `Attention` (WS-10).

### Changed
- **Workspace Formatting & File-Size Ceiling Splits (`grein-cli`, `grein-workspace`, `grein-tui`, #162, #163):** Split oversized modules ahead of workspace-wide `cargo fmt --all` and re-enabled blocking `rustfmt` verification in CI.
- **TUI Layer Isolation & Tier 2 Wiring Split (`grein-tui`, #161):** Broke the `app`/`runner` dependency cycle, moved default Tier 2 `TuiServices` wiring into `service_wiring.rs`, split oversized modules, and added `tui_layer_isolation_test` (WS-8B).
- **CI, Nix & Release Hardening (`.github/workflows/`, `flake.nix`, #160, #164):** Hardened workflows, Nix flake filesets, docs, and test hygiene; removed deprecated in-repo `Formula/grein.rb` (WS-9); switched macOS runners to `macos-15-intel` with Universal SDK cross-compilation, `codesign`/`lipo`/`minos` checks, and widened release test timeouts.

### Fixed
- **Core SQLite & Port Boundaries (`grein-core`, #152):** Atomic in-place thread root update, SQLite hardening, and cleaner port boundaries (WS-4).
- **Daemon & Headless Hardening (`grein-cli`, #155):** Hardened daemon lifecycle, read-only headless commands, and bounded `EventBus` handling (WS-3).
- **PTY FFI & Orphan Cleanup (`grein-workspace`, `grein-tui`, #156):** Hardened PTY FFI, pre-reap orphan cleanup, and terminal teardown (WS-5).
- **ACP Stdio Transport Hardening (`grein-acp`, #157):** Bounded JSON-RPC framing codec, cancellation guards, and fail-fast hang fixes (WS-6).
- **Terminal Setup Transactions & Arch Rules (`grein-cli`, #159):** Hardened terminal setup transactions and added `rule_9_workspace_crate_dag` and `rule_10_production_safety_comments` (WS-8A).

## [0.23.0] - 2026-12-26

### Added
- **In-Place Queue Editing & Reliable `Ctrl+Enter` Steer (`grein-tui`, #150):** Clicking a queued item or pressing `Up` on an empty composer now edits the turn in place via `edit_queued_turn`, preserving queue order. Includes `editing_queued` border indicator, `Esc`/`Ctrl+C` cancel without removing the queued item or cancelling the active turn, full `pending_edit_originals` rollback & draft-stash protection (including `QueuedPromptEditSucceeded`, `QueuedPromptEditFailed`, `local-pending-*` re-keying, reconnect preservation, and image-attachment gating during queued edits), `BindableAction::Steer` (`/:steer`), `modifyOtherKeys=2` Kitty-probe fallback bytes declared cleanly on Tier 2 providers (`TerminalProtocolPlan` — `TTC-003`), and `is_thread_busy_or_permission` separation so `Ctrl+Enter` works during `permission_required` without enabling accidental `Ctrl+C`/`Esc` cancellation.
- **Control Tower `Recent` Default Filter (`grein-tui`, #150):** Defaults Control Tower to `TowerFilter::Recent` (30-minute activity window) cycling `Recent -> All -> Attention -> Active -> Recent`, with `:tower recent`, `+N quiet (f: All)` summary hint, canonical `filter_tower_snapshot` filtering via `TowerRow::is_recent`, monotonic `thread_last_activity_ms` tracking across thread lifecycle & permission events, and cleanup on delete / full re-hydration.
- **`ThemePreset::Matrix` & `StreamStyle` (`grein-tui`, #150):** Added the 19th theme (`matrix`, dark CRT phosphor green palette passing truecolor and 256-color WCAG AA checks) and `StreamRevealQueue` with `Instant`, `Smooth`, and `Retro` (with blinking `█` cursor) streaming reveal modes configurable via Settings (`Streaming style`), with independent `last_reveal_at` / `reveal_deadline` 60 FPS pacing.

### Changed
- **README Overhaul (`README.md`, `docs/TERMINALS.md`, #150):** Streamlined `README.md` and extracted terminal capability/setup details into `docs/TERMINALS.md`.
- **Release CI macOS Runner (`.github/workflows/release.yml`, #150):** Switched macOS builds from retired `macos-14` to `macos-15` and pinned `MACOSX_DEPLOYMENT_TARGET: "13.0"` on both native and cross-compiled macOS build steps.

### Fixed
- **XDG Worktree Test Parallel Race (`grein-cli`, #150):** Replaced global XDG directory listing assertions in `tests_worktree.rs` with race-free `dir_contains_name` checks.

## [0.22.0] - 2026-12-26

### Changed
- **Control Tower Wide Modal (`grein-tui`, #148):** Hoisted Control Tower out of Stage split slots into a centered wide modal (`92% × 84%`) with `Clear` + `panel_bg` fill, OSC8 link clipping, full hardware cursor & popup suppression behind the modal, global key routing, outside-click dismiss, preserved split layout and focus (`is_stage_preview_active()` cleanup and `ToggleWorktrees` clear), removed the `"Stage · "` title prefix, and removed the duplicate `[Filter: ...]` badge.
- **Release CI macOS Runner (`.github/workflows/release.yml`, #148):** Switched macOS build runner from `macos-latest` to `macos-14` to avoid hosted arm64 capacity timeouts.

### Performance
- **Incremental Prefix+Tail Transcript Cache (`grein-tui`, #148):** Split `TranscriptRenderCache` so streaming `StreamChunk` appends reuse the cached completed prefix (`0..n-1`) and only parse/wrap the active tail block, eliminated 2× full-transcript `String::clone()` per chunk via in-place `append_stream_chunk_md`, skipped redundant allocations on steady-state chunks, and highlighted only the visible viewport slice when transcript search is active.
- **Incremental Streaming Code-Fence Highlighting & View Caches (`grein-tui`, #148):** Added `highlight_streaming_block_with_palette` backed by a separate 8-entry LRU `STREAMING_FENCE_CACHE` using `ParseState` + `ScopeStack` checkpoints (dropping unclosed code blocks from $O(L^2)$ to $O(L)$ without evicting completed blocks from the 128-entry `BLOCK_CACHE`), and added 4-entry LRU caches to `SideQuestionModal` and `SubagentInspector`.
- **60 FPS Stream Pacing, Buffered Stdout & DEC 2026 Framing (`grein-tui`, #148):** Set `MissedTickBehavior::Skip` on the 50 ms animation tick, coalesced stream-only event batches to 16 ms (60 FPS) while keeping 0 ms input/discrete redraws, wrapped `stdout` in a 64 KiB `BufWriter`, added DEC Mode 2026 synchronized output framing on `Osc8Backend` (with flush-before-drop teardown order and `Option<B>` safe `Drop`/`into_inner`), and removed redundant per-cell `sanitize_osc8_url`.
- **Backend Stream & Snapshot Offload (`grein-cli`, `grein-workspace`, #148):** Bounded `concise_summary` to a 512-byte UTF-8 prefix, throttled incremental `ThoughtChunk` / subagent `ExecutionSpanUpdated` emissions to 250 ms while preserving full detail on close, skipped per-chunk locks/JSON parsing when no subagents/races are active, offloaded `capture_snapshot` (`git` & `shadow`) and `poll_os_cwd` (`lsof`) to `tokio::task::spawn_blocking`, and burst-coalesced daemon NDJSON writes (up to 64 events per flush).

## [0.21.2] - 2026-12-23

### Changed
- **Remove Bare `q` Quit in Manage Mode (`grein-tui`, #146):** Bare `q` no longer exits Grein in `MANAGE` (`FocusedPane::Tree` for both `Grein` and `Worktrees` views) or legacy `FocusedPane::Transcript`. `Ctrl+C` in `MANAGE` remains available as an emergency quit trigger, `:q` / `:quit` / `:exit` / `/:q` / `/:quit` / `/:exit` and user-bindable `BindableAction::Quit` continue to work, and `q` still dismisses modals, `LaunchMenu`, and Stage overlays without quitting. Updated the empty Composer `Ctrl+C` hint to `Use /:quit (or :q) to exit`, Help modal `MANAGE_SEC`, integration tests, and docs.

### Fixed
- **Claude in Chrome Support in Agent Mode (`grein-acp`, `grein-cli`, #146):** Added `AcpSessionOptions` and `*_with_options` methods on `AgentDriver` / `AcpStdioDriver` with recursive `_meta` object merging (preserving `_meta.antigravity` alongside `_meta.claudeCode` and omitting `_meta` when empty). Added a 9-tier Claude Chrome resolver (`GREIN_CLAUDE_CHROME` -> `managed-settings.json` -> `CLAUDE_CODE_ENABLE_CHROME` -> project `.claude/settings.local.json` -> project `.claude/settings.json` -> `$CLAUDE_CONFIG_DIR/settings.json` / `~/.claude/settings.json` -> `$CLAUDE_CONFIG_DIR/.claude.json` -> `~/.claude.json`), skipped for non-Claude providers and network-isolated Podman profiles, and offloaded to `spawn_blocking`.
- **Quota Probe `ETXTBSY` Spawn Retry (`grein-cli`, #146):** Added a bounded `ETXTBSY` (`os error 26`) retry loop when spawning the quota probe command, matching `grein-acp/src/stdio/process.rs` and eliminating parallel Nix sandbox test flakes.

## [0.21.1] - 2026-12-23

### Changed
- **Thread Lifecycle & UI Performance (`grein-core`, `grein-workspace`, `grein-cli`, `grein-tui`, #144):** Enabled `PRAGMA synchronous = NORMAL` alongside WAL in `session.db` and `grein.db`, added 7 idempotent SQLite indexes, switched hot reads to `prepare_cached`, added lightweight `list_node_headers()` (avoiding full message content blobs), removed redundant pre-create/pre-delete `compute_thread_metadata` storms, batched `hydrate_summaries` via `get_thread_transcripts`, cached `worktree_root_cache`, reduced `next_child_agent_title` to `O(T)`, deduplicated double skill FS scans, batched snapshot ref deletion via `git update-ref --stdin -z` offloaded to `spawn_blocking`, detached PTY drops, ran `close_session_if_running` concurrently, added `ThreadStore::thread_index` (`O(1)` lookup), replaced global stream flags with `TuiEnginePort::broadcasts_metadata_on_mutations()`, and eliminated `O(T²)`/`O(T³)` tree scans.

### Fixed
- **Cascading Group Delete & Sole-Root Auto-Seed (`grein-cli`, `grein-tui`, #144):** Cascade-deletes both root and nested groups with dangling-parent consistency and cycle guards, allows deleting the sole root group (auto-seeding a fresh default root and starter agent thread with isolated history) while keeping the sole non-group thread guard intact before any pre-cancellation runs, pre-cancels turns/queues/permissions before acquiring delete turn locks with RAII `DeletePauseGuard` fencing, fixes the `pty_cwd_track` leak, re-validates PTY handles via `std::ptr::addr_eq`, preserves optimistic metadata during orphan pruning via `authoritative_meta_ids`, clears orphan queue tracking, adds `"Deleting context..."` feedback, and renders Group errors visibly in the status bar and Group pane banner.

## [0.21.0] - 2026-12-23

### Added
- **Column-First Split Pane Resizing (`grein-tui`, #141):** Added per-session `SplitRatios` (`col_x`, `left_y`, `right_y`) with minimum pane bounds (`16x6`), ±2-row magnetic snap, 2-cell seam mouse divider drag and aligned `CrossSection` dual drag with deferred `PtyResize` and double-click reset, `Alt+Shift+Arrows` / `Alt+0`, `/:resize`, and Help modal shortcuts.
- **Snapshots Diff Mode Toggle (`grein-tui`, #142):** Added `Tab` / `BackTab` toggle inside Snapshots Timeline between **Diff vs Live Workspace** and **Diff vs Previous Snapshot**.

### Fixed
- **Snapshot Preview Diff Layout, State Races & Worktree Anchor (`grein-tui`, `grein-cli`, `grein-workspace`, #142):** Fixed collapsed empty diff box (`Constraint::Fill(45)`/`Fill(55)` plus height hint below 12 rows), globally monotonic `AtomicU64` request IDs with strict pair matching eliminating stale/reopen/pre-restore races, inline error display, accurate `diff_max_scroll` clamping, active thread worktree anchor resolution with workspace-root guard, cross-workspace diff rejection, shadow exclude argument order, `--no-ext-diff --no-textconv --` consistency, and inherited `GIT_*` env clearing.

## [0.20.6] - 2026-12-22

### Added
- **Clickable Code-Block Quick Copy (`grein-tui`):** Added a `" ⧉"` quick-copy target (`CodeCopyTarget`) to non-empty fenced code block headers across the single-pane transcript, split-pane transcript, and side-question modal (omitting the icon on empty/whitespace-only fences and suppressing background pane flash behind active modals).

### Fixed
- **Lighter Table Borders & Un-Dimmed Plain Code Blocks (`grein-tui`):** Blended `table_border` 50% from `border_unfocused` toward `muted` across all 17 RGB presets (`Ansi` unchanged) with contrast nudging against `panel_bg` and `bg`, and removed `Modifier::DIM` on plain/`text`/`markdown` and untagged fenced code blocks to preserve crisp `inline_code` readability.
- **Pipe-Free Code Fences & Clean Selection Extraction (`grein-tui`):** Removed the `"│ "` left rail from plain/`text` code blocks so both in-TUI selection and native terminal Shift+drag copy cleanly without pipe prefixes, and added `is_fence_chrome` skipping plus `gutter_prefix_cols` stripping on blockquotes and expanded tool outputs across drag, double-click, and triple-click selection.

## [0.20.5] - 2026-12-21

### Fixed
- **Claude & Agent Subagent Lifecycle Accuracy (`grein-cli`, `grein-core`):** Added terminal-state detection (`stop_reason` / `result` and quiet final-text fallback) to `ClaudeSubagentObserver`, enforced transcript freshness checks in `is_confirmed_running`, retired dismissed/pruned/re-registered Claude JSONL paths to prevent re-linking stale transcripts, treated missing child transcript directories as stale, and stamped `completed_at_ms` across `SubagentSnapshot` and `SubagentTranscriptSnapshot`.
- **Automatic Turn-Boundary & Idle/TTL Subagent Pruning (`grein-cli`):** Pruned terminal subagents when a new turn starts (`StartSolicited`) while keeping active `Running` subagents intact, added a 15-second background sweep reconciling orphaned idle-parent subagents and expiring terminal entries (`60s` stale / `5m` done), prevented cross-store status desync between observers and Layer-1 state, cleaned dead-driver permissions/sessions consistently, and exposed `session.dismiss_subagent` / `session.dismiss_terminal_subagents` RPCs.
- **Clean Sidebar, Subagent Strip & Frozen Timers (`grein-tui`):** Restricted the chat-pane subagent strip and split-pane footer badge to active `Running` subagents, collapsed finished subagents under `▸ ◈ N completed` in the sidebar tree (keeping inspected entries inline), froze elapsed durations at `completed_at_ms` instead of ticking indefinitely, pruned terminal subagents locally on turn start, and enabled dismissing terminal subagents or completed groups with `d`.

## [0.20.4] - 2026-12-21

### Fixed
- **Post-Crash `"Waiting for model"` SQLite Reconciliation & Orphan Cancel (`grein-core`, `grein-cli`):** Automatically reconciles orphaned in-flight `threads.status` rows back to `idle` (preserving `error`) and cancels interrupted `running` races/racers on engine startup and clean shutdown, regardless of DB path; `cancel_turn` now resets orphaned non-idle/non-error threads and emits `ThreadStatusChanged("idle")` + `TurnCancelled` when no live ACP session is active.
- **ACP Session Resume Timeouts & Wedged Driver Eviction (`grein-cli`):** Bounded post-handshake ACP session RPCs (`session/resume`, `session/load`, `session/new`, `set_config_option`, `set_session_model`, `set_session_mode`) with a 20s timeout, unconditionally evicting and shutting down hung drivers so timed-out `session/resume` falls back cleanly to a fresh driver + `session/new`, invokes `alias_session` on remapped IDs, and prevents `agent_options` from holding the thread lock indefinitely.

### Refactored
- **Horizontal Two-Tier TUI Feature Architecture (`grein-tui`, `grein-cli`):** Added Tier 1 `FeatureHost` SPI and scoped keybind collision guard (`features/`), extracted `SideQuestionFeature`, `SnapshotsFeature`, `RaceFeature`, `ControlTowerFeature`, and `TraceInspectorFeature` with isolated black-box tests, and consolidated redundant Core stage switchboards cleanly below the 1,000-line file ceiling.

## [0.20.3] - 2026-12-19

### Fixed
- **Racy-Git Snapshot Capture Consistency (`grein-workspace`):** Preserved the real `.git/index` modification timestamp on the temporary `GIT_INDEX_FILE` inside `capture_worktree_tree` (falling back to a fresh index if copying or preserving the timestamp fails) so same-size overwrites written within the commit mtime tick are reliably detected and captured.

## [0.20.2] - 2026-12-19

### Fixed
- **Nix Sandbox Workspace Path Resolution (`grein-cli`):** Fixed `EngineDependencies::for_storage` and `InProcessEngine::with_dependencies` so `worktrees_base_dir`, `shadow_base_dir`, and `snapshots_base_dir` overrides are honored instead of eagerly falling back to `$HOME`, derived `--sandbox` snapshot directories from `shadow_base_dir`, and isolated `v019` race integration tests from `$HOME` so `nix build` / `nix run` succeed cleanly inside the Nix sandbox.

## [0.20.1] - 2026-12-19

### Fixed
- **Active Prompt Working Indicator (`grein-tui`):** Rendered the inline `● working` indicator as foreground-only (`theme.accent` + bold) without the `selection_bg` background fill rectangle.
- **Composer Placeholder Clutter (`grein-tui`):** Simplified the empty Composer placeholder to `Message agent... (/:)` (`Message...` on narrow panes), avoiding duplication of the shortcuts already shown in the empty transcript onboarding hints.

## [0.20.0] - 2026-12-19

### Added
- **Time-Travel Checkpoints & Snapshots (`grein-core`, `grein-workspace`, `grein-cli`, `grein-tui`):**
  - Added `WorkspaceSnapshot` domain model, `WorkspaceSnapshotPort`, SQLite `workspace_snapshots` persistence (with cascade cleanup and pin preservation during retention pruning), and a `git commit-tree` snapshot driver (`refs/grein/snapshots/<id>`) supporting non-destructive in-place restore preserving `.gitignore`d build/cache directories alongside isolated worktree forking from snapshot commits (`ShadowCopyIsolator` fallback for non-git workspaces).
  - Added automatic pre-turn and pre-tool checkpoint capture (write/edit/command tool filtering, bounded deduplication, and redundant tree cleanup) plus manual `/:checkpoint [label]` creation and daemon JSON-RPC routes `snapshots.list`, `snapshots.create`, `snapshots.diff`, `snapshots.rewind_fork`, `snapshots.restore`, and `snapshots.pin`.
  - Added `StageViewId::Snapshots` (`"snapshots"`, toggled via `/:snapshots` / `:snaps` / `:timeline` / `:rewind`) featuring chronological timeline navigation, inline unified diff preview (`d`), manual checkpoint save (`s`), pin/unpin protection (`p`), two-step confirmed files-only restore (`r`) or full conversation rewind (`R`, always capturing a `PreRestore` safety checkpoint first and validating DAG ancestry), and isolated worktree rewind-and-fork (`f` / `Enter`).
  - Integrated checkpoint (`⟲`) badges and metadata into `INSPECT · TRACE` (`s` jumps to the snapshot timeline at the matched checkpoint; `f` rewinds and forks directly from a turn or tool span).

## [0.19.0] - 2026-12-19

### Added
- **Fork-and-Race Parallel Execution (`grein-core`, `grein-workspace`, `grein-cli`, `grein-tui`):**
  - Fork 2–3 concurrent agent racers from any active thread onto isolated git worktrees anchored cleanly at the parent's `base_ref` (`WorktreePatchPort::create_worktree_at_ref` / non-git shadow snapshot fallback), supporting cross-provider or same-provider per-slot model and effort overrides.
  - Added `/:race` (plus `:race new`, `open`, `close`, `cancel`, `--providers p1,p2[,p3]`), Command Palette actions (`Start Fork-and-Race`, `Open Race Scorecard`), and the `OverlayModal::RaceLaunch` setup modal with 2–3 configurable slots and UTF-8 prompt editing.
  - Added SQLite `race_sessions` and `race_racers` tables (`RaceRepository` with defensive optional-JSON fallback and cascade deletes), per-race serialization locks, and `RaceCoordinatorHost` streaming `EngineStreamEvent::RaceUpdated` with debounced `compute_delta_from_base` diff stats across committed, staged, unstaged, and untracked edits.
  - Added daemon JSON-RPC routes `session.start_race`, `session.list_races`, `session.preflight_race_winner`, `session.resolve_race_winner`, and `session.cancel_race` (with graceful `-32601` fallback for `list_races`).
- **Safe 3-Way Winner Resolution & `RACE · SCORECARD` (`grein-workspace`, `grein-tui`, `grein-cli`):**
  - Added `preview_apply_3way` (`git merge-tree --write-tree` / `--check --3way` fallback) and `apply_winner_3way` (isolated temp `GIT_INDEX_FILE` + patch file `git apply --3way`) with dirty-target refusal, conflict detection and preservation (retaining the winner worktree on conflicts), `Adopt` (switching parent `cwd` and appending a `DecisionLandmark`), `Keep`, and `Discard`/`Cancel`.
  - Registered `StageViewId::RaceScorecard` (`"race"`) into `StageViewRegistry` & `StageViewPrefs` (`disabled_stage_views = "race"`) with responsive width/height comparison columns, live preflight/diff/burn telemetry, confirmation arming strips (including two-step dirty-target override), `d` diff tree-cursor sync, `t` trace jump, and split-pane mouse routing.

### Fixed
- **Custom Worktree Branch Teardown (`grein-workspace`):**
  - Updated `find_worktree_for_removal` to honor custom `worktrees_dir_override` roots so temporary racer and managed branches delete cleanly under custom `worktrees_base` overrides.

## [0.18.0] - 2026-12-19

### Added
- **Live Multi-Agent Control Tower (`TOWER · LIVE`, `grein-tui`, `grein-core`):**
  - Added the interactive **`TOWER · LIVE`** Stage view toggled via **`Ctrl+Shift+G`** (`WRITE` mode), **`c`** (`MANAGE · GREIN`), **`/:tower`** / **`:tower`**, or selecting **`Open Control Tower`** in the Command Palette—available as a single-pane Stage overlay and auto-mounted split `Stage` pane across `1`, `1+1`, `1+2`, `2+1`, and `2×2` grid layouts.
  - Projects workspace-wide or group-scoped thread fleets sorted strictly by urgency (`WaitingPermission` → `Running`/`Tool`/`Connecting`/`Cancelling` → `Queued` → `Error`/`Disconnected` → `Idle`/`Paused` → unread completions) with single-line rows carrying profile pill, tree indentation, status glyph + live phase, active subagent pill, elapsed time, worktree diff counters (`+add -del`), token burn (`in / out`), and status summary.
  - Added single-key and mouse permission triage (`y` allow once, `a` allow session, `n` deny) with a dedicated bottom **Command Preview Strip** (`shell` command, arguments, and cwd), a 300ms row-rebind/selection grace guard (`TOWER_APPROVAL_GRACE`), two-step arming confirmation for `prompt_on_enter`-protected profiles (including inherited child profiles), `Enter` jump to transcript, `t` open Trace Inspector, `d` open worktree diff, `x` cancel active turn, and `f` workspace/group scope cycling.
- **Recursive `Group Overview` Fleet Table (`grein-tui`):**
  - Replaced the flat `Group Overview` thread list with the shared Control Tower fleet renderer, surfacing recursive descendant summaries across nested groups alongside live phases, subagents, worktree diff stats, token burn, and keyboard/mouse navigation (`Enter`, `y/a/n`, `t`, `d`, `x`, `PgUp/Dn`).
- **Modular `StageViewRegistry` & Opt-In View Preferences (`grein-core`, `grein-tui`):**
  - Introduced the compiled-in `StageViewRegistry` contract (`StageViewId`, `StageViewDescriptor`, split-mounting & key-routing traits) unblocking clean Stage composition without footer or pane sprawl.
  - Added `StageViewPrefs` (`disabled_stage_views` in `grein.db`) so optional Stage views such as `tower` can be toggled off cleanly while hiding their chrome hints.
- **Event-Driven Worktree Diff Stats & Engine RPC (`grein-workspace`, `grein-cli`, `grein-core`):**
  - Extended `GitStatusSummary` with bounded `lines_added` and `lines_deleted` calculations (numstat parsing plus symlink-safe, `O_NOFOLLOW`, binary-guarded untracked file line counting capped cleanly).
  - Added `DiffStatRefreshHost` (`Notify` + burst-debounced worker with `ThreadDeleted` sequence-guard eviction) emitting `EngineStreamEvent::WorktreeDiffStatsUpdated` deltas after file-mutating tool finishes, turn completions/cancellations, and shell output, alongside the daemon JSON-RPC method `session.worktree_diff_stats` (alias `worktree_diff_stats`).

## [0.17.0] - 2026-12-19

### Added
- **Execution Waterfall Inspector (`grein-tui`, `grein-cli`, `grein-core`):**
  - Added the read-only `INSPECT · TRACE` execution waterfall view toggled via **`Ctrl+Shift+T`** (`WRITE` mode), **`t`** (`MANAGE · GREIN`), **`/:trace`**, or clicking/drilling into live turns, subagents, phases, tools, permissions, shell steps, and subagent timeline events.
  - Renders newest-first turn groups with wall-clock / relative `[+offset • duration]` bars, status badges, collapsible turn trees (`Enter`/`←`/`→`), row selection (`↑`/`↓`/`j`/`k`), drill-down card (`Enter`) with `Summary`, `Detail`, `Error`, `Exit`, and clickable `file://` path links (plus `OSC 8` terminal hyperlinks), and jump-to-subagent (`g`) directly into `INSPECT · SUBAGENT`.
  - Supports text selection and cross-platform copy (`Ctrl+C`/`Cmd+C`/`Ctrl+Shift+C`/right-click) in both single-pane and split views, plus synchronized Stage preview mounting in split mode.
- **Open `grein.span/v1` NDJSON Trace Schema & Export (`grein-core`, `grein-tui`):**
  - Added the versioned `ExecutionSpan` data model (`schema_version = "grein.span/v1"`) with strict read/write schema validation, cyclic-safe `topological_order_spans` parent-before-child ordering, and lossless NDJSON round-trip encoding/decoding.
  - Added `/:trace export [path]` (`DEFAULT_MAX_TRACE_TURNS = 50`, `DEFAULT_MAX_TRACE_SPANS_PER_THREAD = 5_000`) with case-insensitive `export`, quoted path handling, `~/...` expansion, symlink-target guards, and non-destructive directory creation.
- **SQLite Execution Span Persistence, Live Collector & JSON-RPC (`grein-core`, `grein-cli`):**
  - Added the SQLite `execution_spans` table (schema v9) with cascading thread cleanup, whole-trace oldest-first turn/span pruning (preserving parent ancestors), and `delete_execution_spans_by_parent` cleanup on subagent replacement transcripts (`replace: true`).
  - Added `SpanCollectorHost` & `ThreadSpanTracker` streaming `EngineStreamEvent::ExecutionSpanUpdated` deltas across tools, thoughts, permissions (restoring parent turns on denial without leaving stuck `WaitingPermission` state), subagents (preserving terminal state against late observer events), cancellations, and session resets.
  - Added daemon JSON-RPC method `session.execution_spans` (plus alias `execution_spans`) with backward-compatible empty-list fallback on older daemons.

## [0.16.0] - 2026-12-19

### Added
- **Explicit Daemon Turn Queue, Multi-Instance Prompt Sync, Recall & Steer (`grein-core`, `grein-cli`, `grein-tui`):**
  - Persisted queued, active, and completed user prompts (`UserTurnStatus`, `QueueState`) across connected TUI instances so two screens attached to the same workspace stay synchronized on every user prompt and active queue item.
  - Added the interactive **Queued Strip** above the Composer showing queued prompts and a clickable **`[Resume]`** pill when paused, plus **`↑`** on an empty Composer (no pending attachments) to recall and edit unpicked queued turns, **`Ctrl+Enter`** to steer mid-turn or resume a paused queue, and **`/:resume-queue`** / **`/:unqueue`** commands.
- **Granular Live Execution Phases & Scoped `Ctrl+C` Cancellation (`grein-core`, `grein-cli`, `grein-tui`):**
  - Replaced generic busy indicators with structured `LiveThreadPhase` telemetry (`Connecting`, `Thinking`, `RunningTool`, `WaitingPermission`, `Cancelling`) surfaced live in transcripts and chrome headers.
  - Focused `Ctrl+C` cancellation UX clearly distinguishes copyable active selections from cancelling the focused running turn, pausing the queue on scoped cancel and rendering timed feedback + turn-cancelled markers.
- **Live Claude Subagent Transcript Streaming (`grein-cli`, `grein-tui`):**
  - Added `ClaudeSubagentObserver` alongside `SubagentWatcher` Layer-1 ring buffer & push events so `INSPECT · SUBAGENT` and split inspector panes stream Claude subagent reasoning/tool steps live as they execute.
- **Clickable Markdown Links & Native `OSC 8` Terminal Hyperlinks (`grein-tui`):**
  - Added strict scheme-allowlisted (`http`, `https`, `mailto`, `file`) Markdown `[label](url)` links and bare `http://`/`https://` autolinking across single-pane transcripts, split panes, `SubagentInspector`, and the `/btw` (`SideQuestion`) modal.
  - Implemented Two-Tier `LinkOpenerPort` + `OsLinkOpener` (macOS `open`, Linux `xdg-open`, Windows `PowerShell Start-Process` via env binding, WSL fallthrough) on plain non-drag single left-click (`Shift`/`Ctrl`/`Alt` and multi-clicks select cleanly), paired with `Osc8Backend<B>` native terminal hyperlinks gated by `TerminalCapabilities::osc8_hyperlinks` and `ScreenLinkOverlay` occlusion clipping against modals, `/btw`, autocomplete popups, and sidebar overlays.

### Fixed
- **Parent Hang, Unsolicited Stream Race & Reconnect Hardening (`grein-acp`, `grein-cli`, `grein-tui`):**
  - Added `child.wait()` process exit monitoring, bounded `cancel_turn` grace aborts, `SessionRouter::alias_session` routing across remapped ACP session IDs, scope-gate handshake safety, and `HydratedThread.status` preservation across daemon reconnects so parent threads no longer hang or detach behind subagents or out-of-order prompt sync.
- **Post-Wave 4 Quality, Line-Headroom & Docs Alignment (`grein-acp`, `grein-cli`, `grein-workspace`, `grein-tui`, `docs/`):**
  - Split near-1,000-line test/module hotspots (`profile_runtime`, `stdio/tests`, `shell/tests`, `in_process_hardening`), extended Two-Tier `arch_rules_test` Rule 6/7 guards to Wave 4 `link_opener` & `osc8_backend` boundaries, pruned dead helpers, and aligned Help modal, `README.md`, `docs/FEATURES.md`, and `docs/KEYBINDINGS.md`.

## [0.15.0] - 2026-12-17

### Added
- **Two-Tier Local LLM Skills & Commands Discovery (`grein-acp`, `grein-cli`, `grein-tui`):**
  - Added `AgentCommandDiscoveryPort` and `FsAgentCommandDiscoveryProvider` (`skills_discovery/`) with bounded, symlink-safe scanning across repo and user directories (`.agents/skills/*/SKILL.md`, `.gemini/{config/,}skills/*/SKILL.md`, `.gemini/antigravity-cli/builtin/skills/*/SKILL.md`, `.agent/workflows/*.md`, `.gemini/{antigravity/global_,}workflows/*.md`, `.claude/commands/**/*.md`, `.claude/skills/*/SKILL.md`), YAML frontmatter extraction, and provider filtering.
  - Merged local discovered skills/commands behind ACP `available_commands` (accepting both `availableCommands` and `available_commands`, plus inline `SessionInfo.available_commands`) so bare `/<command-name>` autocomplete works immediately in both the floating `/` popup and `AgentSlashProvider` ghost text, and clears/re-hydrates cleanly on provider switches and transient fetch failures while preserving Grein's strict `/:` command boundary.
- **Composer Leading Command Highlighting (`grein-tui`):**
  - Styled leading line-0 tokens in `style_composer_markdown`: `/<command-name>` (non-path) in `accent` + `BOLD`, `/:<grein-command>` in `accent_secondary` + `BOLD`, and `!<shell-command>` in `warning` + `BOLD`, leaving Unix paths (`/home/...`) unstyled and preserving 1:1 byte/cursor/wrap stop invariance.
- **Mouse Selection & Cross-Platform Copy in `/btw` (`SideQuestion`) Modal (`grein-tui`):**
  - Added `SideQuestionModalHitMap` and `SelectionPane::SideQuestion` supporting drag selection, double-click word, triple-click line, right-click copy, and mid-drag copy inside the `/btw` (`/ask`) answer pane.
  - Wired `Cmd+C`, `Ctrl+Shift+C`, `Ctrl+Y`, and `Alt+C` to copy an active selection (or fall back to copying the latest answer), made `Ctrl+C` and `Esc` clear an active selection before closing the modal, and updated OS-aware modal footer hints.

### Changed
- **Decoupled Footer Active Subagent Count From Per-Pane Strip (`grein-core`, `grein-tui`):**
  - Added `ChromeVisibilityPrefs::show_footer_subagents` (default `true` — automatically active for existing `grein.db` profiles) for the global footer and split-pane border badge while keeping `show_subagents` (`Settings` → `Subagent strip`, default `false`) strictly for the per-pane bottom strip.
  - Updated the global footer badge to count only active (`Running`) subagents (`"1 active subagent"`, `"N active subagents"`, or `"0 subagents"` when `hide_zero_subagents` is off).
- **Scoped `←`/`→` Arrow Keys in `Themes | Colors | Settings` Modal (`grein-tui`):**
  - `←`/`→` no longer switch tabs in the `Themes | Colors | Settings` modal (use `Tab`/`Shift+Tab` or `h`/`l` for tabs; `←`/`→` remain scoped to adjusting values in `Colors` and `Settings`).

## [0.14.2] - 2026-12-16

### Added
- **Contextual Sidebar Width Percentage Steppers in `Settings` (`grein-tui`):**
  - Added contextual width steppers directly beneath `Sidebar width mode` in `/:settings` → `Settings`: `Fixed width` (`◀ 25% ▶` / `cols`) when `Fixed` is active, and `Dynamic min width` + `Dynamic max width` (`◀ 18% ▶` / `◀ 32% ▶`) when `Dynamic` is active.
  - Supports `←`/`→` (`-`/`+`) for `±1%`, `Shift+←`/`Shift+→` for `±5%`, `Enter`/`Space` for `+5%` wrap cycling, and `r`/`Backspace`/`Delete` to reset to defaults with live layout & PTY resize and immediate persistence (`ui.sidebar_*`).
- **`Cappuccino Dark` and `Mocha Dark` Theme Presets (`grein-tui`):**
  - Added two warm espresso and bittersweet dark-chocolate themes (`Cappuccino Dark` and `Mocha Dark`, bringing built-in presets to 18) with full `FromStr` aliases (`cappuccino-dark`/`cappuccino`, `mocha-dark`/`mocca`, while keeping `"mocha"` mapped to `Catppuccin Mocha`), WCAG AA `>= 4.5:1` contrast, unboxed `inline_code`, and 256-color fallback parity.

### Fixed
- **Invariant Dynamic Sidebar Width During Subagent Activity (`grein-tui`):**
  - Excluded virtual `TreeNode::Subagent` and `TreeNode::SubagentGroup` rows from `max_grein_sidebar_row_width` in `SidebarMode::Dynamic` so subagent spawns, role/model updates, and live activity transitions no longer cause the sidebar and transcript panes to jump horizontally (long subagent rows truncate cleanly with `…` inside the parent-driven width).

## [0.14.1] - 2026-12-16

### Fixed
- **macOS Ghostty Nordic `Option` Symbols & CSI-u Associated Text (`grein-cli`, `grein-tui`):**
  - Removed `macos-option-as-alt = true` from `grein terminal setup ghostty`'s `grein.conf` snippet (and updated `grein doctor` guidance) so native macOS Option key composition works out of the box for Nordic/international layouts (`@ $ | [ ] { } \ ~`), while keeping `shift+{up,down,left,right}=unbind`.
  - Parsed Kitty CSI-u optional 3rd `;associated_text` field (`decode_kitty_u_key`) so composed characters (`CSI 50;3;64u` → `'@'`, etc.) emit their resolved glyph without spuriously retaining `ALT`, while preserving real `Alt+key` shortcuts when text matches the base key.
  - Updated `is_altgr_char`, `SideQuestion` modal input routing, and `vt_input` non-ASCII handling so Option-composed punctuation and Unicode symbols insert reliably in Composer, inline modals, and embedded shells without breaking ASCII readline `Meta` shortcuts (`Alt+b/f/d/.`).
- **Fast Mid-Drag Copy While Mouse Button Held (`grein-tui`):**
  - Allowed `Cmd+C`, `Ctrl+Shift+C`, and non-terminal `Ctrl+C` to copy active non-empty drag selections (`!dragging || drag_moved || anchor != focus`) before releasing the mouse button (`MouseButton::Left`).
  - Added `suppress_drag_until_up` state guard (clearing on `Up(Left)` or self-healing on next `Down(Left)`) so trailing drag/release events never leak stray escape sequences to mouse-reporting PTY apps, steal split-pane focus, or start unintended selections.
- **macOS Release CI Runner Contention (`ci`, `grein-cli`):**
  - Consolidated both `aarch64-apple-darwin` and cross-compiled `x86_64-apple-darwin` builds onto a single `macos-latest` runner in `.github/workflows/release.yml` (enforced in `formula_test.rs`) so GitHub Actions macOS ARM64 runner queue capacity limits no longer block releases or `rira/homebrew-tap` updates.

## [0.14.0] - 2026-12-15

### Added
- **Subagent Tree in `ᛇ Grein` (`grein-core`, `grein-cli`, `grein-tui`):**
  - Added virtual `TreeNode::Subagent` and `TreeNode::SubagentGroup` rows directly under their parent agent threads using non-emoji `◈` (`U+25C8`) and `✗` (`U+2717`) glyphs, preserving SQLite persistence cleanliness, depth-0 `1..9` numbering, and safe read-only guards on mutating keys (`d`/`r`/`f`/`a`/`s`/`p` and palette commands).
  - Attention-driven visibility: pinned, active/focused, or inspected-subagent parent threads show all `Running` subagents plus up to `8` recent `Completed`/`Failed` subagents inline (`▸ ◈ +N older` overflow), while background parent threads display active subagents inline and fold completed/failed workers under `▸ ◈ N completed` (`Space`/`l`/`→`/`Enter` toggle; `h`/`←` jump to parent).
- **Read-Only Live Subagent Inspector & Backend RPCs (`grein-core`, `grein-cli`, `grein-tui`):**
  - Replaced `2.5s` completed-subagent eviction with bounded per-thread retention (`50` recent) plus startup/reconnect hydration via `session.list_subagents`.
  - Added on-demand `session.subagent_transcript(thread_id, subagent_id)` RPC parsing child `transcript.jsonl` off-thread via `spawn_blocking` (with graceful structured status-card fallback `has_rich_log: false` for providers without local brain logs).
  - Rendered scrollable `READ-ONLY` inspector (`render/subagent_pane.rs`) auto-tailing live updates and integrating seamlessly with 3-pin layout (mounting `Stage` in `1/4` when inspected and de-mounting on `Esc` or refocusing a pinned pane).
- **Reliability Guards (1–5):**
  - Stable `(parent_thread_id, subagent_id)` selection restoration without collapsing the inspected subagent; sticky-bottom `auto_follow` scrolling (`End`/`G`/scroll-up pause); automatic session reset cleanup on `/:clear`, `/:resume`, and provider switch; stale `Running` reconciliation on parent idle/cancel; and bounded tail transcript reads (`<= 256 KiB`, `<= 200` entries, capped previews).

### Changed
- **Default Per-Pane Bottom `Subagents` Strip:** Defaulted `chrome_visibility.show_subagents` to `false` now that subagents live in `ᛇ Grein` (preserving the `Settings` toggle and status-bar subagent count).

## [0.13.11] - 2026-12-15

### Fixed & Improved
- **Dynamic 3-Pin Stage De-Mount (`Option A`) (`grein-tui`):**
  - When 3 panes are pinned (`SplitLayout::FourGrid`) and focus is on any pinned pane (with no unpinned sidebar preview or `⎇ Diff` preview active), `Stage` automatically de-mounts and the pinned pane sharing `Stage`'s column expands to `1/2` while the opposite-column pair keep `1/4` + `1/4` (preserving spatial columns without pane shuffling).
  - Focusing or previewing an unpinned thread remounts `Stage` into its `1/4` quadrant (`2×2`), and returning focus to any pinned pane de-mounts `Stage` again while synchronizing split navigation (`Ctrl+Shift+Arrows` / `w`) and shell PTY sizes.
- **Unboxed Inline `` `code` `` Across All 16 Themes (`grein-tui`):**
  - Set default `inline_code_bg` to `Color::Reset` across all 16 presets (preserving explicit user overrides via `/:colors`) and aligned `inline_code` across all 15 RGB themes to each theme's `accent_secondary` family (matching `Ansi`'s `Color::Magenta`) with WCAG AA `>= 4.5:1` contrast against both `bg` and `panel_bg`.
- **Glyph Polish & Ghostty Font Diagnostic (`grein-tui`):**
  - Added the missing space after `⎇` on agent pane top borders (`" · ⎇ {branch}"`), replaced emoji-property `✖` (`U+2716`) with strictly non-emoji 1-cell `✗` (`U+2717`) everywhere, and added a Ghostty `grein doctor` hint recommending `* Nerd Font Mono` / `Symbols Nerd Font Mono` and/or `adjust-icon-height`.

## [0.13.10] - 2026-12-13

### Added
- **Zero-Token Provider Quota (`ProviderQuotaPort` & `AgyCliQuotaProvider`) (`grein-core`, `grein-cli`, `grein-tui`):**
  - Added `ProviderQuotaPort` + Tier 2 `AgyCliQuotaProvider` (`agy usage --json` with 10s timeout) and `session.provider_quota` JSON-RPC endpoint (non-blocking during active agent turns).
  - Updated `/:usage` to display both session context usage and live Weekly / 5-hour quota percentages and reset times in the status notice and transcript.
  - Added a narrow `agy`-only shim for exact bare `/usage` (when `usage` is not advertised by ACP), returning the zero-token quota report locally instead of burning LLM tokens by sending `"/usage"` as a prompt.

### Changed
- **Strict `/:` vs `/` Command Boundary (`grein-tui`):**
  - Moved the remaining 6 bare-slash shortcuts (`clear`, `resume`, `conversation`, `conversations`, `btw`, `ask`) strictly to `/:` (`/:clear`, `/:resume`, `/:conversation`, `/:btw`, `/:ask`), aligning every Grein command under `/:` and forwarding all bare `/` commands straight to the active ACP provider without popup hijacks or completion shadowing.

## [0.13.9] - 2026-12-12

### Added
- **Theme-Derived 8-Role `SyntaxPalette` & 150+ Language Coverage (`grein-tui`):**
  - Expanded `SyntaxPalette` (`function`, `operator`, plus existing `keyword`, `type_name`, `string`, `number`, `comment`, `attribute`, and diff roles) derived directly from the active `ThemePalette` (`heading` for functions, `muted` for symbolic operators, and non-colliding WCAG `>= 4.5:1` candidate selection for `attribute`) with zero changes to saved theme configs or Settings.
  - Pre-compiled TextMate scopes (`OnceLock<SyntaxScopes>`), added fence info-string normalization (handling modifiers/filenames like `rust,no_run`, `ts:src/app.ts`, `python{hl=1}`, `.rs`), expanded `two-face` alias lookup across 150+ grammars (`java`, `kotlin`, `ruby`, `html`, `css`, `dockerfile`, `hcl`/`terraform`, `zig`, `swift`, `csharp`, `php`, `lua`, `svelte`, `vue`, `fish`, etc.), and added a bounded per-block LRU cache (128 entries, <= 32 KiB blocks).
- **Per-Language Highlighting Across Markdown & Live Composer Fences (`grein-tui`):**
  - Removed the 12-language `Lang::Plain` gate in Markdown fenced code blocks (`render_fenced_block`) and live Composer Markdown (`style_composer_markdown`) so every supported `two-face` language renders full multi-line syntax highlighting matching the active theme, including list-nested/indented blocks and unclosed streaming fences.

## [0.13.8] - 2026-12-12

### Added
- **Read-Only `SideQuestion` Overlay Modal (`/btw` & `/ask`) (`grein-acp`, `grein-core`, `grein-cli`, `grein-tui`):**
  - Added `SideQuestion` overlay modal for fast ephemeral side queries without blocking an active turn or mutating SQLite/DAG thread transcripts.
  - `/btw` inherits the active thread's context (preferring ACP `session/fork` when advertised via `sessionCapabilities.fork`, falling back to `ContextCompiler::compile_thread_context` on an ephemeral session with `mcp_servers: &[]`).
  - `/ask` opens a fresh context-free ephemeral ACP session in the active thread's working directory with `mcp_servers: &[]`, auto-denies any `PermissionRequested` events, supports multi-turn follow-ups in the same ephemeral session, copies answers, and runs `cancel_session` + `close_session` on `Esc`/dismiss.
- **Per-Pane Split Subagent Rendering & Tight-Height Badges (`grein-tui`):**
  - Rendered subagent strips inside every visible split Agent slot (even while focus is on `MANAGE`, a Group overview, a Terminal, or another Agent pane) with compact footer badges when pane height is tight and `visible_split_subagent_count` status aggregation.

### Fixed
- **Split Layout Sync, Focus Synchronization & Concurrent Subagent Isolation (`grein-cli`, `grein-tui`):**
  - Synced outer split geometry (`subagent_rows = 0`), PTY resize rows, and mouse hit-testing with per-pane subagent strips, fixed Stage-preview vs focused-slot routing, and fixed `current_transcript_inner_width` in split mode.
  - Synchronized `split.focused_pane` with `active_thread_id` only after thread activation succeeds (`align_focus_with_active`, Tree exit resync, and clean unpinning without Stage).
  - Enforced strict parent/child transcript correlation in `SubagentWatcher` so concurrent threads never cross-contaminate subagent state, prevented premature finalization of concurrent/cancelled sibling subagents, cleaned up active subagents on stream error/close, and scoped background turn failures to `ThreadError { thread_id, message }`.
- **Slash-Command Popup & ACP Command Metadata Fixes (`grein-acp`, `grein-cli`, `grein-tui`):**
  - Fixed slash popup `Enter` hijack on unrecognized `/<cmd>` inputs so plain `/...` prompts forward cleanly instead of rewriting to unrelated `/:<grein>` or substring matches.
  - Parsed and surfaced ACP `AvailableCommand.input.hint` (`arg_hint`), retried `agent_options` / `available_commands` queries after busy turns, extracted `<local-command-stdout>`/`<local-command-stderr>` from live `UserMessageChunk`, and surfaced a notice when a forwarded slash command completes an empty turn.

## [0.13.7] - 2026-12-11

### Added
- **Non-Stealing Deferred Permissions, Grace Window & Destructive Action Confirmations (`grein-tui`):**
  - Added a 400ms permission-prompt input grace window preventing accidental approval/denial from in-flight typing, remapped `Esc` to defer permission prompts instead of denying (`/:permissions` or thread switch resurfaces deferred requests), suppressed modal stealing for background threads (`UnreadBadge::Attention` + `StatusNoticeKind::Warning`) and active non-empty Composer drafts, added thread/profile/branch context headers, and humanized option kind labels (`Deny once`, `Deny always`, `Allow in thread`).
  - Added impact-summarizing confirmation modals (`PendingThreadDelete` / `PendingActionConfirm`) across `/:delete` / `/:close` (showing descendant reparent/delete counts), `/clear` (when transcript/blocks are non-empty, showing turn/block counts), `:prune` (showing tracked and dirty worktree counts), dirty worktree deletion, and non-daemon quit with live agents or shells (preserving instant detach on daemon-attached sessions).
- **Split-View 256-Color PTY Adaptation & Reconnect State Preservation (`grein-tui`):**
  - Wired runtime `truecolor` detection through `render_split_workspace` -> `render_terminal_pane_opts_with_color_support` so split-view `ThemePreset::Ansi` and 256-color terminals emit zero `Color::Rgb` cells in PTY interiors.
  - Preserved active thread Composer drafts, image attachments, pane focus, sidebar view, split layout, pinned slots, and Active Stage across daemon reconnect while pruning deleted threads and clearing stale state for removed threads.

### Changed
- **WCAG AA Palette Tuning & Semantic Color Hierarchy (`grein-tui`):**
  - Tuned all 15 RGB theme presets (both truecolor and xterm-256 adaptations) to meet WCAG AA (>= 4.5:1) contrast across surfaces and selection highlights, switched `ThemePreset::Ansi` `inline_code` to `Color::Magenta` for light- and dark-terminal legibility, and reserved `theme.warning` strictly for caution/warning indicators (moving `mode` telemetry to `theme.accent_secondary`, focused pane titles to `theme.text` + `BOLD`, active search highlights to `theme.accent`, and `[stderr]` to `theme.error`).
- **Syntax, Search, `DiffCard`, PTY Interior & `panel_bg` Decoupling (`grein-tui`):**
  - Routed code syntax highlighting (`SyntaxPalette::from_theme`), transcript search match highlights (`highlight_lines_with_matches_themed`), `DiffCard`, `TreeNavigator`, and plain code fences through the active `ThemePalette`, themed default PTY cells, and decoupled `panel_bg == Color::Reset` text rendering via `theme_text_fg` so transparent terminal backgrounds preserve native foreground colors.
- **Transactional Settings -> Colors Editing (`grein-tui`):**
  - Switched `SettingsModalTab::Colors` to transactional draft/commit semantics (`Left`/`Right` or `Space` cycles swatches, `e` opens hex color input, `Enter` commits draft or saves and closes modal, `Esc` reverts uncommitted edits) with explicit modal hit-map support.

## [0.13.6] - 2026-12-11

### Added
- **Shell-Only Prompt History & Agent-Repo-Scoped `@` Fuzzy File Picker (`grein-cli`, `grein-tui`):**
  - Gated `PromptHistoryProvider` strictly to interactive `WRITE · SHELL` and inline `!cmd` prompts so normal agent prose uses `EnglishDictionaryProvider`, transcript symbols, and `@` files instead of repeating old prompts.
  - Scoped `ThreadService::list_workspace_files` via `GitRepository::discover` to the active agent's containing git repository or linked worktree root, refreshed `autocomplete_workspace_files` dynamically on thread/worktree/metadata switches, and added fuzzy `@` file matching across full repo-relative paths inserting `@repo/relative/path`.
- **Auto-Generated OS-Aware Help & `:keybinds` (`grein-tui`):** Generated Help keybindings dynamically from `Keymap`/`BindableAction` with OS-aware `Opt+`/`Cmd+`/`Alt+` labels, aligned `help_max_scroll` to wrapped line geometry, and updated `:keybinds` (`/:keybinds [query]`) to open Help filtered to keybindings (keeping `:keybinds custom` status summary).

### Changed
- **Modal, Launch Menu & `SingleLineInput` Consistency (`grein-tui`):**
  - Added unified mouse wheel scroll, item click-to-select/activate, and outside-click dismiss across all list modals (`Palette`, `ProfilePicker`, `AgentPicker`, `ConfigPicker`, `SessionPicker`, `QuickSwitcher`, `PinSlotPicker`, `Settings`, `Help`) and `--menu` (`launch_menu`), plus uniform `Ctrl+N`/`Ctrl+P` and `PgUp`/`PgDn` navigation (including `/:wt` autocomplete).
  - Normalized Help filter, Settings color input, Worktree filter, Transcript search, and Rename prompt onto `SingleLineInput` with mid-buffer cursor movement and editing (`Left`/`Right`/`Home`/`End`/`Ctrl+A`/`E`/`W`/`U`/`K`), restored prior pane focus after `:rename`, removed `SessionPicker` `Ctrl+A` scope hijack (`Tab` toggles), stopped empty `Palette` `Backspace` and inactive `Help` `Enter` from closing modals, and harmonized `MANAGE` Grein vs Worktrees keys.
- **Split Workspace, Shell & Completion Ergonomics (`grein-tui`):**
  - Rendered `Stage` and `📌 #1`..`📌 #3` badges on split headers and `PinSlotPicker` cards, preserved bottom scroll anchor across Composer focus swaps and split resizes, and rendered the subagent strip in split mode for the focused pane.
  - Moved inline completion chords off Emacs/terminal conflicts (`Tab` accept, `Ctrl+N`/`Ctrl+P` cycle, `Esc` dismiss — freeing `Ctrl+E`, `Ctrl+Y`, and `Shift+Tab`), added `/:<cmd>` guidance for single `/<known_command>`, added `! shell` Composer indicator and dynamic-keymap empty Composer/transcript onboarding hints, enabled Group Overview preview scrolling / `[Enter]` hints / Group zoom (`z`), forwarded live shell `Ctrl+C` directly to `SIGINT` (`Ctrl+Shift+C` copies selection), and added exited-shell scrolling + footer guidance.
- **256-Color Perceptual Palette Adaptation & Chrome Polish (`grein-tui`):**
  - Upgraded `rgb_to_xterm256` to perceptual redmean color distance with collision nudging ensuring distinct `selection_bg`, `status_bar_bg`, `panel_bg`, `text`, `muted`, and `inline_code` indices across all 16 presets and adapted Settings/ThemePicker swatches.
  - Replaced error string-sniffing with typed `StatusNotice` metadata, preserved `mouse:off` warning on narrow terminals, updated selection copy hints (`Cmd+C` / `Right-click`), implemented priority telemetry and safe Unicode badge truncation, and scoped `SidebarMode::Dynamic` width strictly to the active sidebar view (`Grein` vs `Worktrees`).

## [0.13.5] - 2026-12-11

### Security
- **ACP Policy Gate & Container Isolation Hardening (`grein-acp`, `grein-workspace`):**
  - Closed unquoted escaped-quote pipe-splitting bypass (`PipeQuoteState::step_is_unquoted`), `env -S` split-string payload skip, brace/negation/redirection & shell-wrapper (`command`, `exec`, `nohup`, `nice`, `time`, `timeout`, `stdbuf`, `eval`, `-c`) bypasses in `deny_commands`, unsafe `git log --output/--ext-diff/--textconv` auto-allow, and flagged-subcommand (`git -C ...`) approval key collapse.
  - Replaced Podman `extra_args` denylist with a strict flag/arity allowlist rejecting `-`-prefixed values and escalation flags, moved container env secrets out of CLI `argv`, and avoided false fail-closed denies on apostrophes in non-command prose tool titles.
- **Daemon, Runtime Directories & Terminal Setup Safety (`grein-core`, `grein-cli`):**
  - Eliminated `/tmp` symlink TOCTOU races with `O_NOFOLLOW | O_DIRECTORY` + `fstat`/`fchmod` in `ensure_private_dir`, uid-tagged Unix runtime fallback directories, `O_NOFOLLOW` PID/lock opens, private `0o700` staging for Unix socket binding, spawn lock acquisition on direct start, process-identity checks before `SIGTERM` in `stop_daemon`, and socket `(dev, ino)` verification before unlink.
  - Prevented WezTerm `--apply` Lua syntax corruption on table/builder/commented `return` configs, backed up live `cfprefsd` bytes instead of stale disk plists in Apple Terminal `--apply`, preserved post-apply user edits on surgical `--revert` + symlink targets on atomic writes, and prevented Podman rollback from deleting live sibling pods while passing `/workspace` as containerized ACP session cwd.

### Fixed
- **Storage, Worktree, Shadow Copy & PTY Lifecycle (`grein-core`, `grein-workspace`, `grein-cli`):**
  - Fixed infinite recursive CTE loop on cyclic `parent_thread_id` rows (`UNION`), SQLite `busy_timeout = 5000` ordering before `WAL`, `IMMEDIATE` write transactions, missing schema indexes, O(N) migration sort, strict read-only snapshots paired with writable in-memory sandbox clones, and removed fallback out of `--sandbox` prefs.
  - Fixed orphaned grandchild cleanup on `InteractivePtySession::drop`, scrollback reset before write success, macOS `lsof` global lock stall, `AutoPruneClean` deleting unmerged branches, `git worktree add -B` branch clobbering, `merge_to_primary` misclassifying non-conflict errors, atomic shadow copy staging + `NotFound`-only primary deletion + Linux `FICLONE` CoW copies, `LC_ALL=C` git output parsing, bounded socket/pipe reads, lock-free bounded `SubagentWatcher`, idle event-forwarder/PTY shutdown leaks, and turn/DAG listener synchronization races.
- **ACP Protocol, TUI Stability & Markdown (`grein-acp`, `grein-tui`):**
  - Added JSON-RPC `-32601` replies to unknown server-initiated requests, fixed `load_session` replay races & `StdioProcessRunner` task/child cleanup, replaced vacuous `read_lossy_line` test duplicate, and tightened TOML policy validation.
  - Eliminated 100% CPU busy-spin on stdin EOF/`POLLHUP`, added target/generation gating on async clipboard pastes, synced active thread/focus on split pin/unpin, cleared stale modals/permissions/theme previews on reconnect & `ThreadDeleted`, restored full terminal disable sequences without short-circuiting, handled standalone `Alt+[`, fixed tight Markdown list/sentinel/table pipe/`usize` scroll/search-cache/status-cursor bugs, and switched width/wrapping to Unicode display widths & grapheme clusters.

### Changed
- **Cross-Crate Structural Refactoring:** Segregated outbound storage/preference/engine/driver traits, extracted unified subprocess & VT100 tracker helpers, decomposed `App` sub-stores + `ModalHost` + render layout outputs, split `EngineRuntime` into per-port services + `TurnPhase` listener state machine, eliminated `engine` -> `bootstrap` dependency inversion, and closed `arch_rules_test` gaps.

## [0.13.4] - 2026-12-10

### Changed
- **Default Split-Pane Directional Focus (`Ctrl+Shift+Arrows`, `grein-tui`, `grein-cli`):**
  - Switched `FocusPaneLeft/Right/Up/Down` defaults from `Alt+Shift+Arrows` to single-chord `Ctrl+Shift+↑/↓/←/→` across [keymap/mod.rs](crates/grein-tui/src/keymap/mod.rs), `render/help_modal.rs`, and `grein terminal setup apple-terminal` (`^$F700`–`^$F703` → `\x1b[1;6A/B/D/C`), keeping `:bind focus_pane_* alt+shift+*` available for Kitty/WezTerm users.
  - Added automatic cleanup (`LEGACY_ALT_SHIFT_BINDINGS`) removing Grein-installed `~$F700`–`~$F703` (`\x1b[1;4A/B/D/C`) entries during `--apply` and surgical `--revert` without touching custom user bindings.
- **Recommended Terminals Guide (`README.md`, `docs/KEYBINDINGS.md`):** Added a **Recommended Terminals** capability matrix covering Ghostty, Kitty, Alacritty, WezTerm, iTerm2, `tmux`/`Zellij`, and Apple `Terminal.app` caveats & workarounds.

## [0.13.3] - 2026-12-10

### Added
- **Universal `Ctrl+G m` Mouse Toggle & Status Indicator (`grein-tui`):**
  - Added `Ctrl+G m` (`m` in both `MANAGE · GREIN` and `MANAGE · WORKTREES`) for one-chord runtime toggling between pane-aware mouse mode and native terminal selection (`Cmd+C`).
  - Added a subtle `mouse:off` badge to the bottom status bar whenever mouse capture is disabled, and pre-read `ui.mouse_capture` before `TerminalSessionHost::new` to eliminate startup enable/disable bounces.
- **macOS Terminal Compatibility & `Terminal.app` Caveats (`README.md`, `docs/KEYBINDINGS.md`):** Documented CSI-u-capable macOS terminal recommendations (`Ghostty`, `iTerm2`, `WezTerm`, `Kitty`, `Alacritty`) alongside Apple `Terminal.app` caveats and built-in workarounds (`Ctrl+C`, `Fn+drag` → `Cmd+C`, `Ctrl+G m`, `Ctrl+G o`).
- **Help & Borderless Copy-Zoom Polish (`render/panes.rs`, `render/help_modal.rs`):** Stripped side borders in `render_worktree_diff_pane` when `sidebar_hidden` is true (matching Transcript & Terminal copy-zoom) and added `m` (`mouse`) to `MANAGE` Help hints (`help_max_scroll == 0` at `110×30`).

### Changed
- **Neutral Crisp Inline Code Chips (`theme/presets.rs`, `markdown/inline.rs`):** Replaced cool-blue inline `` `code` `` highlights across all 16 built-in themes with neutral crisp white/silver chips (`#e2e8ff` on `#292e42` in Tokyo Night; `Color::White` on `Color::Reset` in `Ansi`) and added permanent contrast, low-chroma, and heading/accent/warning distinctness invariants.

### Fixed
- **Split-Screen Pin Slot Shifting (`split.rs`, `app/split_ops.rs`, `render/pin_modal.rs`):**
  - Fixed `PinSlotPickerModal::for_split` ignoring `split.stage_slot`: when `#1` is pinned on the Right half (`stage_slot == 0`), picking `1+2 · Top-Right` now keeps `STG` on the Left, places `NEW` at Top-Right, and shifts `#1` down to Bottom-Right instead of teleporting `STG` and `#1`.
  - Added missing `2+1 · Top-Left` option when `#1` is pinned on the Left, fixed `2 → 3` (`FourGrid`) row-major slot preservation (`existing_pin_order`), preserved Stage's half during `3 → 2` unpin collapse from `2+1`, and fixed `style_ascii_preview_line` to highlight `STG` even when positioned left of `NEW`.
- **Cross-Terminal Paste (`Cmd+V` / `Event::Paste` / `SUPER+V`) Hardening (`grein-tui`):**
  - Enabled paste across `QuickSwitcherModal` and active `Help` filter (`Event::Paste`, `SUPER+V`, `Ctrl+V`/`Alt+V`).
  - Enabled `SUPER+V` paste in live `WRITE · SHELL` (`FocusedPane::Terminal`), skipped empty `Event::Paste("")` PTY writes, and loop-stripped nested `\x1b[201~` end markers in `vt_input::encode_paste`.
  - Split `sanitize_color_paste` on `['\r', '\n']` for macOS `Terminal.app` bare-`\r` multiline pastes, refactored `handle_paste_event` to dispatch strictly by `top_modal()`, guarded `!active_is_group()`, and cleared stale `status_notice` on Composer text paste.
  - Stopped Finder non-image `Ctrl+V` `file-url` copies from falling back to `public.tiff` / `NSImage` file icons in `MacOsOsascriptBackend`, added `heic`/`heif` extension recognition, and kept oversized (`> 16 MiB`) bracketed pastes draining safely inside `State::BracketedPaste` on valid UTF-8 boundaries.

## [0.13.2] - 2026-12-09

### Added
- **macOS Terminal.app & Legacy Keymap Parity (`grein-tui`, `grein-cli`):**
  - Added multi-chord defaults for Command Palette (`Ctrl+Shift+P / Alt+P`) and Fuzzy Quick-Switcher (`Ctrl+Shift+O / Alt+O`), plus universal `Ctrl+G o` (`o` in both `MANAGE · GREIN` and `MANAGE · WORKTREES`) so switching works without CSI-u.
  - Added `Tab` split-pane pinning alongside `Alt+Enter` and `Ctrl+U`/`Ctrl+D` (`pos == 0` / empty-query page jumps) + `Ctrl+E` cursor fallbacks across `QuickSwitcherModal` and `SessionPickerModal`.
  - Configured `~$F700`–`~$F703` (`Alt+Shift+Arrows` -> `\x1b[1;4A/B/D/C`) in `grein terminal setup apple-terminal`.
  - Added an extensible 4-layer `TerminalWireProfile` parity test suite (`terminal_keybind_parity_test.rs` & `terminal_setup_decoder_contract_test.rs`) verifying raw wire-byte decoding, capability reachability across 11 terminal profiles, mode/modal shadowing, and `grein terminal setup` <-> TUI decoder contracts.
- **Runtime Mouse Capture Toggle & Active-Selection Copy Hint (`grein-core`, `grein-tui`):**
  - Added live `:mouse` (`[on|off]`) command and persisted `Mouse capture` setting (`ui.mouse_capture`, default `true`) in `:settings` to switch seamlessly between pane-aware SGR mouse mode and native terminal selection (`Cmd+C`).
  - Added explicit active-selection status-bar guidance (`Selection active · Ctrl+C copy · Esc clear` on macOS, `Ctrl+Shift+C / Ctrl+C copy` on Standard) while keeping clipboard-safe `copy_on_select` off by default.
  - Added `Shift+Click/Drag` alongside `Alt+Click/Drag` to bypass child PTY mouse forwarding.

### Changed
- **Cool Blue/Ice Inline Code Chips (`theme`, `markdown`, `render/composer.rs`):**
  - Added `inline_code_bg` (`THEME_COLOR_FIELDS` / Settings → Colors + `render_cache.rs` fingerprint) and replaced warm peach/amber `` `code` `` highlights across all 16 built-in themes with cool blue/ice chips (`#89ddff` on `#24283b` in Tokyo Night), while keeping untagged fenced code blocks foreground-only.
- **Help Modal Polish (`render/help_modal.rs`):** Split Palette and Quick-Switcher rows (`help_max_scroll == 0` at `110×30`), displayed split-focus keys dynamically from the active keymap, and updated copy/mouse hints for macOS Terminal.app accuracy.

### Fixed
- **CSI-u / `modifyOtherKeys` Shifted Uppercase Inference (`terminal_decoder/parser.rs`):** Preserved `KeyModifiers::SHIFT` when terminals emit uppercase ASCII codepoints with `CONTROL` (e.g. `\x1b[79;5u`, `\x1b[27;5;79~`) without CapsLock, preventing silent collapse to `Ctrl+O`/`Ctrl+P`.
- **Non-US macOS Keyboard Safety (`grein-cli` `apple_terminal.rs`):** Stopped unconditionally forcing `useOptionAsMetaKey = true` during `apple-terminal` setup so Nordic/European Option-composed characters (`@ [ ] { } \ | ~`) remain intact.
- **Deferred Terminal Focus & OSC 52 Capability Gating (`grein-tui`):** Deferred single-pane Terminal focus on mouse press until non-drag release (`!drag_moved`) and gated `Osc52Backend` writes on `capabilities.osc52_clipboard` so Apple Terminal stops emitting false `"via osc52"` copy notices.

## [0.13.1] - 2026-12-08

### Added
- **Per-Pane Bottom-Border Telemetry (`render/pane_telemetry.rs`, `grein-tui`):**
  - Moved per-pane telemetry onto the focused Agent `Composer` bottom border (`title_bottom`), unfocused/preview Agent `Transcript` bottom borders, and `>_` Shell pane bottom borders across single-pane and split-screen modes with zero extra rows (`format_agent_footer_line`, `format_shell_footer_line`).
  - Added width-tiered progressive segment dropping (`effort` -> git branch / `provider` -> `mode` / `model` -> `live_status` / `ctx`) so narrow split panes never clip mid-token, while honoring all `ChromeVisibilityPrefs` toggles.
- **Directional Split Focus Navigation (`Alt+Shift+Arrows`, `grein-tui`):**
  - Added `SplitDirection` geometric split-pane navigation via `Alt+Shift+↑/↓/←/→` alongside `w` / `Ctrl+G w` focus cycling (`focus_next_pane` / `focus_prev_pane`) and updated the `?` Help modal (`render/help_modal.rs`, still fitting `110×30` with `help_max_scroll == 0`).
- **Explicit Selection Copy & Deferred Split Focus (`grein-tui`):**
  - Added explicit keyboard/context copy (`App::copy_active_selection` via `Ctrl+Shift+C`, `Cmd+C`, `Ctrl+C` when a selection is active, or right-click) and deferred split-pane focus switches during mouse drag/selection so multi-pane selections never jump focus mid-drag.
- **Global Fuzzy Quick-Switcher (`Ctrl+Shift+O`, `:switch` / `:go`, `grein-tui`):**
  - Added `QuickSwitcherModal` (`app/quick_switcher.rs`, `render/quick_switcher_modal.rs`) and `BindableAction::QuickSwitch` (default `Ctrl+Shift+O` across `WRITE · AGENT`, `WRITE · SHELL`, and `MANAGE`, keeping `Ctrl+O` card toggling intact) with `fzf`-style whitespace-split multi-token fuzzy search across titles, branches, workspaces, providers, and thread kinds, `Enter` switching (focusing pinned split slots without duplicating into Active Stage), and `Alt+Enter` split pinning/unpinning.

### Changed
- **Global-Only Bottom Status Bar (`render/chrome.rs`):** Trimmed the bottom status bar right side to strictly global chrome—split layout badges (`split 2`, `split 1+2`, `split 2+1`, `split 2×2`), `group`, and `{n} subagents`—while keeping mode pills, `SANDBOX`, profile badges, `reconnecting`, search, toasts, and compact hints on the left.

## [0.13.0] - 2026-12-07

### Added
- **Split Screen Mode & Pin Slot Picker (`grein-tui`):**
  - **Pin + Active Stage Layout Engine (`split.rs`, `render/split_panes.rs`):** Pin up to 3 Agent or `>_` Shell panes (`MAX_PINNED_PANES = 3`; `Group` folders excluded) alongside 1 live Active Stage driven by `ᛇ Grein` across five `SplitLayout` presets (`Single`, `TwoEqual` 50/50, `ThreeLeftOneRightTwo` 1+2, `ThreeLeftTwoRightOne` 2+1, and `FourGrid` 2×2), with automatic `4→3→2→1` collapse on unpin and anti-duplication (`sync_active_selection`) when selecting already-pinned threads.
  - **Visual Pin Slot Picker (`PinSlotPickerModal`, `render/pin_modal.rs`):** Interactive modal with live ASCII layout previews and `1`–`4`, arrow/`hjkl`, `Tab`/`Shift+Tab`, `Enter`, and `Esc`/`q` controls (`p` in `MANAGE · GREIN`, `:pin`, or `/:pin`), plus direct `:pin [thread] 1..4` slot assignment.
  - **Focused-Only Composer, `📌` Badges & Live Multi-PTY Streaming:** Unfocused pinned Agent panes dedicate 100% of their vertical height to their transcript while only the focused Agent pane renders the `Composer`; pinned panes display `📌 #N` headers (alongside `Stage`) and `📌` sidebar badges; all visible `>_` shell panes receive concurrent PTY snapshots and per-pane `PtyResize` updates; and `app/split_mouse.rs` routes per-pane left clicks, wheel scrolling, and clamped mouse selections.
  - **Split Focus Cycling & Commands (`app/split_ops.rs`):** Added `:pin [thread|1..4]`, `:unpin [thread|1..4]`, and `:unpin-all` (`/:pin`, `/:unpin`, `/:unpin-all`) commands, `w` / `Ctrl+G w` split focus cycling in `MANAGE · GREIN`, and bindable `focus_next_pane` / `focus_prev_pane` actions (`:bind`).

### Changed
- **`MANAGE · GREIN` `p` Shortcut Reassigned to Pin/Unpin:** Pressing `p` in `MANAGE · GREIN` now toggles pin/unpin via `PinSlotPickerModal`, while `:` (both sidebar views), `Ctrl+Shift+P` (global), and `p` in `⎇ Worktrees` open the Command Palette.

## [0.12.1] - 2026-12-07

### Changed
- **Smart Double-Click Block & Token Selection (`grein-tui`):** Double-clicking inside inline code (`` `...` ``) selects the entire inline-code span (including spaces and wrapped rows/cells), while double-clicking outside inline code across Transcript, embedded Shell, and Diff panes selects full UUIDs, paths, and git branches (`_`, `-`, `/`, `.`, `~`) while trimming sentence-trailing periods.
- **`MANAGE · GREIN` New Agent Shortcut (`n` → `a`):** Changed the `MANAGE · GREIN` agent creation shortcut from `n` to `a` (`[a]gent`), eliminating the shortcut collision with `/` transcript search next-match (`n`). (`⎇ Worktrees` continues using `n`.)
- **Sibling-by-Default Thread Spawning (`grein-tui`):** In `MANAGE · GREIN`, pressing `a` (agent) or `s` (shell) on a non-Group thread now spawns a sibling inheriting `parent_thread_id` (root threads spawn new roots; Group/Agent children spawn siblings under the same parent). Group rows still spawn children inside the Group, and `f` continues to fork child agents.
- **`@`-Triggered Repo File & Branch Autocomplete (`grein-tui`):** Workspace files and git branches in Agent Composer (`LlmPlusShell`) now suggest only when prefixed with `@` (or explicit `~`, `~/`, `./`, `../` paths), eliminating prose autocomplete distractions while preserving `TranscriptSymbolProvider` and `!cmd` shell path completion. Renamed `"Interactive zsh for ! commands"` to `"Interactive shell for ! commands"` in `Settings`.
- **Library-First ISP Refactoring Across All 5 Workspace Crates:** Replaced hand-rolled parsers, encoders, timeout/process shims, file walkers, and custom data structures with vetted permissive open-source crates kept strictly private behind narrow domain ISP ports and helpers (`docs/ARCHITECTURE.md`):
  - **`grein-core`:** Adopted `toml` behind `SettingsCodec` (preserving `= null` unset semantics), consolidated config base resolution onto `grein-core::paths`, and replaced manual `unsafe extern "C" geteuid` with `libc::geteuid`.
  - **`grein-acp`:** Adopted `toml` behind `PolicyConfigDecoder`, `shell-words` in `policy/command.rs`, and `tokio-util` (`codec`) bounded lossy NDJSON framing in `stdio/process.rs`.
  - **`grein-workspace`:** Adopted `similar` (`TextDiffer`), `ignore` (`WorkspaceFileEnumerator`), `walkdir`, `shlex` (`ShellQuoter`), `which` (`ExecutableLocator`), `wait-timeout` (`git.rs`, `container/podman.rs`, `shell.rs`), and `tempfile` (`shadow.rs`).
  - **`grein-tui`:** Adopted pure-Rust `syntect` (`default-fancy`) + `two-face` (`syntect-fancy`) (`CodeSyntaxHighlighter`), `pulldown-cmark` (`MarkdownDocumentParser` preserving `TableRowMeta`/`TableCellMeta`), `vte` (`AnsiLineRenderer`), `base64` + `wait-timeout` (`clipboard.rs`, `clipboard_image.rs`), `unicode-width` + `unicode-truncate` (`TextDisplayMetrics`, `markdown/wrap.rs`), `lru` + shared `expand_tilde_with_home` (`shell_path.rs`, `editing.rs`), std `DefaultHasher` (`render_cache.rs`), and shared `FuzzyMatcher` (`fuzzy.rs`).
  - **`grein-cli`:** Adopted `toml` (`discovery.rs`), `toml_edit` (`terminal/providers/alacritty.rs`), `base64` (`engine/types.rs`), `chrono` (`UtcClockPort`), `which`, `tempfile`, `tokio-util` / `serde_json::Deserializer` (`client.rs`, `subagent_watch/parser.rs`), and `libc` (`daemon_ctl.rs`, `daemon_spawn.rs`).

### Fixed
- **Context Window Fill Accuracy & Separate Turn Billed Spend (`grein-acp`, `grein-core`, `grein-cli`, `grein-tui`):** Made ACP `usage_update` the sole source of truth for context fill, filtered out child/subagent `UsageUpdate` frames carrying `parent_tool_use_id`, removed `totalTokens` fallback and `PromptCompleted` context overwrites (fixing inflated `2.4M/1M` readings), cleared stale `ctx` on `ContextUsage(0, 0)` (`/clear`), and surfaced cumulative turn spend separately on turn completion receipts (`· {fmt} billed`).
- **ACP-Mode-Aware `PolicyGate` Evaluation (`grein-acp`, `grein-cli`):** `DriverEvent::PermissionRequested` now honors live `ActiveAcpSession.mode` (`auto` / `bypassPermissions` / `dontAsk` / `yolo` auto-allow, `accept-edits` auto-allows write/edit tools) while keeping explicit `PolicyDecision::Deny` (`deny_tools`, `deny_commands`, scoped denies) strictly enforced first.
- **`!cmd` Shell Aliases for `bash`, `fish`, and `zsh` (`grein-workspace`):** Extended interactive non-job-control flags (`shell_command_args`) to `bash` (`-i +m -c`) and `fish` (`-i -c`) alongside `zsh`, added zero-latency `which`-based auto-interactive promotion when a non-builtin bare command word is absent from `$PATH`, and stripped bash non-TTY job-control stderr noise.

## [0.12.0] - 2026-12-06

### Added
- **Dopamine Micro-Feedback Suite (`grein-tui`, `grein-cli`, `grein-workspace`, `grein-core`):**
  - **Unread Sidebar Badges (`DopamineState`):** Background threads now surface crisp `✓` (completed) and `!` (permission required or error, checking both `unread_badges` and pending permission queues) badges in `ᛇ Grein` and clear cleanly on focus switch, permission resolution, or `FocusGained`.
  - **150 ms Copy Flash Highlight:** Mouse selection copies and `/:copy` trigger a subtle 150 ms `theme.success` selection/border highlight flash expiring cleanly on the 50 ms UI tick.
  - **Opt-In `OSC 9` / `OSC 99` Desktop Notifications (`TerminalAdapter`):** Added `TerminalAdapter::encode_notification` with escape-sequence sanitization (`Kitty` `OSC 99`, `Ghostty` / `iTerm2` / `WezTerm` `OSC 9`, and `tmux` DCS passthrough) toggled in `Settings` (`desktop_notifications`) and dispatched on unfocused TTY `TurnCompleted` (>= 10 s) or `PermissionRequested` events.
  - **Live Git Diff Stats (`+N -M`):** Gated `git diff --numstat HEAD` behind `dirty_count > 0` (`RepoGitStatus`, `ThreadMeta`, `WorktreeEntry`) with background metadata refreshes after agent turns (`PromptCompleted`) and `!cmd` runs, rendering colored `+N -M` stats in Agent headers (`format_agent_pane_title`), Worktrees sidebar rows, and `⎇ Diff` headers.
  - **Crisp `/:join` Landmark Cards (`transcript/cards.rs`):** Added `TranscriptBlock::JoinLandmark` (`━━ ᛇ Joined <source> · +N/-M ━━`) backed by `DecisionLandmark::parse` so join milestones hydrate identically across restarts without altering `JoinNote` (`/:commands`).
  - **Toggleable Inline Turn Receipts (`✓ Xs · N tools · +Nk ctx`):** Added ephemeral `TranscriptBlock::TurnReceipt` tracking elapsed duration, deduplicated tool calls, and token context deltas, toggleable via `Turn completion receipt` (`ChromeVisibilityPrefs::show_turn_receipts`) in `Settings`.
- **Sleek `ᛇ ` Composer Prompt & `↑`/`↓` Sent History (`grein-tui`):**
  - Replaced the `" Composer "` border title with a crisp `ᛇ ` (`U+16C7`) 2-cell prompt gutter anchored on visual row 0 while preserving full-width attachment chips and cursor alignment.
  - Added `ComposerHistory` (`↑`/`↓` on row 0 / last row cycles sent prompts, `/:cmd`, `!cmd`, `/clear`, `/resume`, stashes/restores live drafts, suppresses popup hijacking during recall, and keeps normal multiline cursor movement).

### Fixed
- **Actionable `/resume` Stale-Daemon Recovery (`grein-cli` & `grein-tui`):**
  - Rewrote all non-optional JSON-RPC `-32601` method-not-found errors in `UnixSocketEngineClient::parse_rpc_response` with outdated-daemon `/:reload --server` guidance and updated `SessionPickerModal` so pressing `R` or `Ctrl+R` restarts an attached stale daemon in place (`TuiExitReason::ReloadServer`).
- **Table-Cell Scoped Copy & Wrapped UUID Selection (`grein-tui`):**
  - Attached `TableRowMeta` / `TableCellMeta` (`col_start`, `col_end`, `content_cols`, `joined_by_space`) to Markdown table rows so mouse drag, highlighting, and triple-click selection inside a single table cell isolate strictly to that column and rejoin wrapped tokens (such as UUIDs) cleanly with zero stray spaces or adjacent `│` columns.

## [0.11.0] - 2026-12-06

### Added
- **Two-Tier Context-Aware Autocomplete & Shell `$PATH` / Path Completion (`grein-tui`):**
  - Refactored Composer autocomplete into a Universal Two-Tier Component (`CompletionProvider` SPI, `BorrowedAutocompleteContext`, `AutocompleteHost`, `AutocompleteFactory`, and `CompletionMode::{LlmPlusShell, Shell, GreinCommand}`) backed by zero-copy borrowed slices and `AutocompleteCache` (cached `transcript_tokens`, cached popup candidate lists, `MAX_MATCHES` early-break, and O(log N) binary-searched 6,878-word `COMMON_WORDS`).
  - Added `$PATH` executable + shell builtin completion and live `~/` / `./` / `../` / `/` filesystem path completion (with `Tab` directory drill-down inside the floating popup) in `!cmd` shell inputs and `Shell` mode, alongside `~/` path completion and `/` / `/:` command autocomplete (`/clear`, `/resume`, ACP commands) in Agent Composer.
  - Added `ShellPathProvider`, `GreinCommandProvider`, `AgentSlashProvider`, `WorkspaceAndFsProvider`, `PromptHistoryProvider`, `TranscriptSymbolProvider`, and `EnglishDictionaryProvider` leaf providers, isolating noisy prose history word-splitting to `Shell` mode while keeping English dictionary, `@file`/`~/` paths, and transcript symbols crisp in Agent mode.
- **Snappy Responsiveness & "Dopamine" Micro-Feedback (`grein-tui` & `grein-cli`):**
  - Added 2-second auto-fading confirmation toast notices (`ToastState` / `set_positive_toast`), `✓ Done in X.Xs` turn completion duration telemetry (`TurnCompleted` >= 0.5s), and non-blocking TTY-only `\x07` terminal bell notifications on background thread `TurnCompleted` / `PermissionRequested` events.
  - Added `TranscriptRenderCache` (`Arc<Vec<Line<'static>>>` / `Arc<Vec<LineMeta>>`, base wrap cache, search highlight cache, and viewport slicing `.scroll((0, 0))`), short-line markdown wrap fast-path (`can_fast_path_line`), hoisted fence `Lang`, `OnceLock` truecolor capability detection, single per-frame `HOME` resolution, O(N) sidebar map lookup, Kitty `KeyEventKind::Release` double-redraw skip, idle tick gating, and channel burst coalescing.

### Changed
- **Zero-Latency PTY I/O & Compact Wire Serialization (`grein-core`, `grein-workspace`, `grein-cli`):**
  - Compacted `PtyCell` JSON wire encoding via `#[serde(default, skip_serializing_if = ...)]` so blank terminal cells serialize to `{}`.
  - Replaced `EngineRuntime`'s fixed 16ms PTY coalesce delay with leading-edge immediate flush when idle (`last_flush`), throttled `poll_os_cwd()` to 500ms intervals with change-only SQLite `sync_pty_cwd_to_storage()`, added inline non-blocking `try_write_bytes` (for payloads <= 4 KiB) with memory-first session lookup, and gave `UnixSocketEngineClient` a persistent `pty_write_io` socket connection (`call_pty_write`) alongside `JoinSet`-tracked daemon accept connections.
- **Release CI Gate (`.github/workflows/release.yml`):**
  - Gated `.github/workflows/release.yml` (`x86_64-unknown-linux-gnu`) on `cargo test --workspace --locked` before packaging and publishing releases.

### Fixed
- **Linux `ETXTBSY` Parallel Test & Spawn Hardening (`grein-acp`, `grein-workspace` & `grein-cli`):**
  - Eliminated Linux `ETXTBSY` (`Text file busy`, OS error 26) parallel test and spawn flakes across `grein-acp`, `grein-workspace`, and `grein-cli` by executing temporary test scripts via `/bin/sh`, creating executable test shims out-of-process (`cat > "$1" && chmod 0755 "$1"`), and adding bounded transient `ETXTBSY` spawn retries in `StdioProcessRunner::spawn` and `ensure_background_daemon_running_with_exe`.

## [0.10.3] - 2026-12-06

### Added
- **ACP Session Resume Picker & Floating Slash Command Popup (`grein-acp`, `grein-cli` & `grein-tui`):**
  - Intercepted bare `/resume` and `/conversation` (alongside `/:resume`, `/:conversation`, `/:conversations`, `:resume`, and `:conversation`) in Composer and the Command Palette to open a searchable `SessionPickerModal` with substring filtering, `[this dir]` / `[all dirs]` scope toggle with automatic fallback, loading and unsupported-provider states, and mouse wheel scroll.
  - Wired ACP `session/list`, `session/load`, and `session/resume` across `AgentDriver` (`list_sessions`, `load_session`, `resume_session`), `AcpStdioDriver` (`driver_sessions.rs`), `EngineRuntime` (`profile_sessions.rs` with `session/load` history replay), and daemon RPC (`session.list_agent_sessions`, `session.resume_agent_session`).
  - Added a floating `/` and `/:` command autocomplete popup above the Composer showing command names and descriptions (`↑`/`↓`/`Ctrl+N`/`Ctrl+P` navigation, `Tab`/`→` completion, `Esc` dismissal, `Enter` submission), and eagerly hydrated ACP `available_commands` in the background on active Agent threads.

### Fixed
- **TUI Freeze & WSL DrvFs Responsiveness (`grein-tui` & `grein-workspace`):**
  - Detached native clipboard writer child pipes (`Stdio::null()` stdout/stderr on `wl-copy`, `xclip`, `xsel`, `pbcopy`) and replaced unbounded thread `.join()` waits with bounded `mpsc::channel` pipe drains (`run_write_command_with_timeout` / `run_command_with_timeout`) to eliminate permanent TUI hangs when daemonized Wayland clipboard holders stay resident.
  - Moved native clipboard copy/paste off the UI event loop onto `tokio::task::spawn_blocking` (`spawn_copy_to_clipboard` / `spawn_paste_clipboard`) while keeping `OSC 52` (`copy_osc52_only`) immediate.
  - Hardened `grein-workspace` read-only Git metadata commands (`run_git_readonly` / `run_command_with_timeout`) with a 3-second timeout and bounded pipe drain, and offloaded metadata collection onto `spawn_blocking` (`compute_thread_metadata_async`) off Tokio runtime workers on slow mounts such as WSL DrvFs.
- **Scrollable & Bounded `Permission Required` Modal (`grein-tui`):**
  - Bounded `Permission Required` modal height and width to terminal dimensions, deduplicated redundant leading `{tool}: ` prefixes (`strip_duplicate_tool_prefix`) in descriptions, and pinned the top `Tool:` header, numbered/hotkeyed ACP approval options, and `[y] Allow once · [a] Always · [t] Thread · [n] Deny` footer.
  - Added a scrollable description viewport with overflow range indicators (`PageUp`/`PageDown`, `Ctrl+U`/`Ctrl+D`, `Ctrl+B`/`Ctrl+F`, `Shift+↑`/`Shift+↓`, `Home`/`End`, and mouse wheel).

## [0.10.2] - 2026-12-06

### Fixed
- **Security & Policy Hardening (`grein-acp` & `grein-workspace`):**
  - Tokenize all shell separators (`&&`, `||`, `;`, `|`, `&`, newlines, subshells) and strip wrappers/paths in `deny_commands` with fail-closed quoting checks; removed unsafe `sed -n` and restricted `rg --pre`, `find -fprint*`/`-fls`, `git diff`/`show --output`/`--ext-diff`, and mutating `git branch` flags from `default_safe()`.
  - Prevented untrusted display `title` from matching allow rules (while keeping `deny_commands` checks across all tools), prevented broad interpreter/wrapper scoping (`sh`/`bash`/`python*`/`sudo`/`env`), separated one-off `Deny` from explicit `DenyThread`/`DenySession` persistence, and honored explicit `false` overrides in `policy.toml`.
  - Hardened Podman `extra_args` (blocking privilege/namespace/mount/device escalations) and `validate_mount` / `render_container_args` (absolute sources, traversal guards, `--cap-drop=ALL`), redacted `-e` values from error strings, enforced single-component `thread_id` validation in worktree/shadow allocators, required `git status` success in `AutoPruneClean`, guarded `diff.rs` against symlinks & oversized LCS matrices, and capped `ShellVtCapture` scrollback memory.
- **PTY Reliability & macOS CI Hang Fix (`grein-workspace`):**
  - Fixed infinite `write_all_to_fd` stalls and bidirectional reader/writer deadlocks by adding child-exit signaling (`exited`), finite write timeouts, bounded terminal query replies, non-blocking `Drop` child reaping with bounded deadlines, Linux `pipe2(O_CLOEXEC | O_NONBLOCK)`, and `PTY_SPAWN_LOCK` serialization around macOS `lsof` lookups.
- **CLI, Engine, Daemon & Profile Isolation (`grein-cli` & `grein-core`):**
  - Wired `tool_approval_policy` through `LazyPrefsRepository` and `SandboxPreferenceRepository` so persisted `safe`/`ask`/`auto` modes load cleanly on startup.
  - Propagated explicit `-p`/`--profile` resolution errors instead of silently falling back to `default`, eliminated Unix-socket head-of-line blocking on `send_turn*` via dedicated RPC connections, and isolated `--sandbox` worktree/shadow paths and temp directories (`0o700`/`0o600`).
  - Secured Podman `mcp.json` files (`0o700` dir, atomic `0o600` temp-file rename, deletion on teardown), added pod/sidecar RAII rollback and engine `Drop` teardown, serialized Profile Root deletion across descendants with `DriverSlot` cleanup, fixed `PolicyGate` mode-refresh races and multi-workspace `.grein/policy.toml` resolution, and ordered daemon PID cleanup after `on_shutdown()`.
  - Fixed `ProfileConfig` template key ordering (`env_from_host`/`env_remove` above `[env]`), `policy.mode`/env-key validation, JSON-RPC error-before-result decoding, bounded `read_lossy_line` frames, SQLite `Immediate` transactions, and migration/trunk integrity checks.
- **TUI, Modals, Keymap & Clipboard (`grein-tui`):**
  - Fixed UTF-8 byte-slice paste panics (`.get(..N)`), modal mouse leaks into Settings and Help modals (unified `top_modal()` priority, wheel scroll clamp, `pane_selection` reset), and macOS JXA `TIFFRepresentation` property access.
  - Fixed WSL/WSLg text clipboard encoding (`clip.exe` UTF-16LE BOM, PowerShell UTF-8 `OutputEncoding`, empty `wl-paste` fallback), unified `:keymap` persistence with `Settings` via `resolve_provider`, cleared stale `pending_profile_enter` on `ThreadDeleted`, enforced `prompt_on_enter` across cross-profile switches, and fixed Command Palette row-0 `Enter`, `from_palette` rename context, Composer `/:<provider>`, `/quit` confirmation, and `launch_menu.rs` `Tab+Shift`/small-screen layout.
- **Packaging, Demo Tape & Docs:**
  - Updated `docs/demo.tape` to v0.10.1+ keybindings & `GREIN_CONFIG_DIR`, pinned `.github/workflows/release.yml` `demo` runner to `ubuntu-24.04`, inherited workspace package metadata across all 5 crate manifests (zero Cargo warnings), and synced `SPECIFICATION.md` and `docs/{ARCHITECTURE,FEATURES,KEYBINDINGS}.md`.

### Changed
- **Two-Tier Architecture & Modularity (`ArchUnit`):** Extracted `AgentIsolationPort` into `grein-cli::engine::ports`, injected `AgentIsolationPort` and `ContainerRuntimePort` via `EngineDependencies` / `DoctorDeps`, moved `DagStorage for SqliteStorage` into `grein-core::storage::sqlite`, added ArchUnit Rule 8 forbidding bootstrap/concrete isolation leakage inside `engine/`, expanded Rule 2, and split oversized modules cleanly beneath the 1,000-line ceiling.

## [0.10.1] - 2026-12-06

### Added
- **Interactive Pre-Launch Menu (`grein --menu`):** Added a standalone Ratatui pre-launch picker (`launch_menu.rs` + `bootstrap/launch_menu.rs`) that reads profiles and themes read-only from `grein.db` before booting to select **Mode** (`Server` vs `Sandbox`), **Start in** (`Shell` vs `Agent`), and **Profile**, while stripping `--menu` cleanly across `/:reload`.
- **Centered Fuzzy Command & Action Palette (`Ctrl+Shift+P` / `Ctrl+G p` / `:`):** Promoted the cramped 5-row sidebar palette into a centered VS Code / Zed-style modal (`palette_modal.rs`) backed by a unified `command_registry.rs` (`CommandSpec` + `resolve_arg_candidates`). Works from both `WRITE` and `MANAGE` without un-zooming or stealing focus, renders category + live `:bind` keybindings, and executes highlighted matches on `Enter`.
- **`Tab` Command & Argument Autocomplete:** Added multi-level `Tab` argument completion in both Composer (`/:<cmd> ...`) and the Command Palette (`:<cmd> ...`) for 1+ char prefixes—completing profiles (`/:profile d` + `Tab` -> `/:profile default`, `/:profile default d` + `Tab` -> `default`), `--profile` flags, agent providers, theme presets, config options, and `:bind` actions.
- **Smart `:profile` Switching & Modal Polish:** `:profile <name>` and `ProfilePickerModal` `Enter` now switch directly to an existing matching `(workspace_root, profile_id)` root (honoring `prompt_on_enter` guards) or create one when absent; `n` explicitly spawns a new root.

### Changed
- **Simplified Launch Modes:** Retired `--standalone`, `grein standalone`, and `--agent` from top-level CLI flags, leaving clean entrypoints: `grein`, `grein --sandbox`, `grein --menu`, `-p`/`--profile`, and `-h`/`--help`.
- **Collision-Free Keybind Diet:** Removed `Alt+1..9` and `Alt+Z`/`Alt+K`/`Alt+J`/`Alt+H`/`Alt+L` defaults (still bindable via `:bind`) in favor of `Shift+↑/↓/←/→`, `Ctrl+G`, `Ctrl+Shift+P`, `Ctrl+G p`, `Ctrl+G z`, `Ctrl+G 1..9`, `Ctrl+O`, and `PgUp`/`PgDn`. Retired rare `MANAGE` single-letter shortcuts (`P`, `A`, `a`, `c`, `m`, `S`, `w`, `o`, `y`, and Worktrees `p`) plus `d` default hotkeys inside `ProfilePickerModal` and `AgentPickerModal`.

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
