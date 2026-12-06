# grein — Documentation & Specification Index

> **grein** *(Old Norse)*: Branch, bough, division, heading, or distinct line of thought.

The specification for **grein** has been split from a single monolithic file into focused living documents maintained alongside the workspace crates:

- **[`README.md`](./README.md)** — Quickstart, installation (Homebrew, Nix Flake, Cargo), launch modes, essential shortcuts, and CLI flags.
- **[`docs/FEATURES.md`](./docs/FEATURES.md)** — Complete feature guide covering `ᛇ Grein` DAG sessions, execution profiles, branch-named `⎇ Worktrees` & non-Git shadow snapshots, embedded `>_` PTY terminals, centered Command Palette, Composer 3-tier autocomplete, 16 live-preview themes, fuzzy help, pane-scoped copy/paste, and global preferences.
- **[`docs/KEYBINDINGS.md`](./docs/KEYBINDINGS.md)** — Full mode-by-mode keymap (`WRITE` vs. `MANAGE`), slash/palette commands, `:bind`/`:unbind` customization, and terminal compatibility rules.
- **[`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md)** — Hexagonal architecture across `grein-core`, `grein-acp`, `grein-workspace`, `grein-tui`, and `grein-cli`, including inbound/outbound ports, client-daemon JSON-RPC, and SQLite DAG/preference schemas.

---

## Workspace Crates & State

- [`crates/grein-core`](./crates/grein-core) — Pure-tree DAG model, XDG path resolution (`grein-core::paths`: `$GREIN_STATE_DIR`, `$GREIN_RUNTIME_DIR`, `$GREIN_DATA_DIR`, `$GREIN_CACHE_DIR`, and `$GREIN_CONFIG_DIR` as top-priority overrides ahead of `XDG_*`), unified global `$GREIN_STATE_DIR/session.db` / `$XDG_STATE_HOME/grein/session.db` SQLite persistence (with lossless legacy `workspaces/` and Profile Root migration), anchor parser, and global `UserPrefsStore` (`$GREIN_CONFIG_DB` ahead of `$XDG_CONFIG_HOME/grein/grein.db`, including `profiles`).
- [`crates/grein-acp`](./crates/grein-acp) — Agent Client Protocol (ACP) JSON-RPC stdio driver and permission policy gate.
- [`crates/grein-workspace`](./crates/grein-workspace) — Branch-named Git worktree allocator/diff engine (`$GREIN_DATA_DIR/worktrees/` or `$XDG_DATA_HOME/grein/worktrees/`, anchored to primary Git repo root), non-Git shadow snapshot fallback (`$GREIN_CACHE_DIR/shadow/` or `$XDG_CACHE_HOME/grein/shadow/`), Podman container runtime SPI (`ContainerRuntimePort`), and VT100 PTY runner (`GREIN=1`).
- [`crates/grein-tui`](./crates/grein-tui) — Ratatui 2-mode TUI, pre-launch `--menu` UI, `ᛇ Grein` & `⎇ Worktrees` views, centered Command Palette (`Ctrl+Shift+P` / `Ctrl+G p` / `:`), customizable keymap, themes, and selection/clipboard engine.
- [`crates/grein-cli`](./crates/grein-cli) — Unified `grein` binary (transparent auto-server, `--sandbox`, `--menu`, `-p`/`--profile`, `daemon`/`attach` via `$GREIN_RUNTIME_DIR/` or `$XDG_RUNTIME_DIR/grein/`, headless inspection, `grein profile`, `grein keys`, `grein terminal`, `grein doctor`, and `settings`/`theme` CLI).

---

## Demo & Verification

- Reproducible terminal walkthrough: [`docs/demo.tape`](./docs/demo.tape) (`vhs docs/demo.tape`).
- Workspace check & tests: `cargo test` (`flake_test` validates packaging and specification naming invariants).
