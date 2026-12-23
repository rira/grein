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

- `grein [-p <PROFILE>]` opens terminal-first in `$SHELL` (`GREIN=1`) and transparently auto-starts or attaches to the single global background server (`$XDG_RUNTIME_DIR/grein/daemon.sock`) backed by `$XDG_STATE_HOME/grein/session.db`. Running agents and shells persist across TUI exits (`/:quit` / `:q` cleanly detaches without killing sessions), and the launch directory auto-focuses or creates a depth-0 workspace root.
- `grein --sandbox [-p <PROFILE>]` runs in an ephemeral single-process sandbox with a read-only overlay of your preferences (`grein.db`), temporary session state removed on exit, and a `SANDBOX` footer pill.
- `grein --menu` opens an interactive pre-launch picker to choose **Server** vs **Sandbox**, **Shell** vs **Agent**, and your active **Profile** before starting.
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
- **Pure-Tree DAG Sessions, Turn Queue & Subagent Live Streaming (`ᛇ Grein`):** Depth-0 project roots (`1 ᛉ org/repo`), nested `Group` folders with `Group Overview`, explicit `parent_thread_id` forks, sibling isolation, `/:join` synthesis, non-interleaving **Queued Strip** (`Enter` queues while busy, `Ctrl+Enter` steers or resumes a paused queue, `↑`/click recalls queued prompts, `/:resume-queue` / `/:unqueue`), granular live turn phases with scoped `Esc`/`Ctrl+C` cancellation, live `TodoWrite`/`TaskCreate` shimmer checklists, and live subagent body streaming (`AntigravityBrainObserver` & `ClaudeSubagentObserver`) in `INSPECT · SUBAGENT`.
- **Split Screen Mode (`Pin + Active Stage`):** Pin up to 3 Agent or `>_` Shell panes alongside 1 live `Active Stage` across `1`, `1+1`, `1+2`, `2+1`, and `2×2` grid layouts (`p` / `:pin` visual `PinSlotPickerModal`, `:unpin`, `:unpin-all`), with focused-only Composer, `📌` badges, automatic `4→3→2→1` collapse, live multi-PTY streaming & per-pane `PtyResize`, per-pane mouse click/scroll/selection with runtime `Ctrl+G m` / `:mouse [on|off]` capture toggle (`mouse:off` footer badge), active-selection copy hint, `Shift+click/drag` & `Alt+drag` PTY bypass, explicit copy (`Ctrl+Shift+C`/`Ctrl+C`/right-click, plus native `Cmd+C` via `Fn+drag` or `Ctrl+G m` / `:mouse off`), plain-click clickable Markdown & `OSC 8` links, `Ctrl+Shift+Arrows` directional focus, `w` / `Ctrl+G w` pane focus cycling, and per-pane bottom-border telemetry.
- **Auto-Server, Hot-Reload & Live Telemetry:** Transparent global daemon (`daemon.sock` + `session.db`) with auto-reconnect, `/:reload` / `/:reload --server` `exec()` hot-swap, collapsible `▶ ✓ N tool calls` cards (`Ctrl+O`), per-pane `mode · model · effort` + `ctx X/Y (%)` border footers, and a global-only bottom status bar (`split` layout badge + `active subagents` count, decoupled from the opt-in per-pane `Subagent strip`).
- **Time-Travel Checkpoints & Snapshot Timeline (`SNAPSHOTS · TIMELINE`, `v0.20.0`):** Automatic turn-start (`Turn`) and pre-edit (`Edit`) checkpoints plus manual `/:checkpoint [label]` saves backed by `GitTree` (`refs/grein/snapshots/*`) or `ShadowCopy` fallback (`50` retained per thread, `📌` pinned exempt). Inspect timelines via `/:snapshots` (`:snapshots`, or `s` in `INSPECT · TRACE`, opt-out via `disabled_stage_views = "snapshots"`) with inline colorized diffs (`d`), arming-guarded **Rewind & Fork** (`f`), **In-Place Restore** (`r`, saving a `Safety` checkpoint first), **Restore Files + Conversation** (`R`), and `⟲` checkpoint badges inside `INSPECT · TRACE`.
- **Fork-and-Race Parallel Experimentation & Scorecard (`RACE · SCORECARD`, `v0.19.0`):** Run `/:race` (`:race`) to launch 2–3 parallel isolated racer branches (`Claude Code`, `Antigravity`, `Codex`, etc.) from the same `fork_node_id` in separate Git worktrees/shadows, then compare live phases, elapsed time, `+add -del (Nf)` diffs, `in/out` token burn, and 3-way merge preflight status (`✓ clean`, `⚠ N conflicts`, `⚠ dirty target`) inside the split-capable `Stage` Scorecard with arming-guarded `a` (Apply 3-way), `o` (Adopt), `s` (Keep), and `x` (Cancel) resolution.
- **Live Multi-Agent Control Tower (`TOWER · LIVE`, `v0.18.0`) & Recursive `Group Overview`:** Toggle with `Ctrl+Shift+G` (`WRITE`), `c` (`MANAGE · GREIN`), or `/:tower` (`:tower`) to monitor and triage all workspace or group threads in the split-capable `Stage` pane (can be toggled off at startup via `disabled_stage_views`). Urgency-sorted fleet rows display live phases, active subagents, event-driven worktree diff stats (`+add -del`), and token burn—reused identically inside recursive **`Group Overview`** folder tables—plus single-key permission triage (`y` allow once / `a` allow session / `n` deny) with a mandatory bottom command-preview strip and 2-step arming guard for `prompt_on_enter` protected profiles.
- **Execution Waterfall & Compact Trace Inspector (`INSPECT · TRACE`):** Toggle with `t` (`MANAGE`), `Ctrl+Shift+T` (`WRITE`), or `/:trace` (`/:trace close`) to inspect thread-scoped turns in the split-capable right `Stage` pane (auto-mounting `Stage` even in 3-pin `2×2` grids) with proportional latency bars, `in / out` token counts, collapsed 1-line subagent rollups (`Read(3) · Edit(2) ✓`), expandable tool/wait children (`←`/`→`), ~12-line `Enter` drill-down cards with clickable `file://` links (`y`/`c` copy full detail, `g` jump to subagent or close to transcript), local `grein.span/v1` NDJSON export (`e` / `/:trace export [path]`), and bounded SQLite retention (latest 50 turns / 5,000 spans per thread).
- **Hybrid `⎇ Worktrees` & Non-Git Shadows:** Branch-based `<branch>-wt` Git worktrees and copy-on-write non-Git shadow snapshots via `RoutingWorkspaceIsolator`, synced `⎇ Worktrees` sidebar (`Tab`), live `⎇ Diff` preview, and zero `.grein/` repo pollution.
- **Embedded `>_` PTY Terminals & `!cmd` Shell:** 24-bit VT100 PTY (`GREIN=1`, `IXON` disabled, 1,000-line scrollback, CSI/CR progress bar fidelity, `AltGr` UTF-8, `alternate_screen` passthrough) plus stateless `!command` inline execution with `shellrc` and interactive `zsh` toggle.
- **Composer `/:<cmd>` / `/<cmd>`, Skills Discovery, Highlighting & `/btw` Copy:** Centered fuzzy Quick-Switcher (`Ctrl+Shift+O` / `Alt+O` / `Ctrl+G o` / `:switch` with `Enter` jump & `Tab`/`Alt+Enter` pin) and Command Palette (`Ctrl+Shift+P` / `Alt+P` / `:` / `p` in `⎇ Worktrees`), local LLM skills/commands/workflows discovery merged with ACP `available_commands`, live Composer token highlighting for `/<cmd>`, `/:<cmd>`, and `!<cmd>`, mouse text selection + `Cmd+C`/`Ctrl+Shift+C`/`Ctrl+Y` copy in `/:btw` (`/:ask`) modals, Composer `/:<cmd>` multi-level `Tab` argument autocomplete, native clipboard image paste, GFM tables, neutral crisp `` `inline code` ``, and 3-tier ghost text.
- **Multi-Provider ACP, Safe `PolicyGate` & 18 Themes:** Zero-bundling host discovery (`agy`, `claude-agent-acp` → `claude-code-acp`, `$GREIN_ACP_BIN`, `[[agents]]`), concurrent per-provider sessions, `Shift+Tab` mode cycling, `PolicyGate` permission prompts, and the tabbed `Themes | Colors | Settings` modal (including `Mouse capture` and `inline_code_bg` customization) with Two-Tier `Auto / macOS / Linux` keymaps.

---

## Essential Keys

`grein` uses a strict 2-mode layout: **`WRITE`** (`>_` Shell or Agent `Composer`) and **`MANAGE`** (`ᛇ Grein` / `⎇ Worktrees` sidebar).

| Key | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl+Shift+P` / `Alt+P` / `:` *(and `p` in `⎇ Worktrees`)* | Global (`WRITE` & `MANAGE`) | Open centered fuzzy Command & Action Palette (`Enter` runs, `Tab` completes commands & args) |
| `Ctrl+Shift+O` / `Alt+O` / `Ctrl+G o` / `:switch` | Global (`WRITE` & `MANAGE`) | Open `fzf`-style fuzzy Quick-Switcher across threads, shells & groups (`Enter` switch, `Tab`/`Alt+Enter` pin; `o` in `MANAGE`) |
| `Ctrl+G` | Global (`WRITE` ↔ `MANAGE`) | Toggle sidebar focus (customizable via `:bind enter_manage_mode ...`) |
| `Ctrl+G z` / `Ctrl+G+z` | Global (`WRITE` → `MANAGE`) | Toggle sidebar zoom symmetrically (`Ctrl+G` then `z` or `Ctrl+Z` hides, or keeps visible on reopen) |
| `Ctrl+G 1..9` | Global (`WRITE` → `MANAGE`) | Jump directly to root thread `1..9` and return to `WRITE` |
| `p` | `MANAGE · GREIN` | Pin or unpin selected Agent/Shell thread into a split pane (`PinSlotPickerModal`; max 3 pinned) |
| `w` / `Ctrl+G w` / `Ctrl+Shift+Arrows` | `MANAGE · GREIN` / Global | Cycle (`w` / `Ctrl+G w`) or directionally move (`Ctrl+Shift+↑/↓/←/→`) focus across split panes (rebindable via `:bind focus_pane_* alt+shift+*`) |
| `Ctrl+O` | `WRITE · AGENT` / `MANAGE` | Expand or collapse tool/shell cards (grouped tool summaries) and the live checklist |
| `t` / `Ctrl+Shift+T` / `/:trace` | `MANAGE` / `WRITE` | Toggle **`INSPECT · TRACE`** Execution Waterfall in `Stage` (`←`/`→` expand, `Enter` drill-down, `y`/`c` copy, `g` jump, `e` export `grein.span/v1`) |
| `c` / `Ctrl+Shift+G` / `/:tower` | `MANAGE` / `WRITE` | Toggle **`TOWER · LIVE`** Live Multi-Agent Control Tower in `Stage` (`↑`/`↓` select, `y`/`a`/`n` triage permissions, `f` filter, `g` scope, `Enter` jump) |
| `/:race` / `:race` | `Composer` / `Palette` | Open **Fork & Race** launcher modal (`2–3` parallel isolated racers) and compare/resolve winners in **`RACE · SCORECARD`** (`a` apply, `o` adopt, `s` keep, `x` cancel) |
| `/:snapshots` / `/:checkpoint` | `Composer` / `Palette` | Toggle **`SNAPSHOTS · TIMELINE`** (`d` diff, `f` rewind & fork, `r` restore, `R` +conv, `p` pin, `s` save) or capture a manual checkpoint (`/:checkpoint [label]`) |
| `Shift+↑/↓/←/→` | `WRITE` (non-alt-screen) | Step prev/next sibling (`↑`/`↓`), ascend to parent (`←`), or descend to child (`→`) |
| `PageUp` / `PageDown` | `WRITE · AGENT` / `MANAGE` | Scroll transcript or right-pane preview (passes straight to PTY in `WRITE · SHELL`) |
| `Ctrl+P`/`N`, `[`/`]` | `MANAGE · GREIN` | Step previous/next sibling thread |
| `a` / `f` / `s` / `r` / `d` | `MANAGE` | New agent (`a`), fork (`f`), child shell (`s`), rename (`r`), or delete (`d`) |
| `?` / `/:help` | `MANAGE` / `Composer` | Open Help modal with live `/` fuzzy filter (`/:?` also works in Composer) |
| `Enter` / `Ctrl+Enter` / `↑` | `Composer` (`WRITE · AGENT`) | Submit or queue while busy (`Enter`), steer / resume paused queue (`Ctrl+Enter`), or pop latest queued prompt when empty (`↑`) |
| `Esc` / `Ctrl+C` | `Composer` (`WRITE · AGENT`) | Cancel busy turn with scoped notice & queue pause, clear input/attachments, or copy focused selection (`Ctrl+C`) |
| `/:<cmd>` | `Composer` (`WRITE · AGENT`) | Run Grein commands (`/:pin`, `/:unpin`, `/:profile`, `/:agent`, `/:group`, `/:theme`, `/:settings`, `/:mouse`, `/:resume-queue`, `/:unqueue`, `/:new`, `/:cd`, `/:clear`, `/:reload`, …); plain `/<cmd>` passes to ACP |
| `Ctrl+G m` *(or `m` in `MANAGE`)* | Global (`MANAGE`) | Toggle terminal mouse capture on/off (`mouse:off` footer indicator when off; restores native selection & `Cmd+C`) |
| `Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V` | `Composer`, `WRITE · SHELL` & Modals | Paste clipboard text or image (`[img N · PNG · XKB]` in `Composer`; `Cmd+V`/bracketed paste writes to `WRITE · SHELL`, while `Ctrl+V` preserves raw `\x16` in shells) |
| `Tab` | `MANAGE` / `Composer` / `Palette` | Switch `ᛇ Grein` ↔ `⎇ Worktrees` (`MANAGE`), pin in Quick-Switcher, or accept ghost text / autocomplete args |
| Mouse click / drag / 2× / 3× | Right pane(s) | Plain-click Markdown/`OSC 8` links (`Shift/Ctrl/Alt` selects) or **Queued Strip** (`[Resume]` / prompt recall); per-pane scroll & selection (`Ctrl+Shift+C`/`Ctrl+C`/right-click copy; `Shift+click/drag` or `Alt+drag` bypasses PTY mouse; middle-click focuses slot & pastes) |

> **Zero-Collision Ergonomics & Two-Tier Keymaps:** Grein avoids terminal-conflicting `Alt+1..9` / `Alt+` navigation defaults (still customizable via `:bind`) and preserves Nordic/European `Option` symbols (`@ [ ] { } \ | ~`) out of the box via `Shift+Arrows`, `Ctrl+G 1..9`, `Ctrl+G z`, `Ctrl+G w`, `Ctrl+G o`, `Ctrl+G m`, `Ctrl+G :`, and `Ctrl+Shift+P`/`O`/`Arrows` (`grein terminal setup apple-terminal` binds `Shift+Arrows` and `Ctrl+Shift+Arrows` without forcing `useOptionAsMetaKey`). Run `grein keys` (or `grein keys --raw`) to diagnose terminal key events live.

## Recommended Terminals

Grein works in any POSIX terminal, and supports **full single-chord CSI-u shortcuts (`Ctrl+Shift+O/P/C/Arrows`), truecolor, and right-click copy** cleanly on modern terminals:

| Terminal (macOS / Linux) | `Ctrl+Shift+O/P/C` (CSI-u) | `Ctrl+Shift+Arrows` | Truecolor | Host Setup |
| :--- | :--- | :--- | :--- | :--- |
| **Ghostty** | Out of the box | Out of the box | Yes | Optional: `grein terminal setup ghostty --apply` |
| **Kitty** | Out of the box | Pass-through or `:bind alt+shift+*` *(default tab switch)* | Yes | Optional: `grein terminal setup kitty --apply` |
| **Alacritty** | Out of the box | Out of the box | Yes | Optional: `grein terminal setup alacritty --apply` |
| **WezTerm** | Needs `enable_kitty_keyboard = true` | Pass-through or `:bind alt+shift+*` | Yes | Run `grein terminal setup wezterm --apply` |
| **iTerm2** *(macOS)* | Needs CSI-u enabled in profile | Out of the box | Yes | Run `grein terminal setup iterm2 --apply` |
| **`tmux` / `Zellij`** | Needs `extended-keys` / Kitty flag | Needs setup | Yes | Run `grein terminal setup tmux` or `zellij --apply` |
| **Apple `Terminal.app`** | Unsupported by Apple *(use `Ctrl+G o`, `Ctrl+G :`, `Ctrl+C`)* | Needs plist setup (`^$F700`–`^$F703`) | Pre-Tahoe: 256-color | Run `grein terminal setup apple-terminal --apply` |

### Apple `Terminal.app` Caveats & Built-In Workarounds

- **No CSI-u (`Ctrl+Shift+O`/`P`/`C`):** `Terminal.app` sends identical bytes for `Ctrl+Shift+<letter>` and `Ctrl+<letter>`; use **`Ctrl+G o`** (Quick-Switcher), **`Ctrl+G :`** (Command Palette), and **`Ctrl+G w`** / **`Ctrl+G z`**, which work out of the box (run `grein terminal setup apple-terminal --apply` for `Shift+Arrows` & `Ctrl+Shift+Arrows`).
- **Mouse Capture vs. `Cmd+C` / Right-Click:** AppKit intercepts `Cmd+C` and right-click while mouse capture is active. Copy selections via **`Ctrl+C`**, hold **`Fn+drag`** → **`Cmd+C`**, or press **`Ctrl+G m`** (or `/:mouse off`, showing `mouse:off` in the status bar) for native drag selection + **`Cmd+C`**.
- **Clipboard Screenshots vs. Text:** Raw clipboard screenshots use **`Ctrl+V`**, whereas **`Cmd+V`** works via bracketed paste for text and copied/dragged image file paths.

---

## CLI & Headless Commands

```bash
# Interactive modes
grein [--sandbox] [--menu] [-p <PROFILE>]      # Auto-server TUI (default), sandbox, launch menu, or profile
grein daemon [start|stop|restart|status [--json]] [--socket <SOCKET>] [--db <DB>]
grein attach [--socket <SOCKET>]                 # Attach TUI client to running daemon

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

- [`CHANGELOG.md`](./CHANGELOG.md) — Release history and upgrade highlights (`v0.20.0`, `v0.19.0`, `v0.18.0`, `v0.17.0`, `v0.16.0`, `v0.15.0`, …)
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
