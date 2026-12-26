# Grein Keybindings Reference

> Complete, mode-by-mode reference for every shortcut, slash command, palette action, mouse gesture, and `:bind` customization option in **grein**.
> See also: [`README.md`](../README.md) · [`FEATURES.md`](./FEATURES.md) · [`ARCHITECTURE.md`](./ARCHITECTURE.md)

---

## Mode Model & Layout

**grein** operates with a strict 2-mode focus model between the right-hand workspace pane and the left-hand sidebar:

| Mode | Status Pill | Active Pane | Default Focus |
| :--- | :--- | :--- | :--- |
| **`WRITE`** | `WRITE · SHELL` or `WRITE · AGENT` | Embedded `>_` Terminal PTY or Agent `Composer` | Primary workspace input (`Ctrl+G manage · /:help` compact footer by default) |
| **`MANAGE`** | `MANAGE · GREIN`, `MANAGE · GROUP`, or `MANAGE · WORKTREES` | `ᛇ Grein` context tree (with `Group Overview` when a `Group` is active, showing `GROUP` pill if unfocused) or `⎇ Worktrees` list | Sidebar tree navigation & actions |
| **`INSPECT`** | `INSPECT · SUBAGENT` | Read-only Subagent Live Inspector (`READ-ONLY`, Composer disabled) | Subagent transcript viewport (`Esc`/`w` exits back to parent) |
| **`INSPECT`** | `INSPECT · TRACE` | Execution Waterfall & Compact Trace Inspector (right `Stage` pane; auto-mounts in `2×2` grid) | Trace waterfall & ~12-line drill-down card (`Esc`/`t` closes) |
| **`TOWER`** | `TOWER · LIVE` | Live Multi-Agent Control Tower (`StageViewId::ControlTower` in right `Stage` pane) | Fleet triage table & bottom command-preview strip (`Esc` closes) |
| **`RACE`** | `RACE · SCORECARD` | Fork-and-Race Scorecard (`StageViewId::RaceScorecard` in right `Stage` pane) | Parallel racer comparison, preflight status & armed resolution (`Esc` closes) |
| **`SNAPSHOTS`** | `SNAPSHOTS · TIMELINE` | Time-Travel Snapshots & Checkpoints (`StageViewId::Snapshots` in right `Stage` pane) | Checkpoint timeline, inline diff preview (`d`) & armed rewind/restore (`Esc` closes) |

> Running with `grein --sandbox` also adds a bold **`SANDBOX`** badge pill right after the mode pill; when attached to the global background server and the event stream drops, a **`disconnected · reconnecting`** (or **`reconnecting`** on narrow panes) badge appears while auto-reconnecting.

On startup, `TerminalGuard` / `TerminalSessionHost` resolves a `TerminalAdapter` via `TerminalRegistry` (from `$TERM_PROGRAM`, `$TERM`, multiplexer variables, or `$GREIN_TERMINAL`), enables raw mode, alternate screen, bracketed paste, mouse capture, and focus change, and runs a bounded Kitty Keyboard Protocol probe (`\x1b[?u\x1b[c`) so `Shift+Enter` and modified navigation chords are distinguished cleanly across terminals while Unix stdin runs through the pure-byte `TerminalInputDecoder`.

---

## 1. Global Gateway Keys

These bindings are evaluated in `WRITE` mode and also checked in `MANAGE` mode (`Ctrl+G` exits `MANAGE` back to `WRITE`, while `Ctrl+Shift+P` opens the centered fuzzy Command Palette globally from either mode).

On **macOS** and **Linux**, Grein avoids terminal-conflicting `Alt+1..9` and `Alt+Z/K/J/H/L` navigation defaults (all remain bindable via `:bind`) so Nordic/European `Option` symbols (`@`, `[`, `]`, `{`, `}`, `\`, `|`, `~`) and terminal shortcuts never collide—relying cleanly on `Shift+Arrows`, `Ctrl+G`, `Ctrl+Shift+P`, `Ctrl+O`, and `PageUp`/`PageDown`.

| Default Key | Action Name (`:bind`) | Scope & Behavior |
| :--- | :--- | :--- |
| `Ctrl+Shift+P` / `Alt+P` *(or `:` in `MANAGE`, `p` in `⎇ Worktrees`)* | `command_palette` | Open centered VS Code / Zed-style fuzzy **Command Palette** (`WRITE` & `MANAGE`) without un-zooming or changing pane focus. `Enter` executes the highlighted action or parameterized command; `Tab` completes commands & multi-level arguments. |
| `Ctrl+Shift+O` / `Alt+O` *(or `o` in `MANAGE`, `Ctrl+G o`, `:switch` / `:go`)* | `quick_switch` | Open global `fzf`-style **Quick-Switcher** across all Agents, `>_` Shells, and `Group` folders (`Enter` switches/focuses pinned split slots without duplicating; `Tab` or `Alt+Enter` toggles split pin via `PinSlotPickerModal`; leaves `Ctrl+O` intact). |
| `Ctrl+G` | `enter_manage_mode` | Toggle `WRITE` ↔ `MANAGE`. Opening `MANAGE` auto-unhides a zoomed sidebar (`sidebar_hidden = false`) and clears stale palette/filter/search sub-inputs; exiting `MANAGE` focuses the selected thread's `Composer` or `Terminal` (staying in `MANAGE` for `Group` folders, or returning to `ᛇ Grein` if in `⎇ Worktrees`). Combine as `Ctrl+G` then `1..9` to jump to a root thread, `Ctrl+G :` for the Command Palette, `Ctrl+G o` for Quick-Switcher, `Ctrl+G w` to cycle split pane focus (or enter `WRITE`), or `Ctrl+G z` / `Ctrl+G+z` to toggle sidebar zoom symmetrically. Cannot be unbound or left with zero bindings. |
| `Ctrl+G w` *(customizable via `focus_next_pane` / `focus_prev_pane`)* | `focus_next_pane` / `focus_prev_pane` | `focus_next_pane` and `focus_prev_pane` are unbound by default in `WRITE`. Pressing `Ctrl+G` then `w` (or `w` in `MANAGE · GREIN`) cycles focus across visible split panes (`Pinned` / `Active Stage`, skipping a de-mounted Stage in 3-pin layouts) and enters `WRITE`, or enters `WRITE` on the active thread when unsplit. |
| `Ctrl+Shift+↑/↓/←/→` (`Ctrl+Shift+Arrows`) | `focus_pane_up/down/left/right` | Move split focus geometrically in the chosen direction across visible split panes (`SplitDirection`: Up, Down, Left, Right). Users on Kitty/WezTerm can `:bind focus_pane_left alt+shift+left` etc. if preferred. |
| `Ctrl+G z` / `Ctrl+G+z` *(customizable via `toggle_zoom`)* | `toggle_zoom` | Unbound by default (`Alt+Z` removed to avoid collisions). `Ctrl+G` then `z` (or `Ctrl+Z`) toggles sidebar zoom symmetrically: it hides the sidebar and returns to `WRITE`, and when `Ctrl+G` just unhid a hidden sidebar, pressing `z`/`Ctrl+Z` immediately returns to `WRITE` while keeping the sidebar visible. |
| `Ctrl+O` | `toggle_cards` | Expand or collapse all tool-call and shell-execution cards in the active transcript and toggle the live plan checklist (`WRITE · AGENT` and `MANAGE`; passes straight through to the PTY in `WRITE · SHELL`). |
| `Ctrl+Shift+T` | `toggle_trace` | Toggle **`INSPECT · TRACE`** Execution Waterfall & Compact Trace Inspector in the right `Stage` pane (`WRITE` mode; also `t` in `MANAGE · GREIN` or `/:trace` / `/:trace close`). |
| `Ctrl+Shift+G` | `toggle_tower` | Toggle **`TOWER · LIVE`** Live Multi-Agent Control Tower in the right `Stage` pane (`WRITE` mode; also `c` in `MANAGE · GREIN` or `/:tower`). |
| `Ctrl+G 1..9` | *(built-in)* | Jump directly to depth-0 root thread `1..9` and immediately return to `WRITE`. |
| `PageUp` / `PageDown` *(customizable via `scroll_up` / `scroll_down`)* | `scroll_up` / `scroll_down` | Unbound by default (`Alt+K`/`Alt+J` removed to avoid collisions). `PageUp`/`PageDown` scroll transcripts (`WRITE · AGENT`) and previews (`MANAGE`), while `Ctrl+U/D/B/F` scroll right-pane previews in `MANAGE` (`WRITE · SHELL` forwards `PageUp`/`PageDown` to the PTY). |
| `Shift+↑` / `Shift+↓` | `tree_up` / `tree_down` | Step to the previous or next sibling thread at the current `parent_thread_id` depth (wraps around) and switch `sidebar_view` to `ᛇ Grein` (`prev_sibling`/`next_sibling` are unbound by default). |
| `Shift+←` | `tree_parent` | Ascend to the active thread's `parent_thread_id`. Records the current thread as `last_visited_child` on that parent so `Shift+→` returns to it. |
| `Shift+→` | `tree_child` | Descend into the active thread's `last_visited_child` (if still valid) or first direct child, and automatically unfold any collapsed ancestor subtrees. |

### `alternate_screen` PTY Passthrough

When `FocusedPane::Terminal` is active on a live PTY running an alternate-screen TUI (`nvim`, `vim`, `tmux`, `helix`, `lazygit`, `htop`, `less`), `active_pty_is_alt_screen()` becomes `true`. Grein automatically passes `TreeUp`/`TreeDown`/`TreeParent`/`TreeChild` (`Shift+↑/↓/←/→`) and any custom `scroll_up`/`scroll_down`/`prev_sibling`/`next_sibling` bindings straight through to the PTY instead of intercepting them. `Ctrl+G` (`enter_manage_mode`) and `Ctrl+Shift+P` (`command_palette`) remain active as Grein gateways.

---

## 2. `WRITE` Mode — Agent Composer (`WRITE · AGENT`)

When an Agent thread is active and focused, keystrokes first pass through active modals, global gateway bindings, the `/:worktree ` popup (if open), `Ctrl+C` / `Esc`, and active inline autocomplete controls before reaching the multiline readline editor.

### Submit, Cancel & Multiline Navigation

| Key | Behavior |
| :--- | :--- |
| `Enter` | Submit prompt (or append to the **Queued Strip** above Composer without interleaving while the active agent is busy), `/:<cmd>` Grein command, ACP `/<cmd>`, or `!command` inline shell execution |
| `Ctrl+Enter` | Steer busy agent: cancel the active turn and send the prompt immediately (or resume a paused queue when empty); **inserts a newline when idle** |
| `Shift+Enter`, `Ctrl+J`, `Alt+Enter` | Insert newline without submitting |
| `↑` / `↓` | On an empty Composer when queued prompts exist, `↑` pops the latest queued item back into Composer for editing; otherwise move cursor up/down across wrapped visual lines (`composer_desired_col`) or, on the top (`↑`) / bottom (`↓`) visual row, cycle sent prompts, `/:cmd`, `!cmd`, and `/cmd` history while stashing and restoring your live draft |
| `PageUp` / `PageDown` | Scroll active thread transcript up/down (`±10` lines, without `Shift`) |
| `Ctrl+C` | Copies active selection **only** if it belongs to the currently focused pane/slot (`Ctrl+Shift+C` copies any selection across panes); otherwise cancels the active turn if busy (`streaming`/`executing`/`thinking`/`connecting`/`waiting`) with a scoped timed `Cancelling [<scope>]: "<preview>"` notice, `⊘ Cancelled · X.Xs` transcript marker, and `⊘ Cancelled [<thread>]` toast while **pausing the turn queue** (resume with `/:resume-queue`); otherwise clears non-empty input buffer or pending image attachments; if empty, displays hint (`Use /:quit (or :q) to exit`) |
| `Esc` | Close active `/:worktree ` or `/` command popup if open, or dismiss inline ghost-text completion if visible; else cancel active turn if busy with the same scoped `Cancelling [<scope>]: "<preview>"` notice and queue pause; else clear active right-pane mouse selection |

### Readline Editing, Clipboard Text & Image Paste

| Key | Behavior |
| :--- | :--- |
| `Ctrl+A` / `Home` | Move to start of current line |
| `Ctrl+E` / `End` | Dismiss ghost-text completion if visible (`Ctrl+E`); otherwise move to end of current line |
| `Ctrl+B` / `Ctrl+F` | Move backward / forward one character (`←` / `→` also move one char) |
| `Alt+B` / `Ctrl+←` / `Alt+←` | Move backward to previous word boundary |
| `Alt+F` / `Ctrl+→` / `Alt+→` | Move forward to next word boundary |
| `Backspace` / `Ctrl+D` / `Del` | Delete character backward (`Backspace`; pops last pending image attachment when input buffer is empty) or forward (`Ctrl+D` / `Del`) |
| `Ctrl+W` / `Alt+Backspace` | Kill previous word into the Composer `kill_ring` |
| `Alt+D` / `Ctrl+Del` / `Alt+Del` | Kill next word into the Composer `kill_ring` |
| `Ctrl+U` | Clear pending image attachments if input buffer is empty; otherwise kill from cursor to start of line (or join with previous line if already at line start) |
| `Ctrl+K` | Kill from cursor to end of line (or join with next line if already at line end) |
| `Ctrl+Y` | Accept ghost-text completion if visible; otherwise yank `kill_ring` at cursor |
| `Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V` / Bracketed paste | Attach a clipboard image **first** (or paste local image file path drops `'...'` / `file://` / `~/...`) as `[img N · PNG · XKB]`, falling back to text paste (`\r\n`/`\r` -> `\n`) via `pbpaste`, `wl-paste --type text/plain`, `xclip`/`xsel`, or WSL `powershell.exe` (`Alt+V` / `Option+V` avoids terminal `Ctrl+V` interception on Windows Terminal/WSL & macOS) |
| `Shift+Tab` (`BackTab`) | Cycle next inline completion when ghost text is visible; otherwise cycle the active agent's ACP `mode` config option |
| `AltGr` (`Ctrl+Alt+char`) | Inserts non-control UTF-8 characters directly (for example Swedish `@ £ $ { } [ ] \ \| ~ € µ`) |

### `!command` Inline Shell Prefix

Prefixing a `WRITE · AGENT` (`Composer`) submission with `!` (for example `!cargo test` or `!git status -sb`) runs the command via `PtyShellExecutor` and renders a collapsible `ShellExecution` transcript card without leaving `WRITE · AGENT`:

- **PTY, `GREIN_BANG=1`, `shellrc` & Interactive Shell:** Executes via the user's configured `$SHELL -c` (falling back to `/bin/sh`) inside a `40×120` PTY session with `GREIN=1`, `GREIN_BANG=1`, your terminal's `PATH`, full `$SHELL` syntax, and color TTY detection (without breaking downstream pipes via `CLICOLOR_FORCE`). Automatically sources `~/.config/grein/shellrc` (`$XDG_CONFIG_HOME/grein/shellrc`, or custom `("ui", "bang_shell_rc")`) when present; enabling **`Interactive shell for ! commands`** in `Settings` runs `zsh -i +m -o no_zle -c` when `$SHELL` is `zsh`.
- **Non-Interactive I/O Guardrails:** Binds `stdin` to `/dev/null` and detaches `/dev/tty` via `setsid` so commands never hang on hidden terminal prompts.
- **Stateless in Thread `cwd`:** Each `!command` invocation is **stateless** in the thread's `cwd` (`cd` and shell variables do not persist across runs). Use `/:cd <path>` or `/:wt` (`/:worktree`) to switch directories, or open a `>_` embedded terminal tab with `s` in `MANAGE` (or `/:term` / `/:term --root`) for persistent stateful shells or interactive TUIs.
- **Timeouts, Truncation & Card Controls:** Enforces a **30 s** process-group timeout (terminating child pipelines cleanly and surfacing a timeout notice in `stderr`), a **64 KiB per-stream** truncation cap (`stdout` and `stderr`), and collapsing/expanding cards via `Ctrl+O` (`WRITE · AGENT` / `MANAGE`).

### `/:worktree ` & `/:wt ` Popup

Typing `/:wt ` or `/:worktree ` (single-line) opens the floating **Worktrees** selector directly above the Composer, prioritizing worktrees from the active repository:

| Key | Behavior |
| :--- | :--- |
| `↓` / `↑` / `Shift+Tab` | Cycle through `+ New isolated worktree` and discovered worktrees |
| `Tab` | Insert `/:worktree <path>` (or `/:worktree`) into Composer and close popup |
| `Enter` | Immediately allocate a new worktree (`EnsureThreadWorktree`) or switch the active thread to the selected worktree (`SwitchThreadWorktree`) |
| `Esc` | Dismiss the popup |

### Floating `/`, `/:`, and `!` Autocomplete Popup

Typing `/:`, `/`, or `!` at the start of Composer opens a floating autocomplete popup directly above the Composer listing Grein `/:<cmd>` commands (`/:`), active ACP `available_commands` (`/`), or `!cmd` `$PATH` executables, shell builtins, recent `!` commands, and live `~/` / `./` / `../` / `/` filesystem paths (`!`):

| Key | Behavior |
| :--- | :--- |
| `↑` / `↓`, `Ctrl+P` / `Ctrl+N` | Move selection up / down through matching commands or paths |
| `Tab` / `→` | Complete the highlighted item (`/` directories in `!cmd` drill down in place inside the popup) |
| `Enter` | Execute the highlighted command or submit the `!cmd` input |
| `Esc` | Dismiss the floating autocomplete popup |

### Two-Tier Context-Aware Inline Ghost-Text Autocomplete (`CompletionMode`)

When `composer_autocomplete` is enabled (default `on`), **grein** evaluates up to 12 ranked ghost-text suggestions at the cursor via `AutocompleteFactory::for_mode(CompletionMode)`:

1. **Tier 1 (`SlashOrWorkspace`):** `/:<cmd>` Grein commands (`GreinCommandProvider`), ACP `available_commands` (`AgentSlashProvider`), `!cmd` `$PATH` executables/builtins and `~/...`/`./...`/`../...`/`/` paths (`ShellPathProvider`), plus `@`-prefixed workspace paths/basenames (`<= 5,000` files) and Git branches, and explicit `~`, `~/`, `./`, `../` filesystem paths (`WorkspaceAndFsProvider`).
2. **Tier 2 (`TranscriptOrHistory`):** Col-0 full-line recent prompt recall (`PromptHistoryProvider`, restricting word splitting to `Shell` mode) and cached identifiers from the active transcript (`TranscriptSymbolProvider`, last 256 KB).
3. **Tier 3 (`DictionaryWord`):** Binary-searched **6,878-word** English & software engineering wordlist (`EnglishDictionaryProvider`, `>= 3` ASCII alphabetic chars, preserving `lowercase`, `Title`, or `UPPERCASE`).

| Default Key | Action Name (`:bind`) | Behavior |
| :--- | :--- | :--- |
| `Tab` / `Ctrl+Y` | `accept_completion` | Insert active ghost-text suffix at cursor |
| `Shift+Tab` / `Ctrl+N` | `next_completion` | Cycle to next completion match when popup is visible (otherwise `Shift+Tab` cycles agent ACP `mode`) |
| `Ctrl+P` | `prev_completion` | Cycle to previous completion match |
| `Ctrl+E` | `dismiss_completion` | Dismiss ghost text until next edit |

Toggle and persist autocomplete with `/:autocomplete [on|off|status]` or `:autocomplete`.

---

## 3. `WRITE` Mode — Embedded `>_` Terminal (`WRITE · SHELL`)

Embedded terminal sessions spawn `$SHELL` (falling back to `/bin/sh`) with `GREIN=1`, `TERM=xterm-256color`, `COLORTERM=truecolor`, `IXON` cleared on the slave PTY (`disable_pty_ixon` so `Ctrl+S` never freezes output), and inherited multiplexer environment variables (`TMUX`, `TMUX_PANE`, `KITTY_WINDOW_ID`, `ZELLIJ`, `WEZTERM_PANE`, etc.) scrubbed cleanly.

### Live PTY Key Handling & Allowlist

While the PTY child process is running:

- **Intercept Allowlist:** Only active `write` keymap chords (defaults: `Ctrl+G`, `Ctrl+Shift+P`, `Ctrl+Shift+O`, `Ctrl+Shift+T`, `Ctrl+Shift+↑/↓/←/→`, and `Shift+↑/↓/←/→`, minus `Ctrl+O` and the `alternate_screen` passthrough set when applicable) are intercepted by Grein.
- **Native Shell Passthrough:** `Tab`, `Shift+Tab`, `PageUp`, `PageDown`, `Ctrl+O`, `Ctrl+S`, `Ctrl+Y`, `Ctrl+N`, `Ctrl+P`, `Ctrl+E`, `Ctrl+T`, `Ctrl+Q`, `Ctrl+F`, `Ctrl+C`, `Esc`, `?`, and all `F1..F12`/navigation keys pass straight to `vt_input::encode_key_event` (respecting `application_cursor` `CSI`/`SS3` mode, sending `\x1b[5~` / `\x1b[6~` for `PageUp` / `PageDown`). Embedded PTYs scrub `COLUMNS`/`LINES` and multiplexer env vars and emulate `CSI F/E/s/u/?1047/?1048`, `CSI 3 J`, `CSI ?2026` synchronized output, and `\r` overwrites cleanly.
- **Swedish & International `AltGr`:** Printable non-control, non-ASCII-alphabetic characters arriving with `CONTROL | ALT` (such as `@`, `£`, `$`, `{`, `}`, `[`, `]`, `\`, `|`, `~`, `€`, `µ`) encode directly as raw UTF-8 bytes instead of being mangled into `Esc+Ctrl` sequences.
- **`Ctrl+V` Raw `\x16` Preservation vs. `Cmd+V` / Bracketed Paste:** `FocusedPane::Terminal` does **not** intercept `Ctrl+V` as a clipboard paste shortcut; it forwards raw `0x16` (`\x16`) to the PTY so shell `quoted-insert` and Vim visual-block mode work natively. Paste into a live PTY using `Cmd+V` (`SUPER+V`), terminal bracketed paste (`\x1b[200~...\x1b[201~`), or middle-click.

### Exited PTY Controls

When the shell exits (`✓ exit 0`, `✗ exit <code>`, or `✓ exited` in the pane header and status bar):

| Key | Behavior |
| :--- | :--- |
| `Enter` | Restart the PTY in the thread's persisted `cwd` at the current pane dimensions |
| `Esc` | Switch focus to `MANAGE` (`FocusedPane::Tree`) |
| `Ctrl+G` | Toggle to `MANAGE` (`FocusedPane::Tree`) |

---

## 4. `MANAGE` Mode — `ᛇ Grein` & `⎇ Worktrees` Sidebars

Pressing `Tab` in `MANAGE` mode toggles between `ᛇ Grein` (`MANAGE · GREIN`) and `⎇ Worktrees` (`MANAGE · WORKTREES`).

### Shared `MANAGE` Keys (Both Views)

| Key | Behavior |
| :--- | :--- |
| `Tab` | Switch sidebar view: `ᛇ Grein` ↔ `⎇ Worktrees` |
| `Ctrl+G` | Return to `WRITE` mode (also switches `⎇ Worktrees` back to `ᛇ Grein`) |
| `z` / `Ctrl+Z` | Toggle sidebar zoom symmetrically (`z`/`Ctrl+Z` hides sidebar and returns to `WRITE`; if `Ctrl+G` just unhid a zoomed sidebar, immediate `z`/`Ctrl+Z` keeps it visible and returns to `WRITE`) |
| `1` … `9` | Jump directly to depth-0 root `1..9`, switch to `ᛇ Grein`, and return to `WRITE` (`Ctrl+G 1..9`; out-of-range digits are no-ops; `Group` roots keep focus in `MANAGE`; text inputs still receive digits) |
| `Ctrl+U` / `Ctrl+D`, `PageUp` / `PageDown` | Scroll right-pane preview up/down half-page (transcript / `⎇ Diff`, or `±5` PTY scrollback rows) |
| `Ctrl+B` / `Ctrl+F` | Scroll right-pane preview up/down full-page (transcript / `⎇ Diff`, or `±10` PTY scrollback rows) |
| `:` *(and `p` in `⎇ Worktrees`)* | Open centered fuzzy **Command Palette** (`:` in both views; `p` opens Command Palette in `⎇ Worktrees`, while `p` pins/unpins split panes in `ᛇ Grein`) |
| `o` | Open global `fzf`-style **Quick-Switcher** (`Ctrl+G o` from `WRITE`; works in both `ᛇ Grein` and `⎇ Worktrees`) |
| `m` | Toggle terminal mouse capture on/off (`Ctrl+G m` from `WRITE`; works in both `ᛇ Grein` and `⎇ Worktrees`, persisted under `ui.mouse_capture`, showing `mouse:off` in the footer when off) |
| `?` | Open Help modal |
| `Ctrl+C` | Quit TUI (cleanly detaches without killing running sessions when attached to the background server; in `--sandbox`, opens confirmation modal if live terminals or busy agent turns are active). You can also exit with `:q` / `/:quit` from command mode |

### `ᛇ Grein` Sidebar Keys

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` | Move selection down / up (requests PTY snapshot when selecting a terminal) |
| `h` / `←` | Fold selected unfolded parent node, or jump selection to parent node/thread (including from virtual `◈` subagent and `▸ ◈` group rows) |
| `l` / `→` | Unfold selected folded node (or toggle `▸ ◈` subagent group), or step into its first child |
| `Ctrl+P` / `[` and `Ctrl+N` / `]` | Step to previous (`Ctrl+P` / `[`) or next (`Ctrl+N` / `]`) sibling thread at the current `parent_thread_id` depth while staying in `MANAGE · GREIN` |
| `Space` | Toggle subtree collapse/expand on selected node (or expand/collapse `▸ ◈ N completed` / `▸ ◈ +N older` subagent groups) |
| `H` / `L` | Collapse all (`H`) or expand all (`L`) parent branches |
| `J` / `K` | Jump to next (`J`) or previous (`K`) depth-0 root thread |
| `gg` / `G` | Jump to first (`gg`) or last (`G`) visible item in tree |
| `Enter` | Switch to selected thread and enter `WRITE` mode (or activate selected heading anchor). On a `Group`: activates it while keeping focus in `MANAGE`, or toggles fold if already active. On a virtual `◈` subagent row: opens the **Read-Only Live Inspector** (`READ-ONLY`, Composer disabled, live `session.subagent_transcript` tail or status card; composes into `1/4` `Stage` in 3-pin splits). On `▸ ◈`: toggles group fold |
| `Esc` | Clear active `/` transcript search if present; exit Read-Only Live Inspector back to parent/active focus; otherwise activate selected node into `WRITE` mode |
| `a` | Spawn a sibling Agent thread inheriting the selected thread's `parent_thread_id` and `cwd` (or a child Agent inside a selected `Group`; guarded on virtual `◈` subagent rows) |
| `f` | Fork a child Agent branch under the selected thread (or create a child Agent inside a selected `Group`; guarded on virtual `◈` subagent rows) |
| `s` | Spawn a sibling `>_` Terminal inheriting the selected thread's `parent_thread_id` and `cwd` (or a child `>_` Terminal inside a selected `Group`; guarded on virtual `◈` subagent rows) |
| `p` | Pin selected Agent or Shell thread into a split pane via the visual **Pin Slot Picker** modal (up to 3 pinned panes + 1 Active Stage), or unpin it if already pinned (`Group` folders and virtual `◈` subagent rows cannot be pinned) |
| `t` | Toggle **`INSPECT · TRACE`** Execution Waterfall & Compact Trace Inspector for the selected thread in the right `Stage` pane (auto-mounting `Stage` in 3-pin `2×2` grids) |
| `c` | Toggle **`TOWER · LIVE`** Live Multi-Agent Control Tower in the right `Stage` pane (`Ctrl+Shift+G` in `WRITE`, `/:tower`) |
| `o` | Open global `fzf`-style **Quick-Switcher** across threads, shells & groups (`Ctrl+G o` from `WRITE`) |
| `w` | Cycle focus to the next split pane (`Pinned` / `Active Stage`) and enter `WRITE` (or enter `WRITE` on the active thread when unsplit; `Ctrl+G w` from `WRITE`) |
| `/` | Open forward transcript search (`n` next match, `N` prev match, `Esc` clear) |
| `r` | Begin inline `Rename:` prompt (empty input clears custom name back to auto context; guarded on virtual `◈` subagent rows) |
| `d` | Prompt to delete selected context (`PendingThreadDelete`, blocked if only 1 context remains; guarded on virtual `◈` subagent rows) |
| Palette / `/:<cmd>` | Infrequent actions live in `Ctrl+Shift+P` / `:` (and `/:<cmd>`): `:pin`, `:unpin`, `:unpin-all`, `:group` (folder), `:agent` (`Select Agent`), `:profile` (`Select Profile`), `:term --root`, `:worktree`, `:join`, `:copy`, plus global `Ctrl+O` (cards). Mutating palette commands (`:pin`, `:unpin`, `:fork`, `:rename`, `:delete`, `:join`, `:clear`) show `"Subagent rows are read-only — select a thread first"` on virtual `◈` rows |

> **Virtual `◈` Subagent Tree & Read-Only Inspector Notes:**
> - Active and recent retained subagents (`◈ ● <role>`, `◈ ✓ <role>`, `◈ ✗ <role>`) are strictly in-memory virtual rows (zero SQLite persistence) and do not consume `1..9` root shortcuts.
> - Pinned/focused parents (including while inspecting a subagent) show all `Running` + up to `8` recent completed/failed subagents inline (`▸ ◈ +N older`); background parents fold completed ones behind `▸ ◈ N completed`.
> - Inside the Read-Only Live Inspector, scrolling up (`PgUp`/`Ctrl+U`/`Ctrl+B`/wheel) pauses sticky-bottom auto-follow, while `End`/`G` jumps to the bottom and resumes auto-follow.

### Live Multi-Agent Control Tower (`TOWER · LIVE`)

Toggle `TOWER · LIVE` in the right `Stage` pane with `Ctrl+Shift+G` (`WRITE`), `c` (`MANAGE · GREIN`), or `/:tower` (`:tower`, `/:tower close`). Can be selectively disabled at startup via `disabled_stage_views`.

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` | Move selection down / up across urgency-sorted fleet rows (updating the mandatory bottom command-preview strip) |
| `Enter` *(or double-click)* | Jump to the selected thread (focusing its pinned split slot or opening it on `Stage`) |
| `y` / `a` (`s`) / `n` | Triage selected row's pending permission (`y` allow once, `a` or `s` allow session, `n` deny); guarded profiles (`prompt_on_enter`) arm first and execute on pressing the same key a second time (`Esc` cancels arming) |
| `t` / `d` / `p` / `x` | Open `INSPECT · TRACE` (`t`), view diff (`d`), pin into split (`p`), or cancel active turn (`x`) on selected row |
| `f` / `g` / `r` | Cycle filter (`All` → `Attention` → `Active`), toggle scope (`Workspace` ↔ `Group`), or refresh (`r`) |
| `Esc` / `q` / `c` | Cancel armed protected-profile confirmation if active (`Esc`), otherwise close `TOWER · LIVE` |

### Fork-and-Race Scorecard (`RACE · SCORECARD`)

Launch parallel isolated races with `/:race` (`:race` in the Command Palette) and inspect/resolve results in `RACE · SCORECARD` in the right `Stage` pane (can be disabled at startup via `disabled_stage_views = "race"`):

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` *(or click)* | Move selection across racer slots (`#1`, `#2`, `#3`) |
| `Enter` | Jump to the selected racer thread (`WRITE · AGENT` or pinned split slot) |
| `a` / `o` / `s` | Arm winner resolution on the selected racer (`a` Apply 3-way onto base branch, `o` Adopt winning branch, `s` Keep worktree) |
| `x` | Arm cancellation of an active race |
| `y` / `n` *(or `Esc`)* | Confirm (`y`) or disarm (`n` / `Esc`) the armed resolution or cancellation strip |
| `d` / `t` | Open worktree diff preview (`d`) or `INSPECT · TRACE` (`t`) for the selected racer |
| `Esc` / `q` | Disarm pending confirmation if active, otherwise close `RACE · SCORECARD` |

### Time-Travel Snapshots (`SNAPSHOTS · TIMELINE`)

Open the thread checkpoint timeline in the right `Stage` pane with `/:snapshots` (`:snapshots`, `s` in `INSPECT · TRACE`, or `/:snapshots close`; can be disabled at startup via `disabled_stage_views = "snapshots"`), and save manual checkpoints anytime via `/:checkpoint [label]` (`:checkpoint`):

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` *(or click)* | Move selection across captured checkpoints (`Turn`, `Edit`, `Manual`, `Safety`, `Fork`) |
| `Home` / `End` | Jump to newest (`Home`) or oldest (`End`) checkpoint |
| `s` | Capture a new manual checkpoint (`CreateSnapshot`) |
| `p` | Toggle `📌` pin protection (pinned checkpoints are excluded from auto-pruning) |
| `d` | Toggle inline colorized diff preview vs current workspace (`DiffSnapshot`; double-click also toggles) |
| `Ctrl+U` / `Ctrl+D`, `Ctrl+B` / `Ctrl+F`, `PgUp` / `PgDn` | Scroll checkpoint list (or inline diff preview when open) |
| `f` *(or `Enter`)* | Arm **Rewind & Fork** from the selected checkpoint into a new child branch |
| `r` | Arm **In-Place File Restore** (automatically captures a `Safety` checkpoint first) |
| `R` | Arm **Restore Files + Conversation** (rewinds workspace files and conversation head) |
| `y` / `n` *(or `Esc`)* | Confirm (`y`) or disarm (`n` / `Esc`) the armed confirmation strip |
| `Esc` / `q` | Disarm pending confirmation if active, close inline diff if open (`Esc`), or close `SNAPSHOTS · TIMELINE` |

### Execution Waterfall & Compact Trace Inspector (`INSPECT · TRACE`)

Toggle `INSPECT · TRACE` in the right `Stage` pane with `t` (`MANAGE · GREIN`), `Ctrl+Shift+T` (`WRITE`), or `/:trace` / `/:trace close`. Turns for the active thread group with proportional latency bars, `in / out` token counts, collapsed 1-line subagent rollups (`Read(3) · Edit(2) ✓`), `⟲` checkpoint badges on turns/tools, and bounded SQLite retention (latest 50 turns / 5,000 spans per thread).

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` | Move selection down / up across turns, tool/wait spans, and collapsed subagent rollups |
| `←` / `h` and `→` / `l` | Collapse (`←`/`h`) or expand (`→`/`l`) turn groups, tool/wait children, and subagent rollups |
| `Enter` | Toggle a compact ~12-line drill-down card for the selected span (with `"Checkpoint:"` details & clickable `file://` path links) |
| `y` / `c` | Copy the selected span's full raw detail to the clipboard |
| `f` | Rewind & Fork directly from the checkpoint attached to the selected turn or tool span |
| `s` | Open `SNAPSHOTS · TIMELINE` for the traced thread |
| `g` | Jump to `INSPECT · SUBAGENT` when on a subagent (or subagent-child) row, or close `INSPECT · TRACE` back to the transcript on non-subagent rows |
| `e` | Export the thread's spans locally in `grein.span/v1` NDJSON format (equivalent to `/:trace export [path]`) |
| `t` / `Esc` | Close `INSPECT · TRACE` (`/:trace close`) and return to the previous view |

### `⎇ Worktrees` Sidebar & Live `⎇ Diff` Preview Keys

The `⎇ Worktrees` view displays discovered worktrees grouped by repository (with the active repository and `(primary)` pinned first), a synced `Target: <thread> · <M> repos · <N> wt` footer, and a live colorized `⎇ Diff` preview in the right pane (`Repo:`, `Path:`, `Attached:`, and up to 400 lines of `git status` + `git diff HEAD`, or shadow directory diff).

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` | Move selection down / up and refresh `⎇ Diff` preview |
| `gg` / `G` | Jump to first (`gg`) or last (`G`) visible row |
| `Space` | Toggle fold of the current repository group (from header or entry) |
| `h` / `←` | Fold expanded repository header, or jump from worktree entry up to its repository header |
| `l` / `→` | Unfold collapsed repository header, or step into its first worktree entry |
| `H` / `L` | Collapse all (`H`) or expand all (`L`) repository groups |
| `Enter` | On worktree entry: attach active thread (`SwitchThreadWorktree`) and return to `ᛇ Grein` in `WRITE` mode (guarded when a `Group` is active). On repo header: toggle fold |
| `n` | Create a `[n]ew` fresh root Agent thread in the selected worktree's path and return to `ᛇ Grein` in `WRITE · AGENT` |
| `s` | Spawn a child `>_` Terminal under the active thread in the selected worktree's path and return to `ᛇ Grein` in `WRITE · SHELL` (use `:term --root` or `/:term --root` for a root shell, `:worktree` to allocate, `:prune` to prune, `:copy` for paths) |
| `r` | Refresh worktree discovery list and force-reload `⎇ Diff` preview |
| `p` / `:` | Open centered fuzzy **Command Palette** |
| `d` | Prompt to delete selected non-primary worktree (`PendingWorktreeDelete`; refuses `(primary)`, prompts force-delete if dirty, resets attached threads to repo root) |
| `/` | Activate live worktree filter bar (`Enter`/`↑`/`↓` lock filter, `Esc`/`Ctrl+C` clear & exit, `Ctrl+V` paste) |
| `Esc` | Clear non-empty filter query, or return to `ᛇ Grein` in `WRITE` mode |

---

## 5. Mouse Selection, Copy & Paste

Mouse events are handled when no modal is open (`Permission`, `SessionPicker`, `ShowHelp`, and `Themes | Colors | Settings` intercept wheel scrolling, and `Themes | Colors | Settings` also handles tab/item left & right clicks). In Split Screen Mode, clicks, wheel scrolling, and drag/word/line selections target and clamp strictly to the split pane under the cursor (a plain left-click without dragging switches focus to the clicked pane, while drag selections defer focus changes so selection highlights never jump mid-drag).

| Gesture | Target Pane | Behavior |
| :--- | :--- | :--- |
| **Left click** | Sidebar (`Tree`) | Focus `MANAGE`, select clicked thread/worktree row, and load PTY snapshot / diff preview |
| **Left click** | `Composer` | Focus `WRITE · AGENT` (`Composer`) and clear pane selection |
| **Left click** | Markdown / bare URL (`Transcript`, `SubagentInspector`, `TraceInspector`, `/btw`) | Plain single left-click (`modifiers == NONE`, `click_count == 1`, non-drag) opens bare `http://`/`https://` URLs and Markdown `[label](url)` links (`http://`, `https://`, `mailto:`, `file://`); dragging, `Shift`/`Ctrl`/`Alt` clicks, and double/triple clicks select cleanly without triggering links. On **Ghostty, Kitty, WezTerm, iTerm2, Alacritty**, `Osc8Backend` also emits native `\x1b]8;;` hyperlinks for `Cmd+click` / hover |
| **Left click** | **Queued Strip** (above `Composer`) | Clicking the `[Resume]` pill resumes draining a paused turn queue; clicking a queued prompt recalls it back into `Composer` for editing and removes it from the turn queue |
| **Left drag** | Right pane (`Transcript`, `Terminal`, `WorktreeDiff`) | Pane-scoped cell highlight clamped strictly inside `right_inner` (zero sidebar or `│` border bleed). Freezes a live PTY snapshot during drag, snaps wide CJK/emoji cells, strips trailing spaces, rejoins soft-wrapped lines, defers split focus changes during drag, and displays a transient bottom-bar copy hint (`Selection active · Ctrl+Shift+C / Right-click copy · Esc clear` on Standard, `Selection active · Cmd+C / Right-click copy · Esc clear` on macOS). Copy explicitly via `Ctrl+Shift+C` (any pane), `Ctrl+C` (focused pane/slot only), or right-click |
| **Double-click** | Right pane | Select word run (`alphanumeric`/`_`, whitespace, or symbol run) (`400 ms` click window) |
| **Triple-click** | Right pane | Select logical line (or wrapped Markdown table cell) |
| **Right-click / `Ctrl+Shift+C` / `Ctrl+C` / `Cmd+C`** | Active selection | Copy the active pane selection (`App::copy_active_selection`) with `150 ms` `theme.success` copy flash (`Ctrl+Shift+C` copies any copyable selection regardless of split slot or sidebar focus; plain `Ctrl+C` copies **only** when the active selection belongs to the currently focused pane/slot, otherwise cancelling a busy turn or clearing input. On Apple `Terminal.app`, `Cmd+C` is intercepted by macOS unless you disable mouse capture via `:mouse off` or drag natively with `Fn+drag` / `Option+drag`) |
| **`Shift+click/drag` or `Alt+click/drag`** | Live `Terminal` PTY | Bypasses `vt100` PTY mouse forwarding (`pty_screens` `mouse_protocol_mode`) so pane-scoped Grein selection always works inside `nvim`, `htop`, or `tmux` |
| **Mouse wheel** | Right pane / Sidebar / Help | Scrolls `±3` lines in `Transcript`, `Terminal` scrollback, `WorktreeDiff`, or Help modal; steps selection `±1` row in `MANAGE` sidebar |
| **Middle-click** | `Composer` / `Terminal` / Split pane / global | Reads X11/Wayland primary selection (`read_primary`), falling back to clipboard (`read_clipboard`), and pastes into the focused input (`Terminal` click focuses `Terminal`; `Composer` click focuses `Composer`; in Split Screen Mode, middle-clicking a split pane focuses the clicked split slot first) |

### Clipboard, Mouse Capture (`:mouse`) & Copy Commands

- **Runtime Mouse Capture (`Ctrl+G m`, `:mouse [on|off]` & `Settings` → `Mouse capture`):** Toggle terminal mouse capture live via `Ctrl+G m` (`m` in `MANAGE`), `:mouse` / `/:mouse [on|off]`, or the `Mouse capture` checkbox in `Settings` (persisted in `grein.db` under `ui.mouse_capture`). When disabled, a subtle `mouse:off` indicator appears in the bottom status bar and native terminal drag selection + native `Cmd+C` work without holding `Fn` (on Apple `Terminal.app`, `Fn+drag` also selects natively while mouse capture is on).
- **Text & Image Backends (`ChainedClipboardDriver` & `clipboard_image.rs`):** Text copy tries `pbcopy` (macOS), `wl-copy` → `xclip` → `xsel` (Wayland), or `xclip` → `xsel` (X11), plus WSL `clip.exe` / `powershell.exe` fallback, with automatic `OSC 52` fallback (`\x1bPtmux;...\x1b\\` under `tmux`, skipped on terminals whose provider sets `osc52_clipboard: false` such as Apple `Terminal.app`). Image paste (`Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V`, empty bracketed paste, or dragged local image path in Composer) checks images before text via `pngpaste` → `osascript` (macOS), `wl-paste --no-newline` (Wayland), `xclip` (X11), and WSL `powershell.exe` (`GetImage()` + `GetFileDropList()`, continuing past empty/disconnected WSLg Wayland/X11 sockets and detecting `/proc/sys/kernel/osrelease` when WSL env vars are unset) for `image/png`, `image/jpeg`, `image/webp`, `image/gif`, `image/bmp`, and `image/tiff` up to **10 MiB** (non-LLM formats fall back to staged disk attachments).
- **Keyboard Copy:** `/:copy` (`:copy`) copies the latest assistant reply or PTY screen; `/:copy code` copies the last fenced code block; `/:copy all` copies the full transcript; `Ctrl+G z` / `:zoom` (`/:zoom`) hides the sidebar (`copy zoom`) for distraction-free copying.

---

## 6. Composer `/:<cmd>`, `:` Palette, Modals & `:bind` Customization

### Composer `/:<cmd>` vs. ACP `/<cmd>` & Centered Command Palette (`Ctrl+Shift+P` / `:` / `p` in Worktrees)

In **`WRITE · AGENT` (Composer)**, **all** Grein commands strictly require the **`/:<cmd>`** prefix (`/:clear`, `/:resume`, `/:conversation`, `/:btw`, `/:ask`, `/:model`, etc.), while **all** bare **`/<cmd>`** submissions (`/clear`, `/resume`, `/btw`, `/ask`, `/help`, `/compact`, `/review`, `/cost`, etc.) forward directly to the active ACP agent without local interception. *(Narrow `agy`-only exception: when `usage` is not advertised by ACP on an `agy` thread, exact bare `/usage` routes locally to `/:usage` to avoid spending LLM tokens.)* Pressing **`Ctrl+Shift+P`**, **`:`** (in `MANAGE`), or **`p`** (in `⎇ Worktrees`) opens the centered VS Code / Zed-style fuzzy **Command Palette** (`palette_modal.rs`) without hiding or shifting pane focus, showing categories and live `:bind` shortcuts side-by-side. Both Composer `/:` and the Command Palette share `command_registry.rs` with multi-level `Tab` argument completion for 1+ char prefixes (for example `/:profile d` + `Tab` -> `/:profile default`, `/:profile default d` + `Tab` -> `default`).

| Composer (`/:<cmd>`) | `MANAGE` Palette & Aliases | Arguments & Effect |
| :--- | :--- | :--- |
| `/:help` | `/:?`, `:help` | Open Help modal with live `/` fuzzy filter |
| `/:zoom` | `:zoom` | Toggle sidebar zoom (`Ctrl+G z`) |
| `/:pin` | `:pin` | `[thread\|1..4]` — Open **Pin Slot Picker** modal for active/selected thread, or pass `[1..4]` (optionally after `[thread]`) to pin directly into that slot (max 3 pinned Agent or Shell panes) |
| `/:switch` | `:switch`, `:go`, `:jump`, `/:go`, `/:jump` | Open `fzf`-style **Quick-Switcher** modal across Agents, `>_` Shells, and Groups |
| `/:unpin` | `:unpin` | `[thread\|1..4]` — Unpin active/selected thread, `[thread]`, or slot `1..4` from split layout (auto-collapsing `4→3→2→1`) |
| `/:unpin-all` | `/:unpinall`, `:unpin-all`, `:unpinall` | Unpin all split panes and return to single-pane `Active Stage` |
| `/:trace` | `/:trace close`, `/:trace export [path]`, `:trace` | Toggle `INSPECT · TRACE` Execution Waterfall (`/:trace`, `/:trace close`) or export local `grein.span/v1` NDJSON (`/:trace export [path]`) |
| `/:tower` | `/:tower close`, `:tower` | Toggle `TOWER · LIVE` Live Multi-Agent Control Tower fleet triage dashboard (`Ctrl+Shift+G` in `WRITE`, `c` in `MANAGE`) |
| `/:race` | `:race`, `/:race [prompt]` | Open **Fork & Race** launcher modal (`2–3` isolated parallel racer branches) or reopen `RACE · SCORECARD` |
| `/:snapshots` | `/:snapshots close`, `:snapshots`, `:snaps` | Toggle **`SNAPSHOTS · TIMELINE`** Time-Travel Checkpoints & Snapshots in `Stage` |
| `/:checkpoint` | `/:checkpoint [label]`, `:checkpoint` | Capture a manual workspace checkpoint (`GitTree` or `ShadowCopy`) for the active thread |
| `/:copy` | `:copy` | `/:copy` (last reply or PTY screen), `/:copy code` (last fenced code block), `/:copy all` (full transcript) |
| `/:commands` | `:commands` | Fetch and display ACP-advertised agent slash commands (`available_commands_update`) |
| `/:agent` | `:agent`, `:<provider> [title]` | Bare `/:agent` / `:agent` opens **`Select Agent`** modal. With `<provider> [title]` (or `:<provider> [title]` in palette), spawns a sibling thread inheriting `cwd` and sharing `parent_thread_id` (`None` at root depth 0, `Some(parent)` in sub-trees), then focuses `WRITE · AGENT` |
| `/:resume` | `/:conversation`, `/:conversations`, `:resume`, `:conversation` | Open searchable **`SessionPickerModal`** to list and resume/load ACP agent sessions (`session/list`, `session/load`, `session/resume`) and broadcast the resumed transcript across attached instances |
| `/:resume-queue` | `:resume-queue` | Resume draining a paused thread turn queue (after `Ctrl+C` pause) |
| `/:unqueue` | `:unqueue` | `[index]` — Pop the latest (or 1-based `[index]`) queued prompt from the active thread's turn queue back into Composer for editing |
| `/:btw` | `:btw` | `[question]` — Ask a read-only side question with thread context (`/:btw [thread context]`) |
| `/:ask` | `:ask` | `[question]` — Ask a fresh context-free side question (`/:ask [fresh]`) |
| `/:profile` | `:profile`, `:profiles` | Bare `:profile` / `/:profile` opens **`Select Profile`** modal. `:profile <name>` / `:profile switch <name>` switches to an existing matching root (or creates one if absent, honoring `prompt_on_enter`); `:profile new <name>` always creates a new root; `:profile default <name>` sets global default |
| `/:model` | `:model` | Open Model picker modal, or pass `<query>` (`[--default\|default] <query>`) to apply directly |
| `/:mode` | `:mode` | Open Mode picker modal, or pass `<query>` (`[--default\|default] <query>`) to apply directly |
| `/:thinking` | `/:effort`, `:thinking` | Open Thinking/Reasoning level picker modal, or pass `<query>` (`[--default\|default] <query>`) |
| `/:root` | `/:new [path] [title]`, `/:new --cwd <path> [title]`, `:new` | Create a new depth-0 workspace root Agent thread with optional path (`~`/`/`/`./`/`../` or `--cwd <path>`) and optional `[title]` |
| `/:group` | `/:folder`, `:group` | Create a structural `Group` folder with optional `[title]` (nests inside the active/selected `Group` when targeted) |
| `/:fork` | `/:branch`, `/:grein`, `:fork` | Fork the active/selected thread with optional `[title]` |
| `/:rename` | `:rename` | Set custom name (`/:rename <title>`); in `:rename` with no args starts inline `Rename:` prompt |
| `/:join` | `/:merge`, `:join` | Synthesize a `DecisionLandmark` onto parent thread (`[summary]` optional) and mark child `[joined]` |
| `/:delete` | `/:close`, `:delete` | Delete active/selected thread or `[id\|title]` (refuses if only 1 context remains) |
| `/:term` | `/:terminal`, `/:zsh`, `/:sh`, `/:shell`, `/:bash`, `:term` | Spawn a child `>_` PTY terminal (or top-level root shell with `--root`) with optional `[cwd]` (supports `~` and quoted paths) |
| `/:usage` | `/:context`, `:usage` | Report current context window usage (`used/window` tokens & `%`) plus live Weekly & 5-hour quota and reset times (`agy usage --json` via `ProviderQuotaPort`; exact `/usage` on `agy` when not ACP-advertised also triggers this locally) |
| `/:clear` | `:clear` | Reset the thread's active ACP session and clear its transcript, blocks, live checklist, context usage, thoughts, active tools, and pending attachments |
| `/:cd` | `:cd` | Change active thread working directory (`/:cd <path>`, expanding `~` and relative paths; restarts shell PTY or resets agent ACP session; shows current dir when omitted) |
| `/:worktree` | `/:wt`, `:worktree` | With no args: allocate branch worktree (or shadow fallback). With `[query]`: switch to matching worktree or open filtered `⎇ Worktrees` |
| `/:worktrees` | `:worktrees` | Open `⎇ Worktrees` sidebar view with optional `[filter]` |
| `/:prune` | `:prune` | Prune stale Git worktree registrations (`git worktree prune`) |
| `/:autocomplete` | `:autocomplete` | Toggle or set Composer inline autocomplete (`on` \| `off` \| `status`) |
| `/:theme` | `:theme` | Open the `Themes` tab of the `Themes \| Colors \| Settings` modal, or apply `/:theme <preset>` (`tokyo-night`, `catppuccin-mocha`, `nord`, `gruvbox-dark`, `rose-pine`, `kanagawa`, `dracula`, `everforest`, `one-dark`, `solarized-dark`, `github-dark`, `monokai`, `cappuccino-dark`, `mocha-dark`, `matrix`, `catppuccin-latte`, `gruvbox-light`, `rose-pine-dawn`, `ansi`) |
| `/:colors` | `/:color`, `:colors`, `:color` | Open the `Colors` tab of the `Themes \| Colors \| Settings` modal to customize the 32 palette tokens |
| `/:settings` | `/:setting`, `:settings`, `:setting` | Open the `Settings` tab of the `Themes \| Colors \| Settings` modal (`Auto/macOS/Linux` keymap selector, `Tool approvals`, interactive shell `!cmd` toggle, `Desktop notifications`, `Default agent provider`, `Default profile`, and 14 Footer/Pane/Header/Transcript `[x]` checkboxes) |
| `/:sidebar` | `:sidebar` | Configure sidebar layout: `dynamic [min max]`, `fixed <cols\|pct%>`, `min <10..50%>`, `max <min..60%>`, `overflow <on\|off>`, or shorthand `<cols>` / `<pct%>` |
| `/:mouse` | `:mouse` | Toggle or set terminal mouse capture (`on` \| `off`) at runtime (persisted in `grein.db` under `ui.mouse_capture`); turning off restores native terminal drag & `Cmd+C` |
| `/:keymap` | `:keymap` | Show or switch keymap hint preset: `macos` (`mac`, `leader`) or `standard` (`default`, `linux`), persisted in `grein.db` (`keybinding.preset`) |
| `/:bind` | `:bind` | Bind a `WRITE` action: `/:bind <action> <chords>` / `:bind <action> <chords>` (persists to `grein.db`) |
| `/:unbind` | `:unbind` | Reset an action back to its built-in default: `/:unbind <action>` (removes `grein.db` override) |
| `/:keybinds` | `/:binds`, `:keybinds` | Open Help modal filtered to `"keybind"` (or `<query>`); pass `custom` to display a status summary of overridden actions |
| `/:reload` | `/:reload --server`, `:reload` | Hot-swap an upgraded TUI binary via `exec()` without dropping background sessions (`--server` restarts the background daemon first; requires the background server) |
| `/:quit` | `/:q`, `/:exit`, `:quit`, `:q`, `:exit` | Quit Grein (cleanly detaches from the background server when attached, or exits `--sandbox` mode) |

### Inline Prompts & Modals

- **Inline Rename (`r` in `MANAGE` / `:rename`) & Search (`/` in `MANAGE`):**
  - Rename supports `Enter` (save; empty clears custom name), `Esc`/`Ctrl+C` (cancel), `Ctrl+A`/`Home`, `Ctrl+E`/`End`, `Ctrl+U`, `Ctrl+W`, `←`/`→`, `Backspace`/`Del`, `Ctrl+V`, and `AltGr`.
  - Transcript search supports `Enter` (confirm/lock), `Esc`/`Ctrl+C` (clear), `Backspace`, `Ctrl+V`, `AltGr`, and `n`/`N` once confirmed.
- **Help Modal (`?` / `/:help` / `/:?`):**
  - Press `/` to open Smith-Waterman fuzzy filtering across keys, descriptions, section titles, and semantic keywords (e.g. `hide` matches `Ctrl+G z`/`z`).
  - While filtering: type to match, `Backspace`/`Ctrl+U`/`Ctrl+W` edit, `Enter` locks the filter, `↑`/`Ctrl+P`/`↓`/`Ctrl+N`/`PgUp`/`PgDn`/`Home`/`End` scroll, `Esc`/`Ctrl+C` clears filter.
  - When locked/unfiltered: `j`/`↓`/`k`/`↑`, `Ctrl+D`/`PgDn` (`+10`), `Ctrl+U`/`PgUp` (`-10`), `Ctrl+F` (`+20`), `Ctrl+B` (`-20`), `g`/`Home`, `G`/`End`, mouse wheel (`±3`); `Esc` clears non-empty filter or closes; `q`/`?`/`Enter`/`Ctrl+C` closes.
- **Permission Approval Modal (with `(1/N)` queue badge, pinned header/options/footer & `PolicyGate`):**
  - `y`: Allow once (`allow_once`).
  - `a`: Allow always / session (`allow_always`).
  - `t`: Allow for this thread (`always_thread`).
  - `n` / `Esc` / `Ctrl+C`: Deny (`reject_once`).
  - `↑`/`k` and `↓`/`j` + `Enter` (or `1`–`9`): Highlight and submit an explicit ACP permission option (or scroll description by `±1` line when no options are listed).
  - `PageUp` / `PageDown`, `Ctrl+U` / `Ctrl+D`: Scroll description viewport up / down (`±8` lines).
  - `Ctrl+B` / `Ctrl+F`: Scroll description viewport up / down (`±16` lines).
  - `Shift+↑` / `Shift+↓`: Scroll description viewport up / down (`±1` line).
  - `Home` / `End`: Jump to top / bottom of description viewport.
  - Mouse wheel (`ScrollUp` / `ScrollDown`): Scroll description viewport (`±3` lines); overflow indicator shows `first-last/total · PgUp/PgDn/wheel`.
- **`SessionPickerModal` (`/:resume`, `/:conversation`, `:resume`):**
  - Typing characters / `Backspace`: Live substring filter across session titles, IDs, and directories.
  - `Tab` / `Ctrl+A`: Toggle directory scope between `[this dir]` and `[all dirs]` (auto-falls back when `[this dir]` is empty).
  - `↑` / `↓`, `PageUp` / `PageDown`, Mouse wheel: Navigate or scroll listed ACP sessions (displaying loading and unsupported-provider states when applicable).
  - `Enter`: Resume/load the selected ACP session (`session.resume_agent_session`).
  - `Esc` / `Ctrl+C`: Close the Session Picker modal.
- **Other Confirmation Modals (Delete Thread, Delete Worktree, Sandbox Quit Confirm):**
  - `y` / `Y`: Approve / Confirm.
  - `n` / `N` / `Esc` / `Ctrl+C`: Deny / Cancel.
- **Tabbed `Themes | Colors | Settings` Modal (`:theme`, `:colors`, `:settings` / `/:theme`, `/:colors`, `/:settings`):**
  - **Tab & Mouse Controls:** `Tab` / `Shift+Tab` (or `h` / `l`) switch between `Themes`, `Colors`, and `Settings` (`←` / `→` stay scoped to value stepping inside `Colors` and `Settings`); mouse left/right clicks select tabs, rows, or toggle/edit actions, and mouse wheel scrolls lists.
  - **`Themes` Tab:** `↑`/`k`, `↓`/`j`, `Home`, `End` live-preview each of the 19 presets with 5-dot swatches and tone tags (`dark` / `light` / `term`); `Enter` saves preset and clears per-slot overrides (confirming the already-saved preset preserves existing overrides); `Esc` / `q` / `Ctrl+C` reverts to previous preset and overrides.
  - **`Colors` Tab:** `↑`/`k`, `↓`/`j` navigate all 32 `THEME_COLOR_FIELDS` tokens (including `table_border`, `table_header`, `heading`, `user_text`, `inline_code`, `inline_code_bg`, `code_comment`); `Space` / `c` cycles quick color swatches; `Enter` opens inline color editing (`#rrggbb`, `#rgb`, named ANSI, or `indexed(n)`) with `Ctrl+V` and bracketed paste support, `Enter` to save via `PreferencesPort::save_theme_color_override`, and `Esc` to cancel; `r` / `Backspace` resets the selected token override to its preset default.
  - **`Settings` Tab:** `↑`/`k`, `↓`/`j` select settings (`Home`/`End` jump top/bottom); `Enter` / `Space` (or mouse click) toggles or cycles and persists immediately in `grein.db`:
    - General & Keymap: `Composer autocomplete`, `Sidebar width mode` (with contextual `Fixed width` / `Dynamic min width` / `Dynamic max width` percentage steppers using `←`/`→`/`-`/`+` `±1%`, `Shift+←`/`Shift+→` `±5%`, `Enter`/`Space` `+5%` wrap, and `r`/`Backspace` reset), `Sidebar overflow marquee`, **`Keymap profile`** (`Auto (<OS>)` / `macOS` / `Linux`), **`Tool approvals`** (`Safe defaults` / `Ask always` / `Auto-approve all`, overlaid with optional `~/.config/grein/policy.toml` & `.grein/policy.toml`), **`[ ] Interactive shell for ! commands`**, **`[ ] Desktop notifications`**, **`[x] Mouse capture`**, `Default agent provider` (when >1 provider is available), and **`Default profile`** (when >1 profile exists).
    - **Footer & Pane (`9` Footer + `1` Pane `[x]` checkboxes):** `Compact hints` (`[x]`), `Git branch` (`[x]`), `Provider` (`[x]`), `Mode` (`[x]`), `Model` (`[x]`), `Effort` (`[x]`), `Context usage` (`[x]`), `Subagents` (`[x]` footer active count), `Hide 0 subagents` (`[ ]`), `Subagent strip` (`[ ]` pane).
    - **Transcript Header & Receipt (`4` `[x]` checkboxes):** `Project / repo` (`[x]`), `Git branch` (`[ ]`), `Model / mode` (`[ ]`), `Turn completion receipt` (`[x]`).
    - **`/btw` / `/ask` Modal Copy & Selection:** Drag-select (or double/triple-click) text inside the `/btw` answer area and press `Cmd+C`, `Ctrl+Shift+C`, `Ctrl+C`, `Ctrl+Y`, `Alt+C`, or right-click to copy (`Cmd+C`/`Ctrl+Shift+C`/`Ctrl+Y`/`Alt+C` with no active selection copy the latest full answer; first `Esc` or `Ctrl+C` with an active selection clears selection before closing).
    - `Esc` / `q` / `Ctrl+C` closes the modal.
- **Agent Config Picker (`/:model`, `/:mode`, `/:thinking`, `/:effort`):**
  - `↑`/`k`, `↓`/`j`: Move selection.
  - `Tab` / `BackTab` / `d`: Toggle scope between `[This branch only]` and `[Default for new branches]`.
  - `Enter`: Apply config; `Esc` / `q` / `Ctrl+C`: Close.
- **`Select Agent` Modal (`:agent`, `/:agent`):**
  - Displays `Active: <provider> · Default: <provider>`, `● ready` / `not found` status with `(active)` / `(default)` / `(active, default)` tags, an `Install:` hint when an unavailable provider is highlighted, and sidebar/status-bar badges (`[<provider>]` in `ᛇ Grein` rows, `<provider> · <mode> · <model> · <effort>` in the status bar).
  - `↑` / `k` (`K`) and `↓` / `j` (`J`): Move selection up / down (`Home`/`End` jump ends).
  - `Enter`: Spawn a new sibling agent thread using the selected provider (inherits `cwd`, shares `parent_thread_id`, closes modal, and focuses `WRITE · AGENT`). Blocked with an install hint or `PATH` notice if the provider is `not found`.
  - `s` (`S`): Switch the target agent thread's provider (resets its active ACP session when changed while preserving conversation history; refuses on `>_` shell threads).
  - `Esc` / `q` (`Q`) / `Ctrl+C`: Close modal (`↑/↓/j/k Select · Enter New sibling · s Switch · Esc/q Close`). Default provider is configured in `Settings`.
- **`PinSlotPickerModal` (`p` in `MANAGE · GREIN`, `:pin`, `/:pin`):**
  - `1`–`4`: Immediately pick the numbered slot and pin the thread without pressing `Enter`.
  - `←`/`h`, `→`/`l`, `↑`/`k`, `↓`/`j`, `Tab` / `Shift+Tab`: Navigate visual layout options (`2` options for 1st pin, `4` options for 2nd/3rd pin) with live ASCII layout previews.
  - `Enter`: Pin the thread into the currently highlighted slot.
  - `Esc` / `q` / `Ctrl+C`: Cancel and close the modal.
- **`QuickSwitcherModal` (`Ctrl+Shift+O`, `Alt+O`, `o` in `MANAGE`, `Ctrl+G o`, `:switch`, `:go`, `/:switch`):**
  - Typing characters / `Backspace` / `Ctrl+U` / `Ctrl+W`: Live multi-token whitespace-split `fzf` fuzzy filter across thread titles, custom names, git branches, providers, workspace/group slugs, and kinds (`agent`, `shell`, `group`).
  - `↑` / `↓`, `Ctrl+P` / `Ctrl+N`, `PageUp` / `PageDown`: Move selection through ranked results (`✦`, `>_`, `▸`, `!`/`✓`/`●`, `📌`, `[provider]`, `⎇ branch`).
  - `Enter`: Switch to the selected thread (focuses existing pinned split slot without duplicating into Active Stage).
  - `Tab` / `Alt+Enter`: Open `PinSlotPickerModal` for the selected thread or immediately unpin it if already pinned.
  - `Esc` / `Ctrl+C`: Close modal without changing focus.
- **`Fork & Race` Launcher Modal (`/:race`, `:race`):**
  - `↑` / `↓`: Move focus between racer slots (`Slot #1`–`Slot #3`) and the shared multi-line `Prompt:` box.
  - `←` / `→`: Cycle provider for the highlighted racer slot.
  - `+` / `-`: Add a 3rd racer slot (`+`) or remove down to 2 slots (`-`) when a slot row is focused.
  - `Enter`: Launch the parallel race (`StartRace`); `Esc` / `Ctrl+C`: Cancel and close.
- **`Select Profile` Modal (`:profile`, `/:profile`):**
  - Displays `Active: <profile> · Default: <profile>`, color `[badge]`, `· open` indicator when a root already exists for that profile, isolation backend, MCP server count, and `guard` status.
  - `Enter`: Switch to the matching existing root for the selected profile (preferring active workspace root and honoring `prompt_on_enter` confirmation) or create one if absent.
  - `n`: Always create a new root in the active workspace with the selected profile.
  - `Esc` / `q` / `Ctrl+C`: Close (`↑/↓/j/k Select · Enter Switch/New · n New root · Esc/q Close`). Default profile is set via `:profile default <name>` / `/:profile default <name>` (`d`+`Tab`) or in `Settings`.

### Two-Tier Keymap Profiles (`Settings` & `:keymap` / `/:keymap`)

Keymap profiles follow Grein's Two-Tier architecture (`KeymapProfileProvider` SPI with `MacOsKeymapProvider` and `LinuxKeymapProvider` leaf plugins):

- **Live `Keymap profile` in `Settings`:** Cycles **`Auto (<OS>)`** → **`macOS`** → **`Linux`** (persisted in `grein.db` under `ui.keymap_profile`), updating `app.keymap` immediately without restarting.
- **Command Toggle (`:keymap <preset>` / `/:keymap <preset>`):** Pass no arguments to view the active preset, or pass `macos` (`mac`, `leader`) or `standard` (`default`, `linux`) to switch hints under `keybinding.preset`:
  - Both **`MacOsKeymapProvider`** (`macos`, auto-selected on macOS) and **`LinuxKeymapProvider`** (`standard`, auto-selected on Linux/non-macOS) use `standard_default_bindings()` with **zero `Alt+` defaults** (`Alt+1..9` and `Alt+Z/K/J/H/L` are unbound by default, while remaining customizable via `:bind`).
  - **`macos` (`MacOsKeymapProvider`):** Status notices emphasize `Ctrl+G` leader workflows (`Keymap preset: macos (Ctrl+G leader hints)`), preserving native macOS `Option` symbol composition (`@`, `[`, `]`, `{`, `}`, `\`, `|`, `~`). `Shift+↑/↓/←/→` remain active when sent by your terminal, and `Ctrl+G 1..9` / `Ctrl+G z` / `Ctrl+G w` / `Ctrl+G :` work out of the box without Option-as-Meta.
  - **`standard` (`LinuxKeymapProvider`):** Status notices emphasize `Shift+Arrows & Ctrl+G` workflows (`Keymap preset: standard (Shift+Arrows & Ctrl+G hints)`), and the `?` Help modal displays `Ctrl+G`, `Ctrl+G z`, `Ctrl+Shift+P` (`Ctrl+G :`), `PgUp/PgDn`, `Shift+↑/↓/←/→`, and `Ctrl+O`.
  - When `Compact hints` is enabled (the default), the `WRITE` footer shows `<manage_key> manage · /:help` regardless of profile.

### Customizing Keybindings (`:bind`, `:unbind`, `grein.db`)

Use `:bind <action> <chords>` or `/:bind <action> <chords>` to bind one or more comma-separated chords (`KeyChord::parse`):

- **Modifiers:** `ctrl` (`control`, `c`), `alt` (`meta`, `opt`, `option`, `m`), `shift` (`s`) — combined with `+` (for example `ctrl+alt+p` or `ctrl++`).
- **Special Keys:** `tab`, `backtab`, `enter` (`return`, `ret`), `esc` (`escape`), `space` (`spc`), `backspace` (`bs`), `delete` (`del`), `insert` (`ins`), `pageup` (`pgup`), `pagedown` (`pgdn`, `pgdown`), `home`, `end`, `up`, `down`, `left`, `right`, `f1`…`f12`, or any single character.
- **Special RHS Values:** `default` resets to built-in default; `none` or `unbound` removes the binding (rejected for `enter_manage_mode`).
- **Conflict Resolution:** Binding a chord automatically removes that chord from any other conflicting action unless doing so would leave `enter_manage_mode` empty.

| Canonical Action (`as_str`) | Aliases (`BindableAction::from_str`) | Built-in Default | Description |
| :--- | :--- | :--- | :--- |
| `enter_manage_mode` | `manage`, `tree`, `toggle_tree`, `manage_mode` | `ctrl+g` | Toggle `WRITE` ↔ `MANAGE` sidebar |
| `toggle_zoom` | `zoom` | `unbound` | Toggle sidebar zoom (`Ctrl+G z` chord built-in) |
| `scroll_up` | `page_up`, `scrollback_up` | `unbound` | Scroll terminal/transcript/`⎇ Diff` up (`PgUp` / `Ctrl+U`) |
| `scroll_down` | `page_down`, `scrollback_down` | `unbound` | Scroll terminal/transcript/`⎇ Diff` down (`PgDn` / `Ctrl+D`) |
| `prev_sibling` | `previous_sibling`, `sibling_prev` | `unbound` | Switch to previous sibling thread |
| `next_sibling` | `sibling_next` | `unbound` | Switch to next sibling thread |
| `tree_up` | `tree_prev`, `sibling_up` | `shift+up` | Step to previous sibling thread in tree |
| `tree_down` | `tree_next`, `sibling_down` | `shift+down` | Step to next sibling thread in tree |
| `tree_parent` | `tree_up_level`, `parent_thread` | `shift+left` | Ascend to parent thread in tree |
| `tree_child` | `tree_down_level`, `child_thread` | `shift+right` | Descend to child thread in tree |
| `toggle_worktrees` | `worktrees`, `wt_view` | `unbound` | Toggle `ᛇ Grein` ↔ `⎇ Worktrees` view |
| `jump_terminal` | `terminal`, `term` | `unbound` | Open or jump to terminal |
| `new_agent` | `create_root`, `new_root`, `new` | `unbound` | Create new root agent thread |
| `new_terminal` | `new_shell`, `child_terminal`, `child_shell` | `unbound` | Create new child shell terminal |
| `new_root_terminal` | `new_root_shell`, `root_terminal`, `root_shell` | `unbound` | Create new root shell terminal |
| `fork_thread` | `fork`, `branch` | `unbound` | Fork active/selected thread |
| `worktree` | `ensure_worktree`, `wt` | `unbound` | Ensure thread worktree |
| `command_palette` | `palette`, `cmd` | `ctrl+shift+p,alt+p` | Open centered fuzzy Command Palette (`:` in `MANAGE`, `p` in `⎇ Worktrees`) |
| `quick_switch` | `switch`, `jump` | `ctrl+shift+o,alt+o` | Open `fzf`-style thread/shell/group Quick-Switcher (`o` in `MANAGE`, `Ctrl+G o`, `:switch` / `:go`) |
| `help` | `show_help` | `unbound` | Open help modal |
| `toggle_cards` | `cards` | `ctrl+o` | Toggle tool/shell cards |
| `toggle_trace` | `trace`, `waterfall` | `ctrl+shift+t` | Toggle execution trace waterfall |
| `toggle_tower` | `tower`, `control_tower`, `dashboard`, `fleet` | `ctrl+shift+g` | Toggle live multi-agent Control Tower |
| `copy_reply` | `copy` | `unbound` | Copy last reply or terminal screen |
| `quit` | `exit` | `unbound` | Quit Grein |
| `focus_next_pane` | `next_pane`, `split_next` | `unbound` | Cycle focus to next split pane |
| `focus_prev_pane` | `focus_previous_pane`, `prev_pane`, `split_prev` | `unbound` | Cycle focus to previous split pane |
| `focus_pane_left` | `pane_left` | `ctrl+shift+left` | Move split focus left (`Ctrl+Shift+←`) |
| `focus_pane_right` | `pane_right` | `ctrl+shift+right` | Move split focus right (`Ctrl+Shift+→`) |
| `focus_pane_up` | `pane_up` | `ctrl+shift+up` | Move split focus up (`Ctrl+Shift+↑`) |
| `focus_pane_down` | `pane_down` | `ctrl+shift+down` | Move split focus down (`Ctrl+Shift+↓`) |
| `accept_completion` | `complete`, `completion_accept` | `tab,ctrl+y` | Accept inline Composer completion |
| `next_completion` | `completion_next` | `backtab,ctrl+n` | Next inline Composer completion |
| `prev_completion` | `previous_completion`, `completion_prev` | `ctrl+p` | Previous inline Composer completion |
| `dismiss_completion` | `completion_dismiss` | `ctrl+e` | Dismiss inline Composer completion |

Custom keybindings are stored in `~/.config/grein/grein.db` (or `$GREIN_CONFIG_DB`) under the `keybinding` namespace and can be exported/imported via `grein settings export --only keybinding` and `grein settings import`.

---

## 7. Terminal & Multiplexer Notes (macOS, Pure-Byte Decoder, Setup & `tmux`)

- **Pure-Byte Unix `TerminalInputDecoder` & Bounded KKP Probing:**
  - On Unix, **grein** reads raw bytes via `UnixRawInputReader` + `TerminalInputDecoder` (`crates/grein-tui/src/terminal_decoder/`) instead of relying solely on `crossterm`'s parser, resolving long-standing terminal/multiplexer edge cases:
    - **`modifyOtherKeys` format 2 (`CSI 27;<mod>;<code>~`):** Decodes `Shift+Enter` (`\x1b[27;2;13~`), `Ctrl+Enter` (`\x1b[27;5;13~`), `Alt+Tab`, and modified keys emitted by `tmux` (`extended-keys-format xterm`) and `xterm`.
    - **rxvt & `SS3` Modified Arrows:** Decodes rxvt Shift/Ctrl arrows (`\x1b[a`..`d`, `\x1bOa`..`d`) and modified `SS3` sequences (`\x1bO2A`, `\x1bO1;2C`, `\x1bO1;5D`, etc.).
    - **Leading-Semicolon `CSI` Sequences:** Decodes `\x1b[;2A`..`D` alongside standard `\x1b[1;2A`..`D` and `1:2`/`1:3` repeat/release suffixes.
    - **Split-Packet `ESC` Buffering:** Buffers partial `ESC`/`CSI`/`SS3` sequences across `read(2)` chunks and waits for `ESC_IDLE_TIMEOUT` (`25 ms`) before flushing a standalone `Esc`, preventing `Shift+Arrow` or `Alt+` chords from splitting into `Esc` + `[...`.
    - **Bounded Kitty Keyboard Protocol (KKP) Probing:** `TerminalSessionHost` sends `\x1b[?u\x1b[c` (`CSI ?u` + `DA1`) bounded by `DA1` or `probe_kitty_timeout_ms` via `KittyProbeScanner`, enabling Kitty disambiguation only when confirmed and replaying any buffered user keystrokes into the event loop.
- **macOS Terminal Compatibility & `Terminal.app` Caveats:**
  - **Recommended Terminals (macOS & Linux):** **Ghostty, iTerm2, WezTerm, Kitty, Alacritty** provide full 24-bit truecolor, CSI-u (`Ctrl+Shift+O`/`P`/`C`), `Ctrl+Shift+Arrows` split focus (on Kitty/WezTerm, either configure tab-switch pass-through or `:bind focus_pane_* alt+shift+*`), right-click copy, native `OSC 8` clickable/hoverable hyperlinks (`Cmd+click`), and `grein terminal setup <app>`.
  - **Stock Apple `Terminal.app` Caveats & Workarounds:**
    - **No CSI-u:** `Ctrl+Shift+O`/`P`/`C` are not distinguished from `Ctrl+O`/`P`/`C`. Use **`Ctrl+G o`** (Quick-Switcher), **`Ctrl+G :`** (Command Palette), and **`Ctrl+G w`** / **`Ctrl+G z`**, which work out of the box without *Option as Meta*.
    - **AppKit `Cmd+C` & Right-Click Interception:** While mouse capture is enabled, copy an active selection with **`Ctrl+C`**, hold **`Fn+drag`** → **`Cmd+C`**, or press **`Ctrl+G m`** (or `/:mouse off`, showing `mouse:off` in the footer) for native selection + **`Cmd+C`**.
    - **Paste:** Raw clipboard screenshots in `Composer` use **`Ctrl+V`**, whereas **`Cmd+V`** works via bracketed paste for text and image file paths (and in `QuickSwitcher`, Help `/` filter, `Settings → Colors`, and `WRITE · SHELL`).
- **Zero-Config Stock macOS & Nordic/European Keyboards:**
  - Grein works out of the box on stock Apple `Terminal.app` and Nordic/European keyboard layouts **without** enabling *Option as Meta* or adding custom escape maps:
    - `Ctrl+G 1..9`: Switch directly to root thread `1..9` and return to `WRITE`.
    - `Ctrl+G z`: Toggle sidebar zoom symmetrically in both directions.
    - `Ctrl+G` then `Ctrl+P`/`Ctrl+N` (or `[`/`]`): Step siblings in `MANAGE · GREIN`.
    - `PageUp` / `PageDown`: Scroll transcript in `WRITE · AGENT` and preview in `MANAGE` (while passing through natively in `WRITE · SHELL`).
  - Keeping macOS `Option` in normal composition mode preserves native `@`, `[`, `]`, `{`, `}`, `\`, `|`, and `~` symbols, and on macOS the `macos` keymap preset is selected automatically at startup unless overridden via `:keymap standard`.
- **Diagnosing Terminal Keys, Raw Stdin Bytes & Capabilities (`grein keys`, `grein keys --raw`, `grein doctor`):**
  - Run `grein keys` (or `grein keys --no-enhance` to disable Kitty/CSI-u probing) in any interactive TTY to inspect live decoded `KeyEvent`s (`code`, `modifiers`, `kind`, `state`, resolved `chord`, and matching `action`), plus `TERM`, `TERM_PROGRAM`, and `COLORTERM`. It automatically flags stripped `Shift+Arrow` escapes and macOS `Option` symbol composition without manual `cat -v` guesswork. Press `Ctrl+C` twice or `q` twice to exit.
  - Run `grein keys --raw` to inspect exact stdin hex and escaped byte sequences (via `DecodedInput::raw_bytes`) alongside each decoded `KeyEvent`—making it immediate to verify whether a terminal or multiplexer sends `\x1b[27;2;13~`, `\x1b[13;2u`, `\x1b[1;2A`, or plain `\r` / `\x1b[A`.
  - Run `grein doctor [--json]` to verify `TERM_PROGRAM` and detected color support (`truecolor` vs `256-color fallback`, automatically downsampling RGB theme colors on non-truecolor TTYs such as pre-Tahoe Apple `Terminal.app`).
- **Declarative Host Terminal Status & Setup (`grein terminal status` / `grein terminal setup`):**
  - Run `grein terminal status [--json]` to inspect the detected host terminal/multiplexer, protocol capabilities, and configuration readiness across the **8 supported terminal apps and multiplexers**: `apple-terminal`, `iterm2`, `ghostty`, `kitty`, `wezterm`, `alacritty`, `tmux`, and `zellij`.
  - Run `grein terminal setup <app|auto> [--dry-run | --apply | --revert] [--json]` to preview (`--dry-run`), apply (`--apply`), or revert (`--revert`) Grein-compatible keybinding and passthrough settings for a specific target or the auto-detected terminal (`auto`):
    - **Apple `Terminal.app` (`apple-terminal`):** On pre-Tahoe `Terminal.app`, `grein terminal setup --apply` binds `Shift+Up`/`Down`/`Left`/`Right` (`$F700`–`$F703` → `\x1b[1;2A`/`B`/`D`/`C`) and `Ctrl+Shift+Up`/`Down`/`Left`/`Right` (`^$F700`–`^$F703` → `\x1b[1;6A`/`B`/`D`/`C`) under `keyMapBoundKeys` in `com.apple.Terminal.plist` (cleaning up legacy `~$F700`–`~$F703` entries if present, and writing an importable XML snippet at `$XDG_CONFIG_HOME/grein/apple-terminal/grein.terminal`) **without** forcing `useOptionAsMetaKey = true`, preserving native non-US/Nordic Option symbols (`@ [ ] { } \ | ~`). **macOS `cfprefsd` warning:** Quit `Terminal.app` completely (`Cmd+Q`) before/after `--apply` or `--revert` and relaunch it so `cfprefsd` reloads the plist instead of overwriting changes from its in-memory cache.
    - **iTerm2 (`iterm2`):** Writes an isolated **iTerm2 Dynamic Profile** JSON file (`~/Library/Application Support/iTerm2/DynamicProfiles/`) instead of mutating `com.googlecode.iterm2.plist`, keeping your existing profiles clean and making `--revert` non-destructive. (If you also want single-chord `Alt+` shortcuts, set Left/Right Option to **Esc+** under *Profiles → Keys*, noting this replaces Option symbol composition on that key.)
    - **Ghostty (`ghostty`):** Updates Ghostty's configuration file—located on macOS at `~/Library/Application Support/com.mitchellh.ghostty/config` (or `$XDG_CONFIG_HOME/ghostty/config` / `~/.config/ghostty/config` on Linux).
    - **Kitty (`kitty`), WezTerm (`wezterm`), Alacritty (`alacritty`):** Send `Shift+Arrows` and `truecolor` out of the box; `grein terminal setup` ensures `Shift+Enter` / extended key reporting is enabled cleanly with reversible backups.
    - **`tmux` (`tmux`):** Configures `set -g xterm-keys on`, `set -g extended-keys always`, `set -g extended-keys-format csi-u`, `set -as terminal-features ',*:RGB:extkeys'`, and `set -sg escape-time 10` in `~/.config/tmux/grein.conf` (sourced from `~/.tmux.conf` / `~/.config/tmux/tmux.conf`). `TerminalInputDecoder` decodes both CSI-u (including uppercase mod-5 `\x1b[79;5u` / `\x1b[80;5u`) and `modifyOtherKeys` format 2 (`\x1b[27;5;79~` / `\x1b[27;5;80~`).
    - **`zellij` (`zellij`):** Configures Zellij pane/keybinding compatibility in Zellij's config directory cleanly and reversibly.
- **Running `tmux` inside Grein's embedded `>_` PTY:** Embedded shells scrub `TMUX` and `TMUX_PANE` on spawn and trigger `alternate_screen` passthrough automatically when you launch nested `tmux`, `nvim`, or `helix` inside a Grein terminal.
