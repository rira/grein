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

- **`ᛇ Grein` Pure-Tree DAG Sessions, Root-as-Workspace & `Group` Folders:** Depth-0 roots act as project workspaces (`1 ᛉ org/repo`), auto-focusing or creating a workspace root for your launch directory (`/:new [path]` / `/:new --cwd <path> [title]` to open new workspaces) and preserving each client's launch `cwd` when attached to the global daemon, alongside structural `Group` folders (`c`, `/:group` / `/:folder`, nested folders, and `Group Overview` pane), explicit `parent_thread_id` child forks, sibling isolation, subtree collapsing (`Space`/`h`/`l`/`H`/`L`), configurable `✦ org/repo` agent pane headers, `[custom name] auto context` naming, `/:join` `DecisionLandmark` synthesis, live Claude `TodoWrite`/`TaskCreate`/`TaskUpdate` checklists with a sweeping shimmer activity header, and isolated `Agent`/`Task` subagent tracking (`parentToolUseId` routing).
- **Transparent Auto-Server, Hot-Reload & Live Telemetry:** Automatic event-stream reconnection (`disconnected · reconnecting` badge + seamless re-hydration) and `/:reload` / `/:reload --server` (`:reload`) hot-swap upgraded TUI binaries via `exec()` without dropping background sessions. Contiguous completed tool calls collapse into a single `▶ ✓ N tool calls` summary line (`Ctrl+O` globally or `o` in `MANAGE`), while the default compact `WRITE` footer (`Ctrl+G manage · /:help`) displays live `mode · model · effort` telemetry (`theme.warning` mode, concrete `model` display name, `effort`) and `ctx X/Y (%)` usage (`/:usage` / `/:context`)—all configurable via 12 persisted Footer and Transcript Header `[x]` checkboxes in `Settings`.
- **`⎇ Worktrees`, Hybrid Routing & Unified Global XDG Storage:** Branch-based `<branch>-wt` Git worktrees (`$GREIN_DATA_DIR/worktrees/` or `$XDG_DATA_HOME/grein/worktrees/`) and copy-on-write non-Git shadow snapshots (`$GREIN_CACHE_DIR/shadow/` or `$XDG_CACHE_HOME/grein/shadow/`) dispatch seamlessly per workspace via `RoutingWorkspaceIsolator`, anchored to each primary root with zero `.grein/` repo pollution; `Target:`-synced `⎇ Worktrees` sidebar (`Tab`, with `s` child / `S` root shell spawning), live `⎇ Diff` preview, `/:cd <path>` directory switching, and Composer `/:wt ` / `/:worktree ` popup (`/:wt` command). All workspaces share a unified global session database (`$GREIN_STATE_DIR/session.db` or `$XDG_STATE_HOME/grein/session.db`, with automatic lossless migration from legacy `workspaces/<slug>-<hash>/session.db`), global daemon socket (`$GREIN_RUNTIME_DIR/daemon.sock` or `$XDG_RUNTIME_DIR/grein/daemon.sock`), and global preferences (`$GREIN_CONFIG_DB` or `$XDG_CONFIG_HOME/grein/grein.db`), with `GREIN_*` overrides taking top priority ahead of `XDG_*`.
- **Embedded `>_` PTY Terminals & `!cmd` Inline Shell:** 24-bit color VT100 terminal in `$SHELL` (`S` or `/:term --root` for root shells), 1,000-line scrollback buffer, `IXON` disabled on child PTYs so `Ctrl+S` never freezes output, clean borders while running (exit badges only on completion), `OSC 7` + OS `cwd` sync, `DSR`/`DA1`/`DA2`/`OSC 10`/`11` responses, VT100 CSI compatibility (`CSI F/E/s/u/?1047/?1048`, `CSI 3 J`, `CSI ?2026` synchronized output, `COLUMNS`/`LINES` scrubbing, `\r` progress overwrite) eliminating multi-line progress bar duplication in `brew` and CLI spinners, Swedish `AltGr` UTF-8 input, VS16/VS15 wide-char rendering fixes, and automatic `alternate_screen` passthrough (`nvim`/`htop`/`tmux`). Inline `!cmd` execution sets `GREIN_BANG=1`, sources `~/.config/grein/shellrc` (when present), and supports an optional interactive `zsh -i +m -o no_zle` toggle in `Settings`.
- **Composer `/:<cmd>`, `/clear`, Clipboard Images, Markdown & Autocomplete:** All Grein Composer commands use `/:<cmd>` (`/:theme`, `/:colors`, `/:settings`, `/:usage`, `/:group`, `/:new`, `/:cd <path>`, `/:clear`, `/:reload`, `/:help`), while `/<cmd>` (`/help`, `/compact`, `/review`, `/cost`, etc.) passes cleanly to the ACP agent—with `/clear` (and `/:clear`) resetting both the ACP session and transcript. Visual multiline navigation, full readline editing, native clipboard image paste (`Ctrl+V` / `Cmd+V`, dragged/pasted local image paths, or empty bracketed paste checked **before** text via `pngpaste`/`osascript` on macOS, `wl-paste` on Wayland, `xclip` on X11, and `powershell.exe` on WSL -> `[img N · PNG · XKB]` chips -> inline ACP `image` blocks or staged temp file fallback for BMP/TIFF), live inline & fenced markdown styling (clean underlined `[label](url)` links, adaptive 3+ line bullet spacing with hanging indent & clean copy selection, `accent_secondary` list markers and directional arrows, GFM box-drawn tables with elevated `status_bar_bg` headers across all 16 themes), plus Tier 1/2/3 inline ghost-text autocomplete (`/:` Grein commands vs `/` ACP commands + `/clear`, `@files` & branches refreshed on workspace switches, history/transcript tokens, and a 6,878-word dictionary).
- **16 Themes, Tabbed Settings Modal, Two-Tier Pluggable Keymaps & Copy/Paste:** Tabbed `Themes | Colors | Settings` modal (`/:theme`, `/:colors`/`:color`, `/:settings`/`:setting`, or `:` in `MANAGE`) with live-previewed 5-dot swatches, 31 customizable color tokens, 12 Footer/Transcript Header `[x]` checkboxes, interactive zsh `!cmd` toggle, live `Auto / macOS / Linux` two-tier keymap profile selector (`KeymapProfileProvider`), automatic xterm 256-color downsampling on non-truecolor TTYs, dedicated italic `ghost_text` styling, `?` Help with `/` fuzzy filter, and pane-scoped mouse selection (`pbcopy`/`wl-copy`/`xclip`/`xsel` + OSC 52).
- **Multi-Provider Zero-Bundling ACP & Safe-by-Default `PolicyGate`:** Discovers host `agy`, `claude-agent-acp` → `claude-code-acp` (standalone `claude` CLI is not an ACP server), `$GREIN_ACP_BIN`, or custom `[[agents]]` configs with zero API key setup, handles grouped `configOptions` and buffered startup notifications cleanly, runs concurrent per-provider sessions, cycles ACP `mode` via `Shift+Tab` in Composer, exposes `:mode` / `:model` / `:effort` in the sidebar `:` palette alongside `/:agent`/`A`/`:<provider>`, and gates tool calls via live `PolicyGate` (`Safe defaults` auto-allowing reads, safe pipelines, and isolated worktree edits while prompting destructive commands—configurable live in `/:settings` + `~/.config/grein/policy.toml` / `.grein/policy.toml` with `[y]` Once / `[a]` Always / `[t]` Thread / `[n]` Deny / `↑↓` / `1..9`).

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
| `?` / `/:help` | `MANAGE` / `Composer` | Open Help modal with live `/` fuzzy filter (`/:?` also works in Composer) |
| `:` / `/:<cmd>` | `MANAGE` / `Composer` | Run Grein commands via `:` palette (`MANAGE`) or `/:<cmd>` (`Composer`: `/:theme`, `/:colors`, `/:settings`, `/:new`, `/:cd`, `/:clear`, `/:reload`, …); plain `/<cmd>` passes to ACP |
| `Ctrl+V` / `Cmd+V` | `Composer` (`WRITE · AGENT`) | Paste clipboard text or image (`[img N · PNG · XKB]` -> ACP `image` block or temp PNG path; empty bracketed paste also checks image clipboard) |
| `Tab` | `MANAGE` / `WRITE · AGENT` | Switch `ᛇ Grein` ↔ `⎇ Worktrees` (`MANAGE`), or accept ghost text (`Composer`) |
| Mouse drag / 2× / 3× | Right pane | Pane-scoped select & auto-copy (`Alt+drag` overrides PTY mouse; middle-click pastes) |

> **Stock macOS, Nordic/European Keyboards & Two-Tier Keymaps:** Grein works out of the box on stock Apple `Terminal.app` without changing `Option` settings—preserving native `@ [ ] { } \ | ~` symbols—via `Ctrl+G 1..9`, `Ctrl+G z`, `Ctrl+P`/`Ctrl+N` or `[`/`]`, and `PageUp`/`PageDown`. Keymap profiles are backed by pluggable `KeymapProfileProvider` plugins (`Auto / macOS / Linux` live selector in `Settings`, plus `:keymap standard` / `:keymap macos`), while `Alt+` and `Shift+Arrows` remain active whenever your terminal sends them. Run `grein keys` (or `grein keys --raw`) to diagnose terminal key events live.

---

## CLI & Headless Commands

```bash
# Interactive modes
grein [--agent] [--sandbox] [--standalone]     # Auto-server TUI (default), ACP root, sandbox, or in-process
grein standalone [--agent] [--sandbox]         # Force single-process in-process engine
grein daemon [start|stop|restart|status [--json]] [--socket <SOCKET>] [--db <DB>]
grein attach [--socket <SOCKET>]               # Attach TUI client to running daemon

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
