# grein

[![Version](https://img.shields.io/github/v/release/rira/grein?include_prereleases&style=flat-square)](https://github.com/rira/grein/releases)
[![Status: Alpha](https://img.shields.io/badge/status-alpha-orange?style=flat-square)](#alpha-status)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)

> **grein** *(Old Norse)*: Branch, bough, division, heading, or distinct line of thought.

**grein** is a terminal-first workspace for running AI coding agents and interactive shells in parallel without tangling their context. Each task branches into its own conversation and isolated Git worktree while keeping shared history intact.

![grein demo](https://github.com/rira/grein/releases/latest/download/demo.gif)

<a id="alpha-status"></a>

> [!WARNING]
> **Alpha:** Storage layout, config schemas, CLI flags, and default keybindings may change between minor releases without backwards-compatibility guarantees.

## Install

```bash
# Homebrew (macOS & Linux)
brew install rira/tap/grein

# Nix Flake
nix run github:rira/grein
nix profile install github:rira/grein

# Cargo (from source)
cargo install --path crates/grein-cli --locked
```

`grein` discovers agents installed on your `$PATH` and does not bundle external binaries. For Claude Code, install the ACP adapter (`npm install -g @agentclientprotocol/claude-agent-acp` or `NIXPKGS_ALLOW_UNFREE=1 nix shell --impure nixpkgs#claude-agent-acp -c grein`), since the standalone `claude` CLI is not an ACP server.

## Highlights

- **Branching sessions & Git worktrees:** Fork conversations along a clean tree so parallel tasks share ancestor context while editing isolated Git worktrees (or shadow copies outside Git).
- **Split panes with live resizing:** Pin up to three agent or shell panes alongside the active stage (`1`, `1+1`, `1+2`, `2+1`, and `2×2` layouts) with mouse selection, clickable links, and directional focus.
- **Embedded PTY shells:** Run persistent 24-bit interactive shells alongside agents, plus quick stateless `!command` executions directly from the prompt composer.
- **Fleet Control Tower modal:** Monitor every active workspace or group thread in one urgency-sorted view with live phases, diff stats, token burn, and single-key permission triage.
- **Checkpoints, snapshots & fork-and-race:** Capture automatic turn and pre-edit snapshots to diff, rewind, or restore at any point, and race 2–3 isolated branches side by side before applying a winner.
- **Multi-provider ACP, profiles & themes:** Mix multiple host agents under isolated profiles, execution policies, and optional containers, styled with 19 built-in themes and ergonomic cross-platform keymaps.

## Quick Keys

`grein` has two modes: **`WRITE`** (shell or agent prompt) and **`MANAGE`** (session tree and worktrees sidebar).

| Key | Action |
| :--- | :--- |
| `Ctrl+G` | Toggle between `WRITE` and `MANAGE` (`Ctrl+G 1..9` jumps to root threads) |
| `Ctrl+Shift+P` / `Alt+P` | Open the fuzzy Command Palette (`:` in `MANAGE`) |
| `Ctrl+Shift+O` / `Alt+O` | Open the fuzzy Quick-Switcher across threads, shells & groups |
| `Ctrl+Shift+G` / `Ctrl+G c` | Toggle the Fleet Control Tower (`c` in `MANAGE`, or `/:tower`) |
| `p` / `Ctrl+Shift+Arrows` / `Alt+Shift+Arrows` | Pin a pane into split screen (`p` in `MANAGE`) or move focus across panes |
| `a` / `f` / `s` / `d` | In `MANAGE`: new agent, fork thread, open child shell, or delete |
| `/:<cmd>` / `/:quit` | Run built-in commands (`/:snapshots`, `/:race`, `/:theme`, `/:reload`) or detach |
| `?` | Open the searchable Help modal (`/:help` from the prompt) |

See [`docs/KEYBINDINGS.md`](./docs/KEYBINDINGS.md) for the full mode-by-mode reference and [`docs/TERMINALS.md`](./docs/TERMINALS.md) for terminal compatibility and Apple `Terminal.app` setup.

## Docs

- [`CHANGELOG.md`](./CHANGELOG.md) — Release history and upgrade notes
- [`docs/FEATURES.md`](./docs/FEATURES.md) — Full walkthrough of sessions, worktrees, shells, autocomplete & themes
- [`docs/KEYBINDINGS.md`](./docs/KEYBINDINGS.md) — Complete shortcut, slash-command, mouse & `:bind` reference
- [`docs/TERMINALS.md`](./docs/TERMINALS.md) — Terminal compatibility matrix, `Terminal.app` workarounds & key diagnostics
- [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) — Workspace structure, ports, daemon transport & persistence
- [`docs/demo.tape`](./docs/demo.tape) — Reproducible VHS demo recording script

## Development

```bash
cargo check             # Type-check all workspace crates
cargo test              # Run unit and integration tests
cargo build --release   # Build release binary at target/release/grein
```
