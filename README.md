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

- `grein` opens terminal-first in `$SHELL` (`GREIN=1`) and transparently auto-starts or attaches to the single global background server (`$XDG_RUNTIME_DIR/grein/daemon.sock`) backed by `$XDG_STATE_HOME/grein/session.db`. Running agents and shells persist across TUI exits (`q` / `/:quit` cleanly detaches without killing sessions), and the launch directory auto-focuses or creates a depth-0 workspace root.
- `grein --agent` focuses or opens an ACP agent workspace root using your host-installed default provider.
- `grein --standalone` (or `grein standalone`) runs single-process in-memory without connecting to or starting the background server.
- `grein --sandbox` runs in an ephemeral single-process sandbox with a read-only overlay of your preferences (`grein.db`), temporary session state removed on exit, and a `SANDBOX` footer pill.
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

- **Execution Profiles & Root Isolation (`grein.db` & Podman Pods):** Organize multiple isolated workspace + profile roots (`(workspace_root, profile_id)`) with scoped MCP catalogs (`GREIN_MCP_CONFIG`), env scrubbing, `PolicyGate` tool globs, and optional container isolation via `PodmanPodIsolationProvider`, plus `prompt_on_enter` switch confirmation guards and colored `[badge]` pills (hidden when only `"default"` is active).
- **Pure-Tree DAG Sessions & `Group` Folders (`ᛇ Grein`):** Depth-0 project roots (`1 ᛉ org/repo`), nested `Group` folders with `Group Overview`, explicit `parent_thread_id` forks, sibling isolation, `/:join` synthesis, live `TodoWrite`/`TaskCreate` shimmer checklists, and `parentToolUseId` subagent tracking.
- **Auto-Server, Hot-Reload & Live Telemetry:** Transparent global daemon (`daemon.sock` + `session.db`) with auto-reconnect, `/:reload` / `/:reload --server` `exec()` hot-swap, collapsible `▶ ✓ N tool calls` cards (`Ctrl+O`), and configurable `mode · model · effort` + `ctx X/Y (%)` telemetry.
- **Hybrid `⎇ Worktrees` & Non-Git Shadows:** Branch-based `<branch>-wt` Git worktrees and copy-on-write non-Git shadow snapshots via `RoutingWorkspaceIsolator`, synced `⎇ Worktrees` sidebar (`Tab`), live `⎇ Diff` preview, and zero `.grein/` repo pollution.
- **Embedded `>_` PTY Terminals & `!cmd` Shell:** 24-bit VT100 PTY (`GREIN=1`, `IXON` disabled, 1,000-line scrollback, CSI/CR progress bar fidelity, `AltGr` UTF-8, `alternate_screen` passthrough) plus stateless `!command` inline execution with `shellrc` and interactive `zsh` toggle.
- **Composer `/:<cmd>`, Clipboard Images & Autocomplete:** Strict separation of `/:<cmd>` Grein commands from ACP `/<cmd>` (`/clear` resets locally), native clipboard image paste (`Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V` across macOS, Wayland, X11, and WSL), GFM tables & markdown styling, and 3-tier inline ghost-text autocomplete.
- **Multi-Provider ACP, Safe `PolicyGate` & 16 Themes:** Zero-bundling host discovery (`agy`, `claude-agent-acp` → `claude-code-acp`, `$GREIN_ACP_BIN`, `[[agents]]`), concurrent per-provider sessions, `Shift+Tab` mode cycling, `PolicyGate` permission prompts, and the tabbed `Themes | Colors | Settings` modal with Two-Tier `Auto / macOS / Linux` keymaps.

---

## Essential Keys

`grein` uses a strict 2-mode layout: **`WRITE`** (`>_` Shell or Agent `Composer`) and **`MANAGE`** (`ᛇ Grein` / `⎇ Worktrees` sidebar).

| Key | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl+G` | Global (`WRITE` ↔ `MANAGE`) | Toggle sidebar focus (customizable via `:bind enter_manage_mode ...`) |
| `Ctrl+G z` / `Ctrl+G+z` / `Alt+Z` | Global (`WRITE` / `MANAGE`) | Toggle sidebar zoom symmetrically (`Ctrl+G` then `z` or `Ctrl+Z` hides, or keeps visible on reopen) |
| `Ctrl+G 1..9` / `Alt+1..9` | Global (`WRITE` / `MANAGE`) | Jump directly to root thread `1..9` (`Ctrl+G 1..9` returns to `WRITE`; `AltGr`-safe) |
| `Ctrl+O` / `o` | `WRITE · AGENT` / `MANAGE` | Expand or collapse tool/shell cards (grouped tool summaries) and the live checklist |
| `c` / `/:group` | `MANAGE` / `Composer` | Create a structural `Group` folder (nested when a group is selected; alias `/:folder`) |
| `s` / `S` | `MANAGE` (`GREIN` & `WORKTREES`) | Spawn child `>_` shell (`s`) or top-level root `>_` shell (`S`, also `/:term --root`) |
| `PageUp` / `PageDown` | `WRITE · AGENT` / `MANAGE` | Scroll transcript or right-pane preview (passes straight to PTY in `WRITE · SHELL`) |
| `Ctrl+P`/`N`, `[`/`]` | `MANAGE · GREIN` | Step previous/next sibling thread without `Alt+` or `Shift+Arrows` |
| `Shift+↑/↓/←/→` | `WRITE` (non-alt-screen) | Step prev/next sibling (`↑`/`↓`), ascend to parent (`←`), or descend to child (`→`) |
| `A` / `/:agent` | `MANAGE` / `Composer` | Open `Select Agent` modal (`Enter` sibling, `s` switch, `d` default), or spawn directly via `/:agent <provider>` / `:<provider>` |
| `P` / `/:profile` | `MANAGE` / `Composer` | Open `Profiles` picker modal (`Enter` creates profile root, `d` sets default) or apply `/:profile` |
| `?` / `/:help` | `MANAGE` / `Composer` | Open Help modal with live `/` fuzzy filter (`/:?` also works in Composer) |
| `:` / `/:<cmd>` | `MANAGE` / `Composer` | Run Grein commands via `:` palette (`MANAGE`) or `/:<cmd>` (`Composer`: `/:theme`, `/:colors`, `/:settings`, `/:new`, `/:cd`, `/:clear`, `/:reload`, …); plain `/<cmd>` passes to ACP |
| `Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V` | `Composer` (`WRITE · AGENT`) | Paste clipboard text or image (`[img N · PNG · XKB]` -> ACP `image` block or temp PNG path; `Alt+V` / `Option+V` works cleanly under Windows Terminal/WSL & macOS) |
| `Tab` | `MANAGE` / `WRITE · AGENT` | Switch `ᛇ Grein` ↔ `⎇ Worktrees` (`MANAGE`), or accept ghost text (`Composer`) |
| Mouse drag / 2× / 3× | Right pane | Pane-scoped select & auto-copy (`Alt+drag` overrides PTY mouse; middle-click pastes) |

> **Stock macOS, Nordic/European Keyboards & Two-Tier Keymaps:** Grein works out of the box on stock Apple `Terminal.app` without changing `Option` settings—preserving native `@ [ ] { } \ | ~` symbols—via `Ctrl+G 1..9`, `Ctrl+G z`, `Ctrl+P`/`Ctrl+N` or `[`/`]`, and `PageUp`/`PageDown`. Keymap profiles are backed by pluggable `KeymapProfileProvider` plugins (`Auto / macOS / Linux` live selector in `Settings`, plus `:keymap standard` / `:keymap macos`), while `Alt+` and `Shift+Arrows` remain active whenever your terminal sends them. Run `grein keys` (or `grein keys --raw`) to diagnose terminal key events live.

---

## CLI & Headless Commands

```bash
# Interactive modes
grein [--agent] [--sandbox] [--standalone] [-p <PROFILE>] # Auto-server TUI (default), ACP root, sandbox, or profile
grein standalone [--agent] [--sandbox] [-p <PROFILE>]       # Force single-process in-process engine
grein daemon [start|stop|restart|status [--json]] [--socket <SOCKET>] [--db <DB>]
grein attach [--socket <SOCKET>]                            # Attach TUI client to running daemon

# Profiles & workspace isolation
grein profile [list|show|create|edit|import|export|delete|default]

# Headless inspection, diagnostics & host terminal setup
grein doctor [--json]                    # Check git, $SHELL, ACP agents, TERM_PROGRAM/color mode, DBs
grein keys [--no-enhance] [--raw]        # Inspect live key events, raw bytes & DISAMBIGUATE_ESCAPE_CODES
grein terminal status [--json]           # Check terminal capabilities & readiness (8 apps/multiplexers)
grein terminal setup <APP|auto> [--dry-run|--apply|--revert] [--json]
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

- [`CHANGELOG.md`](./CHANGELOG.md) — Release history and upgrade highlights (`v0.10.0`, `v0.9.1`, `v0.9.0`)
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
