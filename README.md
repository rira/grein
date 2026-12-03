# grein

[![Version](https://img.shields.io/github/v/release/rira/grein?include_prereleases&style=flat-square)](https://github.com/rira/grein/releases)
[![Status: Alpha](https://img.shields.io/badge/status-alpha-orange?style=flat-square)](#alpha-status)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)

> **grein** *(Old Norse)*: Branch, bough, division, heading, or distinct line of thought.

**grein** is a terminal-first, agent-agnostic TUI manager built around **Directed Acyclic Graph (DAG) Context Trees**, branch-named Git worktrees, and embedded interactive PTY shells. It prevents context pollution when exploring parallel sub-tasks with AI coding agents while sharing foundational ancestor context along explicit branch lineage.

![grein demo](https://github.com/rira/grein/releases/latest/download/demo.gif)

<a id="alpha-status"></a>

> [!WARNING]
> **Alpha Status:** `grein` is currently in active **alpha** development. Storage layout, configuration schemas, CLI flags, and default keybindings may change between minor releases without backwards-compatibility guarantees.

---

## Installation

```bash
# Homebrew (macOS & Linux)
brew install rira/tap/grein
# Source fallback from this repository:
brew tap rira/grein https://github.com/rira/grein && brew install rira/grein/grein

# Nix Flake (run directly or install into your profile)
nix run github:rira/grein
nix profile install github:rira/grein

# From Source (Cargo)
cargo install --path crates/grein-cli --locked
```

### Launch Modes

- `grein` opens terminal-first in `$SHELL` (`GREIN=1`).
- `grein --agent` starts an ACP agent session using your host-installed default provider.
- **Zero-bundling ACP (Claude Code & custom agents):** `grein` does not bundle external agent binaries. Anthropic's standalone `claude` CLI is **not** an ACP server—install the `claude-agent-acp` (or `claude-code-acp`) adapter binary on `$PATH`, or configure a custom `[[agents]]` entry (such as `command = ["npx", "-y", "@agentclientprotocol/claude-agent-acp"]`):
  ```bash
  # macOS / non-Nix (requires Node >= 22)
  npm install -g @agentclientprotocol/claude-agent-acp

  # Nix (ephemeral shell without global install)
  NIXPKGS_ALLOW_UNFREE=1 nix shell --impure nixpkgs#claude-agent-acp -c grein
  ```
- See [`docs/demo.tape`](./docs/demo.tape) for a reproducible [VHS](https://github.com/charmbracelet/vhs) walkthrough.

---

## Highlights

- **`ᛇ Grein` Pure-Tree DAG Sessions & `Group` Folders:** Independent roots (`1..9`), structural `Group` folders (`c`, `/group` / `/folder`, nested folders, and `Group Overview` pane), explicit `parent_thread_id` child forks, sibling isolation, subtree collapsing (`Space`/`h`/`l`/`H`/`L`), `✦ org/repo` agent pane headers (or `✦ ~/path` in non-Git dirs), `[custom name] auto context` naming, `/join` `DecisionLandmark` synthesis (with KV-cache-friendly `[Joined Context]` delivery), live Claude `TodoWrite`/`TaskCreate`/`TaskUpdate` checklists, and isolated `Agent`/`Task` subagent tracking (`parentToolUseId` routing).
- **Compact Tool Cards & Context Telemetry Gauge:** Contiguous completed tool calls collapse into a single `▶ ✓ N tool calls` summary line (`Ctrl+O` globally or `o` in `MANAGE` to expand/collapse tool/shell cards and the plan checklist), while the status bar tracks live context window consumption (`ctx X/Y (%)`, color-coded at 70%/90%+) alongside `/usage` and `/context`.
- **`⎇ Worktrees`, Non-Git Shadow Fallback & Zero-Pollution XDG Storage:** Branch-based `<branch>-wt` Git worktrees (`$GREIN_DATA_DIR/worktrees/` or `$XDG_DATA_HOME/grein/worktrees/`) and copy-on-write non-Git shadow snapshots (`$GREIN_CACHE_DIR/shadow/` or `$XDG_CACHE_HOME/grein/shadow/`), anchored to the primary repository root with zero `.grein/` repo pollution; `Target:`-synced `⎇ Worktrees` sidebar (`Tab`, with `s` child / `S` root shell spawning), live `⎇ Diff` preview, and Composer `/wt` autocomplete. Session databases (`session.db`), daemon sockets, and user preferences live under `$GREIN_STATE_DIR/workspaces/` (`$XDG_STATE_HOME/grein/workspaces/`), `$GREIN_RUNTIME_DIR/` (`$XDG_RUNTIME_DIR/grein/`), and `$GREIN_CONFIG_DB` (`$XDG_CONFIG_HOME/grein/grein.db`), with `GREIN_*` overrides taking top priority ahead of `XDG_*`.
- **Embedded `>_` PTY Terminals:** 24-bit color VT100 terminal in `$SHELL` (`S` or `/term --root` for root shells), 1,000-line scrollback buffer, `IXON` disabled on child PTYs so `Ctrl+S` never freezes output, clean borders while running (exit badges only on completion), `OSC 7` + OS `cwd` sync, `DSR`/`DA1`/`DA2`/`OSC 10`/`11` responses, Swedish `AltGr` UTF-8 input, VS16/VS15 wide-char rendering fixes, and automatic `alternate_screen` passthrough (`nvim`/`htop`/`tmux`).
- **Composer, Markdown & Autocomplete:** Visual multiline navigation, full readline editing, live inline & fenced markdown styling (including styled unlabeled and `console`/`text` code fences with `│` gutters, clean `❯` fence alignment, editable raw delimiters, GFM box-drawn Markdown tables, `heading` styling, muted list markers/rules/blockquotes, and directional arrow tinting for `→`, `←`, `↔`, `->`, `=>`), plus Tier 1/2/3 inline ghost-text autocomplete (`/` commands including `/ag` → `/agent`, `@files` & branches, prompt history + transcript tokens, and a 6,878-word dictionary).
- **16 Themes, Tabbed Settings Modal, 256-Color Auto-Fallback, Fuzzy Help & Copy/Paste:** Tabbed `Themes | Colors | Settings` modal (`:theme`, `:colors`/`:color`, `:settings`/`:setting`) with live-previewed 5-dot swatches, 31 customizable color tokens (including `table_border`, `table_header`, and `heading`, with `Ctrl+V` & bracketed paste in `Colors` and preserved overrides when confirming the active preset), global UI toggles, automatic xterm 256-color downsampling on non-truecolor TTYs (such as pre-Tahoe `Terminal.app` or SSH/`tmux` without `COLORTERM=truecolor`), dedicated italic `ghost_text` styling across all 16 themes, `?` Help with `/` fuzzy filter, and pane-scoped mouse drag/double/triple-click selection (`pbcopy`/`wl-copy`/`xclip`/`xsel` + OSC 52).
- **Multi-Provider Zero-Bundling ACP:** Discovers host `agy`, `claude-agent-acp` → `claude-code-acp` (standalone `claude` CLI is not an ACP server), `$GREIN_ACP_BIN`, or custom `[[agents]]` configs with zero API key setup, runs concurrent per-provider sessions, and spawns siblings via `/agent`, `A`, or `:<provider>` alongside `/model`, `/mode`, `/thinking`, and `/commands`.

---

## Essential Keys

`grein` uses a strict 2-mode layout: **`WRITE`** (`>_` Shell or Agent `Composer`) and **`MANAGE`** (`ᛇ Grein` / `⎇ Worktrees` sidebar).

| Key | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl+G` | Global (`WRITE` ↔ `MANAGE`) | Toggle sidebar focus (customizable via `:bind enter_manage_mode ...`) |
| `Ctrl+G z` / `Ctrl+G+z` / `Alt+Z` | Global (`WRITE` / `MANAGE`) | Toggle sidebar zoom symmetrically (`Ctrl+G` then `z` or `Ctrl+Z` hides, or keeps visible on reopen) |
| `Ctrl+G 1..9` / `Alt+1..9` | Global (`WRITE` / `MANAGE`) | Jump directly to root thread `1..9` (`Ctrl+G 1..9` returns to `WRITE`; `AltGr`-safe) |
| `Ctrl+O` / `o` | `WRITE · AGENT` / `MANAGE` | Expand or collapse tool/shell cards (grouped tool summaries) and the live checklist |
| `c` / `/group` | `MANAGE` / `Composer` | Create a structural `Group` folder (nested when a group is selected; alias `/folder`) |
| `s` / `S` | `MANAGE` (`GREIN` & `WORKTREES`) | Spawn child `>_` shell (`s`) or top-level root `>_` shell (`S`, also `/term --root`) |
| `PageUp` / `PageDown` | `WRITE · AGENT` / `MANAGE` | Scroll transcript or right-pane preview (passes straight to PTY in `WRITE · SHELL`) |
| `Ctrl+P`/`N`, `[`/`]` | `MANAGE · GREIN` | Step previous/next sibling thread without `Alt+` or `Shift+Arrows` |
| `Shift+↑/↓/←/→` | `WRITE` (non-alt-screen) | Step prev/next sibling (`↑`/`↓`), ascend to parent (`←`), or descend to child (`→`) |
| `A` / `/agent` | `MANAGE` / `Composer` | Open `Select Agent` modal (`Enter` sibling, `s` switch, `d` default), or spawn directly via `/agent <provider>` / `:<provider>` |
| `?` | `MANAGE` (or `/?` in Composer) | Open Help modal with live `/` fuzzy filter |
| `:` | `MANAGE` | Open Sidebar Command Palette (`:agent`, `:<provider>`, `:keymap`, `:theme`, `:colors`/`:color`, `:settings`/`:setting`, `:sidebar`, `:bind`, …) |
| `Tab` | `MANAGE` / `WRITE · AGENT` | Switch `ᛇ Grein` ↔ `⎇ Worktrees` (`MANAGE`), or accept ghost text (`Composer`) |
| Mouse drag / 2× / 3× | Right pane | Pane-scoped select & auto-copy (`Alt+drag` overrides PTY mouse; middle-click pastes) |

> **Stock macOS & Nordic/European Keyboards:** Grein works out of the box on stock Apple `Terminal.app` without changing `Option` settings—preserving native `@ [ ] { } \ | ~` symbols—via `Ctrl+G 1..9`, `Ctrl+G z`, `Ctrl+P`/`Ctrl+N` or `[`/`]`, and `PageUp`/`PageDown`. On macOS, `:keymap macos` is the startup hint preset (switchable anytime via `:keymap standard` / `:keymap macos`, persisted in `keybinding.preset`), while `Alt+` and `Shift+Arrows` remain active whenever your terminal sends them. Run `grein keys` to diagnose terminal key events live.

---

## CLI & Headless Commands

```bash
# Interactive modes
grein [--agent]                          # Terminal-first ($SHELL) or ACP agent root
grein standalone                         # Force in-process engine
grein daemon [--socket <SOCKET>]         # Run background daemon
grein attach [--socket <SOCKET>]         # Attach TUI client to running daemon

# Headless inspection & diagnostics
grein doctor [--json]                    # Check git, $SHELL, ACP agents, TERM_PROGRAM/color mode, DBs
grein keys [--no-enhance]                # Inspect live raw key events & macOS/DISAMBIGUATE_ESCAPE_CODES
grein status [--json] [--socket <SOCKET>] [--db <DB>]
grein threads [--json] [--db <DB>]
grein agents [--json] [--config <CONFIG>]

# Portable global preferences (~/.config/grein/grein.db or $GREIN_CONFIG_DB)
grein settings export [FILE] [--format <toml|json>] [--only <SECTIONS>]
grein settings import <FILE> [--format <auto|toml|json>] [--only <SECTIONS>] [--replace]
grein theme export [FILE] [--format <toml|json>]
grein theme import <FILE> [--format <auto|toml|json>] [--replace]
```

* Omit `[FILE]` or pass `-` to stream exports to stdout; pass `-` as `<FILE>` to read imports from stdin.
* `--only` accepts comma-separated sections (`theme,keybinding,ui`); imports apply merge-patch updates unless `--replace` is set.

---

## Documentation

- [`docs/FEATURES.md`](./docs/FEATURES.md) — Deep dive into Grein sessions, worktrees, embedded PTY, autocomplete, themes, and copy/paste
- [`docs/KEYBINDINGS.md`](./docs/KEYBINDINGS.md) — Complete mode-by-mode keybinding & customization reference
- [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) — Hexagonal architecture, in/out ports, driver/plugin registry, and persistence
- [`docs/demo.tape`](./docs/demo.tape) — Reproducible VHS demo recording script

---

## Building & Verification

```bash
cargo check             # Type-check all workspace crates
cargo test              # Run unit & integration test suites
cargo build --release   # Build release binary at target/release/grein
```

Workspace crates: `grein-core` (DAG & prefs), `grein-acp` (ACP stdio driver), `grein-workspace` (worktrees, shadows & PTY), `grein-tui` (Ratatui UI), and `grein-cli` (`grein` binary).
