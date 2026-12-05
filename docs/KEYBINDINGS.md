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

> Running with `grein --sandbox` also adds a bold **`SANDBOX`** badge pill right after the mode pill; when attached to the global background server and the event stream drops, a **`disconnected · reconnecting`** (or **`reconnecting`** on narrow panes) badge appears while auto-reconnecting.

On startup, `TerminalGuard` / `TerminalSessionHost` resolves a `TerminalAdapter` via `TerminalRegistry` (from `$TERM_PROGRAM`, `$TERM`, multiplexer variables, or `$GREIN_TERMINAL`), enables raw mode, alternate screen, bracketed paste, mouse capture, and focus change, and runs a bounded Kitty Keyboard Protocol probe (`\x1b[?u\x1b[c`) so `Shift+Enter` and modified navigation chords are distinguished cleanly across terminals while Unix stdin runs through the pure-byte `TerminalInputDecoder`.

---

## 1. Global Gateway Keys

These bindings are evaluated in `WRITE` mode and also checked in `MANAGE` mode (`Ctrl+G` exits `MANAGE` back to `WRITE`, and `Alt+1..9` / `Alt+Z` / `Alt+H/L` / `Alt+K/J` work seamlessly in both modes).

On **macOS**, Grein's `KeymapProfileProvider` auto-selects the `macos` keymap profile (`Auto (macOS)` in `Settings`) so detailed status bar and `?` Help hints highlight zero-config `Ctrl+G` workflows that never collide with Nordic/European `Option` symbol composition—while keeping `Alt+` and `Shift+Arrows` active whenever your terminal sends them (switchable live via `Settings` → `Keymap profile` or `:keymap standard` / `:keymap macos`).

| Default Key | Action Name (`:bind`) | Scope & Behavior |
| :--- | :--- | :--- |
| `Ctrl+G` | `enter_manage_mode` | Toggle `WRITE` ↔ `MANAGE`. Opening `MANAGE` auto-unhides a zoomed sidebar (`sidebar_hidden = false`) and clears stale palette/filter/search sub-inputs; exiting `MANAGE` focuses the selected thread's `Composer` or `Terminal` (staying in `MANAGE` for `Group` folders, or returning to `ᛇ Grein` if in `⎇ Worktrees`). Combine as `Ctrl+G` then `1..9` to jump to a root thread, or `Ctrl+G` then `z` / `Ctrl+Z` to toggle sidebar zoom symmetrically. Cannot be unbound or left with zero bindings. |
| `Alt+Z` *(or `Ctrl+G z` / `Ctrl+G+z`)* | `toggle_zoom` | Toggle sidebar visibility (`Sidebar hidden (copy zoom)` ↔ `Sidebar shown`). `Ctrl+G` then `z` (or `Ctrl+Z` when holding `Ctrl`) is symmetric in both directions: it hides the sidebar and returns to `WRITE`, and when `Ctrl+G` just unhid a hidden sidebar, pressing `z`/`Ctrl+Z` immediately returns to `WRITE` while keeping the sidebar visible. |
| `Ctrl+O` | `toggle_cards` | Expand or collapse all tool-call and shell-execution cards in the active transcript and toggle the live plan checklist (`WRITE · AGENT` and `MANAGE`; passes straight through to the PTY in `WRITE · SHELL`). |
| `Alt+1` … `Alt+9` *(or `Ctrl+G 1..9`)* | *(built-in)* | Jump directly to depth-0 root thread `1..9`. `Ctrl+G` followed by plain `1..9` switches root and immediately returns to `WRITE`. `Alt+1..9` explicitly checks `Alt && !Ctrl` so `AltGr` (`Control+Alt`) chords never trigger root switching. |
| `Alt+K` / `Alt+J` | `scroll_up` / `scroll_down` | Scroll active target: in `MANAGE · WORKTREES`, scrolls `⎇ Diff` (`±10` lines); on a `>_` Terminal, scrolls PTY scrollback (`+5`/`-5` lines); on an Agent thread, scrolls the transcript (`±10` lines). In `WRITE · AGENT` and `MANAGE`, plain `PageUp` / `PageDown` also scroll without needing `Alt+` (`WRITE · SHELL` forwards `PageUp` / `PageDown` straight to the PTY). |
| `Alt+H` / `Alt+L` | `prev_sibling` / `next_sibling` | Cycle to the previous or next sibling thread sharing the same `parent_thread_id` (wraps around). In `MANAGE · GREIN`, `Ctrl+P` / `Ctrl+N` and `[` / `]` step siblings without `Alt+`. |
| `Shift+↑` / `Shift+↓` | `tree_up` / `tree_down` | Step to the previous or next sibling thread at the current `parent_thread_id` depth (wraps around) and switch `sidebar_view` to `ᛇ Grein`. |
| `Shift+←` | `tree_parent` | Ascend to the active thread's `parent_thread_id`. Records the current thread as `last_visited_child` on that parent so `Shift+→` returns to it. |
| `Shift+→` | `tree_child` | Descend into the active thread's `last_visited_child` (if still valid) or first direct child, and automatically unfold any collapsed ancestor subtrees. |

### `alternate_screen` PTY Passthrough

When `FocusedPane::Terminal` is active on a live PTY running an alternate-screen TUI (`nvim`, `vim`, `tmux`, `helix`, `lazygit`, `htop`, `less`), `active_pty_is_alt_screen()` becomes `true`. Grein automatically passes the following actions straight through to the PTY instead of intercepting them:

- `ScrollUp` (`Alt+K`) and `ScrollDown` (`Alt+J`)
- `PrevSibling` (`Alt+H`) and `NextSibling` (`Alt+L`)
- `TreeUp` (`Shift+↑`), `TreeDown` (`Shift+↓`), `TreeParent` (`Shift+←`), and `TreeChild` (`Shift+→`)

`Ctrl+G` (`enter_manage_mode`) and `Alt+Z` (`toggle_zoom`) remain active as Grein gateways so you can always leave an embedded editor or zoom the pane.

---

## 2. `WRITE` Mode — Agent Composer (`WRITE · AGENT`)

When an Agent thread is active and focused, keystrokes first pass through active modals, global gateway bindings, the `/:worktree ` popup (if open), `Ctrl+C` / `Esc`, and active inline autocomplete controls before reaching the multiline readline editor.

### Submit, Cancel & Multiline Navigation

| Key | Behavior |
| :--- | :--- |
| `Enter` | Submit prompt, `/:<cmd>` Grein command, `/clear`, ACP `/<cmd>`, or `!command` inline shell execution |
| `Shift+Enter`, `Ctrl+J`, `Alt+Enter`, `Ctrl+Enter` | Insert newline without submitting |
| `↑` / `↓` | Move cursor up/down across wrapped visual lines while preserving horizontal column (`composer_desired_col`) |
| `PageUp` / `PageDown` | Scroll active thread transcript up/down (`±10` lines, without `Shift`) |
| `Ctrl+C` | Cancel active turn if busy (`streaming`/`executing`/`thinking`); otherwise clear non-empty input buffer or pending image attachments; if empty, display hint (`Use Ctrl+G then q (or /:quit) to exit`) |
| `Esc` | Close `/:worktree ` popup if open; else cancel active turn if busy; else clear active right-pane mouse selection |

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

- **PTY, `GREIN_BANG=1`, `shellrc` & Interactive Zsh:** Executes via the user's configured `$SHELL -c` (falling back to `/bin/sh`) inside a `40×120` PTY session with `GREIN=1`, `GREIN_BANG=1`, your terminal's `PATH`, full `$SHELL` syntax, and color TTY detection (without breaking downstream pipes via `CLICOLOR_FORCE`). Automatically sources `~/.config/grein/shellrc` (`$XDG_CONFIG_HOME/grein/shellrc`, or custom `("ui", "bang_shell_rc")`) when present; enabling **`Interactive zsh for ! commands`** in `Settings` runs `zsh -i +m -o no_zle -c` when `$SHELL` is `zsh`.
- **Non-Interactive I/O Guardrails:** Binds `stdin` to `/dev/null` and detaches `/dev/tty` via `setsid` so commands never hang on hidden terminal prompts.
- **Stateless in Thread `cwd`:** Each `!command` invocation is **stateless** in the thread's `cwd` (`cd` and shell variables do not persist across runs). Use `/:cd <path>` or `/:wt` (`/:worktree`) to switch directories, or open a `>_` embedded terminal tab with `s`/`S` in `MANAGE` (or `/:term` / `/:term --root`) for persistent stateful shells or interactive TUIs.
- **Timeouts, Truncation & Card Controls:** Enforces a **30 s** process-group timeout (terminating child pipelines cleanly and surfacing a timeout notice in `stderr`), a **64 KiB per-stream** truncation cap (`stdout` and `stderr`), and collapsing/expanding cards via `Ctrl+O` (`WRITE · AGENT` / `MANAGE`) or `o` in `MANAGE` mode.

### `/:worktree ` & `/:wt ` Popup

Typing `/:wt ` or `/:worktree ` (single-line) opens the floating **Worktrees** selector directly above the Composer, prioritizing worktrees from the active repository:

| Key | Behavior |
| :--- | :--- |
| `↓` / `↑` / `Shift+Tab` | Cycle through `+ New isolated worktree` and discovered worktrees |
| `Tab` | Insert `/:worktree <path>` (or `/:worktree`) into Composer and close popup |
| `Enter` | Immediately allocate a new worktree (`EnsureThreadWorktree`) or switch the active thread to the selected worktree (`SwitchThreadWorktree`) |
| `Esc` | Dismiss the popup |

### Tier 1 / 2 / 3 Inline Ghost-Text Autocomplete

When `composer_autocomplete` is enabled (default `on`), **grein** computes up to 12 ranked ghost-text suggestions at the cursor:

1. **Tier 1 (`SlashOrWorkspace`):** Typing `/:` completes Grein's `/:<cmd>` commands exclusively (`/:theme`, `/:colors`, `/:settings`, `/:usage`, `/:group`, `/:cd`, `/:clear`, …); typing `/` completes `/clear` plus ACP-advertised `available_commands_update` commands. Also completes `@file` workspace paths, workspace paths/basenames (`>= 2` chars, up to 5,000 files via `git ls-files` or directory walk), and Git branches/worktrees.
2. **Tier 2 (`TranscriptOrHistory`):** Col-0 full-line recent prompt recall from SQLite history (`token_start == 0`), plus identifiers extracted from the active transcript (last 256 KB) and recent prompt words (`>= 2` chars).
3. **Tier 3 (`DictionaryWord`):** Embedded **6,878-word** English & software engineering wordlist (`>= 3` ASCII alphabetic chars, preserving `lowercase`, `Title`, or `UPPERCASE`).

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

- **Intercept Allowlist:** Only active `write` keymap chords (defaults: `Ctrl+G`, `Alt+Z`, `Alt+K/J`, `Alt+H/L`, `Shift+↑/↓/←/→`, minus `Ctrl+O` and the `alternate_screen` passthrough set when applicable) and `Alt+1..9` are intercepted by Grein.
- **Native Shell Passthrough:** `Tab`, `Shift+Tab`, `PageUp`, `PageDown`, `Ctrl+O`, `Ctrl+S`, `Ctrl+Y`, `Ctrl+N`, `Ctrl+P`, `Ctrl+E`, `Ctrl+T`, `Ctrl+Q`, `Ctrl+F`, `Ctrl+C`, `Esc`, `?`, and all `F1..F12`/navigation keys pass straight to `vt_input::encode_key_event` (respecting `application_cursor` `CSI`/`SS3` mode, sending `\x1b[5~` / `\x1b[6~` for `PageUp` / `PageDown`). Embedded PTYs scrub `COLUMNS`/`LINES` and multiplexer env vars and emulate `CSI F/E/s/u/?1047/?1048`, `CSI 3 J`, `CSI ?2026` synchronized output, and `\r` overwrites cleanly.
- **Swedish & International `AltGr`:** Printable non-control, non-ASCII-alphabetic characters arriving with `CONTROL | ALT` (such as `@`, `£`, `$`, `{`, `}`, `[`, `]`, `\`, `|`, `~`, `€`, `µ`) encode directly as raw UTF-8 bytes instead of being mangled into `Esc+Ctrl` sequences.
- **`Ctrl+V` Raw `\x16` Preservation:** `FocusedPane::Terminal` does **not** intercept `Ctrl+V` as a clipboard paste shortcut; it forwards raw `0x16` (`\x16`) to the PTY so shell `quoted-insert` and Vim visual-block mode work natively. Paste into a live PTY using terminal bracketed paste (`\x1b[200~...\x1b[201~`) or middle-click.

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
| `z` / `Alt+Z` / `Ctrl+Z` | Toggle sidebar zoom symmetrically (`z`/`Ctrl+Z` hides sidebar and returns to `WRITE`; if `Ctrl+G` just unhid a zoomed sidebar, immediate `z`/`Ctrl+Z` keeps it visible and returns to `WRITE`) |
| `1` … `9` / `Alt+1..9` | Plain `1..9` jumps directly to depth-0 root `1..9`, switches to `ᛇ Grein`, and returns to `WRITE` (2-keystroke switch via `Ctrl+G 1..9`; out-of-range digits are no-ops; `Group` roots keep focus in `MANAGE`; text inputs still receive digits). `Alt+1..9` switches root while staying in `MANAGE`. |
| `Alt+H` / `Alt+L` | Cycle previous/next sibling thread |
| `Ctrl+U` / `Ctrl+D`, `PageUp` / `PageDown` | Scroll right-pane preview up/down half-page (transcript / `⎇ Diff`, or `±5` PTY scrollback rows) |
| `Ctrl+B` / `Ctrl+F` | Scroll right-pane preview up/down full-page (transcript / `⎇ Diff`, or `±10` PTY scrollback rows) |
| `Alt+K` / `Alt+J` | Scroll right-pane preview (`10` lines transcript / `⎇ Diff`, or `±5` PTY scrollback rows) |
| `:` | Open Sidebar Command Palette (`:`) |
| `?` | Open Help modal |
| `q` / `Ctrl+C` | Quit TUI (`q` cleanly detaches without killing running sessions when attached to the background server; in `--standalone`/`--sandbox`, opens confirmation modal if live terminals or busy agent turns are active) |

### `ᛇ Grein` Sidebar Keys

| Key | Behavior |
| :--- | :--- |
| `j` / `↓` and `k` / `↑` | Move selection down / up (requests PTY snapshot when selecting a terminal) |
| `h` / `←` | Fold selected unfolded parent node, or jump selection to parent node/thread |
| `l` / `→` | Unfold selected folded node, or step into its first child |
| `Ctrl+P` / `[` and `Ctrl+N` / `]` | Step to previous (`Ctrl+P` / `[`) or next (`Ctrl+N` / `]`) sibling thread at the current `parent_thread_id` depth while staying in `MANAGE · GREIN` (works without `Alt+` or `Shift+Arrows`) |
| `Space` | Toggle subtree collapse/expand on selected node |
| `H` / `L` | Collapse all (`H`) or expand all (`L`) parent branches |
| `J` / `K` | Jump to next (`J`) or previous (`K`) depth-0 root thread |
| `gg` / `G` | Jump to first (`gg`) or last (`G`) visible item in tree |
| `Enter` | Switch to selected thread and enter `WRITE` mode (or activate selected heading anchor). On a `Group`: activates it while keeping focus in `MANAGE`, or toggles fold if already active |
| `Esc` | Clear active `/` transcript search if present; otherwise activate selected node into `WRITE` mode |
| `n` / `a` | Create a new root Agent thread (or child Agent inside a selected `Group`; note: when `/` transcript search has an active query, `n` steps to the next search match) |
| `c` | Create a structural `Group` folder (nests inside the selected `Group` if one is selected) |
| `f` | Fork a child Agent branch from the selected thread (or create child Agent inside a selected `Group`) |
| `A` | Open **`Select Agent`** modal targeting the selected or active thread (`Enter` new sibling/child-in-group, `s` switch provider, `d` set default) |
| `P` | Open **`Profiles`** picker modal (`Enter` creates a Profile Root in the active directory, `d` sets default profile) |
| `s` / `S` | Spawn a child `>_` Terminal under selected thread (`s`) or a new root `>_` Terminal (`S`) |
| `w` | Ensure/allocate an isolated worktree (or non-Git shadow snapshot) for the selected thread (blocked on `Group` folders) |
| `o` / `Ctrl+O` | Collapse/expand all tool-call and shell-execution cards in the selected thread's transcript and toggle the live plan checklist (blocked on `Group` folders) |
| `/` | Open forward transcript search (`n` next match, `N` prev match, `Esc` clear) |
| `r` | Begin inline `Rename:` prompt (empty input clears custom name back to auto context) |
| `m` | Join/merge selected child branch into its parent (`DecisionLandmark` + `[joined]` badge; blocked on `Group` folders and direct children of a `Group`) |
| `d` | Prompt to delete selected context (`PendingThreadDelete`, blocked if only 1 context remains) |
| `y` | Copy latest assistant reply or terminal screen to clipboard (blocked on `Group` folders) |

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
| `s` / `S` | Spawn a child `>_` Terminal under the active thread (`s`) or a top-level root `>_` Terminal (`S`) in the selected worktree's path and return to `ᛇ Grein` in `WRITE · SHELL` |
| `w` | Allocate an isolated worktree for the active `Target:` thread (guarded when a `Group` is active) |
| `p` | Prune stale Git worktree registrations (`git worktree prune`) |
| `r` | Refresh worktree discovery list and force-reload `⎇ Diff` preview |
| `y` | Copy selected worktree path to clipboard |
| `d` | Prompt to delete selected non-primary worktree (`PendingWorktreeDelete`; refuses `(primary)`, prompts force-delete if dirty, resets attached threads to repo root) |
| `/` | Activate live worktree filter bar (`Enter`/`↑`/`↓` lock filter, `Esc`/`Ctrl+C` clear & exit, `Ctrl+V` paste) |
| `Esc` | Clear non-empty filter query, or return to `ᛇ Grein` in `WRITE` mode |

---

## 5. Mouse Selection, Copy & Paste

Mouse events are handled when no modal is open (`ShowHelp` intercepts wheel scroll `±3` lines, and the `Themes | Colors | Settings` modal intercepts tab/item left & right clicks and wheel scrolling).

| Gesture | Target Pane | Behavior |
| :--- | :--- | :--- |
| **Left click** | Sidebar (`Tree`) | Focus `MANAGE`, select clicked thread/worktree row, and load PTY snapshot / diff preview |
| **Left click** | `Composer` | Focus `WRITE · AGENT` (`Composer`) and clear pane selection |
| **Left drag** | Right pane (`Transcript`, `Terminal`, `WorktreeDiff`) | Pane-scoped cell highlight clamped strictly inside `right_inner` (zero sidebar or `│` border bleed). Freezes a live PTY snapshot during drag, snaps wide CJK/emoji cells, strips trailing spaces, rejoins soft-wrapped lines, and **auto-copies on mouse release** |
| **Double-click** | Right pane | Select word run (`alphanumeric`/`_`, whitespace, or symbol run) and copy to clipboard (`400 ms` click window) |
| **Triple-click** | Right pane | Select logical line and copy to clipboard |
| **`Alt` + drag / click** | Live `Terminal` PTY | Bypasses `vt100` PTY mouse forwarding (`pty_screens` `mouse_protocol_mode`) so pane-scoped Grein selection always works inside `nvim`, `htop`, or `tmux` |
| **Mouse wheel** | Right pane / Sidebar / Help | Scrolls `±3` lines in `Transcript`, `Terminal` scrollback, `WorktreeDiff`, or Help modal; steps selection `±1` row in `MANAGE` sidebar |
| **Middle-click** | `Composer` / `Terminal` / global | Reads X11/Wayland primary selection (`read_primary`), falling back to clipboard (`read_clipboard`), and pastes into the focused input (`Terminal` click focuses `Terminal`; `Composer` click focuses `Composer`) |

### Clipboard & Copy Commands

- **Text & Image Backends (`ChainedClipboardDriver` & `clipboard_image.rs`):** Text copy tries `pbcopy` (macOS), `wl-copy` → `xclip` → `xsel` (Wayland), or `xclip` → `xsel` (X11), plus WSL `clip.exe` / `powershell.exe` fallback, with automatic `OSC 52` fallback (`\x1bPtmux;...\x1b\\` under `tmux`). Image paste (`Ctrl+V` / `Alt+V` / `Option+V` / `Cmd+V`, empty bracketed paste, or dragged local image path in Composer) checks images before text via `pngpaste` → `osascript` (macOS), `wl-paste --no-newline` (Wayland), `xclip` (X11), and WSL `powershell.exe` (`GetImage()` + `GetFileDropList()`, continuing past empty/disconnected WSLg Wayland/X11 sockets and detecting `/proc/sys/kernel/osrelease` when WSL env vars are unset) for `image/png`, `image/jpeg`, `image/webp`, `image/gif`, `image/bmp`, and `image/tiff` up to **10 MiB** (non-LLM formats fall back to staged disk attachments).
- **Keyboard Copy:** `y` (`MANAGE · GREIN`) or `/:copy` (`:copy`) copies the latest assistant reply or PTY screen; `/:copy code` copies the last fenced code block; `/:copy all` copies the full transcript; `Alt+Z` / `Ctrl+G z` / `:zoom` (`/:zoom`) hides the sidebar (`copy zoom`) for distraction-free copying.

---

## 6. Composer `/:<cmd>`, `/clear`, `:` Palette, Modals & `:bind` Customization

### Composer `/:<cmd>`, `/clear` & `:` Sidebar Palette

In **`WRITE · AGENT` (Composer)**, all Grein commands use **`/:<cmd>`** (plus **`/clear`** as a shortcut for `/:clear`), while plain **`/<cmd>`** (`/help`, `/compact`, `/review`, `/cost`, etc.) passes cleanly straight to the ACP agent. In **`MANAGE`**, the Sidebar Command Palette uses **`:<cmd>`** (with a scrollable 5-row dropdown including built-in commands—such as `:mode`, `:model`, `:effort`—plus dynamic `:<provider>` sibling-spawn entries; `Tab` completes, `↑`/`Ctrl+P` and `↓`/`Ctrl+N` cycle, `Ctrl+U`/`Ctrl+W`/`Ctrl+A`/`Ctrl+E`/`Ctrl+V` edit, and `Esc`/`Ctrl+C` or `Backspace` on empty closes).

| Composer (`/:<cmd>`) | `MANAGE` Palette & Aliases | Arguments & Effect |
| :--- | :--- | :--- |
| `/:help` | `/:?`, `:help` | Open Help modal with live `/` fuzzy filter |
| `/:zoom` | `:zoom` | Toggle sidebar zoom (`Alt+Z`) |
| `/:copy` | `:copy` | `/:copy` (last reply or PTY screen), `/:copy code` (last fenced code block), `/:copy all` (full transcript) |
| `/:commands` | `:commands` | Fetch and display ACP-advertised agent slash commands (`available_commands_update`) |
| `/:agent` | `:agent`, `:<provider> [title]` | Bare `/:agent` / `:agent` opens **`Select Agent`** modal. With `<provider> [title]` (or `:<provider> [title]` in palette), spawns a sibling thread inheriting `cwd` and sharing `parent_thread_id` (`None` at root depth 0, `Some(parent)` in sub-trees), then focuses `WRITE · AGENT` |
| `/:profile` | `:profile` | Open **`Profiles`** picker modal, or pass `<name>` to create/apply profile roots |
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
| `/:usage` | `/:context`, `:usage` | Report current context window usage (`used/window` tokens & `%`) in status notice and transcript |
| `/:clear` | `/clear`, `:clear` | Reset the thread's active ACP session and clear its transcript, blocks, live checklist, context usage, thoughts, active tools, and pending attachments |
| `/:cd` | `:cd` | Change active thread working directory (`/:cd <path>`, expanding `~` and relative paths; restarts shell PTY or resets agent ACP session; shows current dir when omitted) |
| `/:worktree` | `/:wt`, `:worktree` | With no args: allocate branch worktree (or shadow fallback). With `[query]`: switch to matching worktree or open filtered `⎇ Worktrees` |
| `/:worktrees` | `:worktrees` | Open `⎇ Worktrees` sidebar view with optional `[filter]` |
| `/:prune` | `:prune` | Prune stale Git worktree registrations (`git worktree prune`) |
| `/:autocomplete` | `:autocomplete` | Toggle or set Composer inline autocomplete (`on` \| `off` \| `status`) |
| `/:theme` | `:theme` | Open the `Themes` tab of the `Themes \| Colors \| Settings` modal, or apply `/:theme <preset>` (`tokyo-night`, `catppuccin-mocha`, `nord`, `gruvbox-dark`, `rose-pine`, `kanagawa`, `dracula`, `everforest`, `one-dark`, `solarized-dark`, `github-dark`, `monokai`, `catppuccin-latte`, `gruvbox-light`, `rose-pine-dawn`, `ansi`) |
| `/:colors` | `/:color`, `:colors`, `:color` | Open the `Colors` tab of the `Themes \| Colors \| Settings` modal to customize the 31 palette tokens |
| `/:settings` | `/:setting`, `:settings`, `:setting` | Open the `Settings` tab of the `Themes \| Colors \| Settings` modal (`Auto/macOS/Linux` keymap selector, interactive zsh `!cmd` toggle, and 12 Footer/Header `[x]` checkboxes) |
| `/:sidebar` | `:sidebar` | Configure sidebar layout: `dynamic [min max]`, `fixed <cols\|pct%>`, `min <10..50%>`, `max <min..60%>`, `overflow <on\|off>`, or shorthand `<cols>` / `<pct%>` |
| `/:keymap` | `:keymap` | Show or switch keymap hint preset: `macos` (`mac`, `leader`) or `standard` (`default`, `linux`), persisted in `grein.db` (`keybinding.preset`) |
| `/:bind` | `:bind` | Bind a `WRITE` action: `/:bind <action> <chords>` / `:bind <action> <chords>` (persists to `grein.db`) |
| `/:unbind` | `:unbind` | Reset an action back to its built-in default: `/:unbind <action>` (removes `grein.db` override) |
| `/:keybinds` | `/:binds`, `:keybinds` | Display current bindings (pass `custom` to show only overridden actions) |
| `/:reload` | `/:reload --server`, `:reload` | Hot-swap an upgraded TUI binary via `exec()` without dropping background sessions (`--server` restarts the background daemon first; requires the background server) |
| `/:quit` | `/:q`, `/:exit`, `:quit`, `:q`, `:exit` | Quit Grein (cleanly detaches from the background server when attached, or exits standalone mode) |

### Inline Prompts & Modals

- **Inline Rename (`r` in `MANAGE` / `:rename`) & Search (`/` in `MANAGE`):**
  - Rename supports `Enter` (save; empty clears custom name), `Esc`/`Ctrl+C` (cancel), `Ctrl+A`/`Home`, `Ctrl+E`/`End`, `Ctrl+U`, `Ctrl+W`, `←`/`→`, `Backspace`/`Del`, `Ctrl+V`, and `AltGr`.
  - Transcript search supports `Enter` (confirm/lock), `Esc`/`Ctrl+C` (clear), `Backspace`, `Ctrl+V`, `AltGr`, and `n`/`N` once confirmed.
- **Help Modal (`?` / `/:help` / `/:?`):**
  - Press `/` to open Smith-Waterman fuzzy filtering across keys, descriptions, section titles, and semantic keywords (e.g. `hide` matches `Alt+Z`/`z`).
  - While filtering: type to match, `Backspace`/`Ctrl+U`/`Ctrl+W` edit, `Enter` locks the filter, `↑`/`Ctrl+P`/`↓`/`Ctrl+N`/`PgUp`/`PgDn`/`Home`/`End` scroll, `Esc`/`Ctrl+C` clears filter.
  - When locked/unfiltered: `j`/`↓`/`k`/`↑`, `Ctrl+D`/`PgDn` (`+10`), `Ctrl+U`/`PgUp` (`-10`), `Ctrl+F` (`+20`), `Ctrl+B` (`-20`), `g`/`Home`, `G`/`End`, mouse wheel (`±3`); `Esc` clears non-empty filter or closes; `q`/`?`/`Enter`/`Ctrl+C` closes.
- **Permission Approval Modal (with `(1/N)` queue badge & `PolicyGate`):**
  - `y`: Allow once (`allow_once`).
  - `a`: Allow always / session (`allow_always`).
  - `t`: Allow for this thread (`always_thread`).
  - `n` / `Esc` / `Ctrl+C`: Deny (`reject_once`).
  - `↑`/`k` and `↓`/`j` + `Enter` (or `1`–`9`): Highlight and submit an explicit ACP permission option.
- **Other Confirmation Modals (Delete Thread, Delete Worktree, Standalone Quit Confirm):**
  - `y` / `Y`: Approve / Confirm.
  - `n` / `N` / `Esc` / `Ctrl+C`: Deny / Cancel.
- **Tabbed `Themes | Colors | Settings` Modal (`:theme`, `:colors`, `:settings` / `/:theme`, `/:colors`, `/:settings`):**
  - **Tab & Mouse Controls:** `Left` / `Right` / `Tab` switch between `Themes`, `Colors`, and `Settings`; mouse left/right clicks select tabs, rows, or toggle/edit actions, and mouse wheel scrolls lists.
  - **`Themes` Tab:** `↑`/`k`, `↓`/`j`, `Home`, `End` live-preview each of the 16 presets with 5-dot swatches and tone tags (`dark` / `light` / `term`); `Enter` saves preset and clears per-slot overrides (confirming the already-saved preset preserves existing overrides); `Esc` / `q` / `Ctrl+C` reverts to previous preset and overrides.
  - **`Colors` Tab:** `↑`/`k`, `↓`/`j` navigate all 31 `THEME_COLOR_FIELDS` tokens (including `table_border`, `table_header`, `heading`, `user_text`, `inline_code`, `code_comment`); `Space` / `c` cycles quick color swatches; `Enter` opens inline color editing (`#rrggbb`, `#rgb`, named ANSI, or `indexed(n)`) with `Ctrl+V` and bracketed paste support, `Enter` to save via `PreferencesPort::save_theme_color_override`, and `Esc` to cancel; `r` / `Backspace` resets the selected token override to its preset default.
  - **`Settings` Tab:** `↑`/`k`, `↓`/`j` select settings (`Home`/`End` jump top/bottom); `Enter` / `Space` (or mouse click) toggles or cycles and persists immediately in `grein.db`:
    - General & Keymap: `Composer autocomplete`, `Sidebar width mode`, `Sidebar overflow marquee`, **`Keymap profile`** (`Auto (<OS>)` / `macOS` / `Linux`), **`Tool approvals`** (`Safe defaults` / `Ask always` / `Auto-approve all`, overlaid with optional `~/.config/grein/policy.toml` & `.grein/policy.toml`), **`[ ] Interactive zsh for ! commands`**, and `Default agent provider` (when >1 provider is available).
    - **Footer (`9` `[x]` checkboxes):** `Compact hints` (`[x]`), `Git branch` (`[x]`), `Provider` (`[x]`), `Mode` (`[x]`), `Model` (`[x]`), `Effort` (`[x]`), `Context usage` (`[x]`), `Subagents` (`[x]`), `Hide 0 subagents` (`[ ]`).
    - **Transcript Header (`3` `[x]` checkboxes):** `Project / repo` (`[x]`), `Git branch` (`[ ]`), `Model / mode` (`[ ]`).
    - `Esc` / `q` / `Ctrl+C` closes the modal.
- **Agent Config Picker (`/:model`, `/:mode`, `/:thinking`, `/:effort`):**
  - `↑`/`k`, `↓`/`j`: Move selection.
  - `Tab` / `BackTab` / `d`: Toggle scope between `[This branch only]` and `[Default for new branches]`.
  - `Enter`: Apply config; `Esc` / `q` / `Ctrl+C`: Close.
- **`Select Agent` Modal (`A` in `MANAGE`, `:agent`, or `/:agent`):**
  - Displays `Active: <provider> · Default: <provider>`, `● ready` / `not found` status with `(active)` / `(default)` / `(active, default)` tags, an `Install:` hint when an unavailable provider is highlighted, and sidebar/status-bar badges (`[<provider>]` in `ᛇ Grein` rows, `<provider> · <mode> · <model> · <effort>` in the status bar).
  - `↑` / `k` (`K`) and `↓` / `j` (`J`): Move selection up / down.
  - `Home` / `End`: Jump to first / last provider.
  - `Enter`: Spawn a new sibling agent thread using the selected provider (inherits `cwd`, shares `parent_thread_id`, closes modal, and focuses `WRITE · AGENT`). Blocked with an install hint or `PATH` notice if the provider is `not found`.
  - `s` (`S`): Switch the target agent thread's provider (resets its active ACP session when changed while preserving conversation history; refuses on `>_` shell threads).
  - `d` (`D`): Set the selected provider as global default (persists `[ui].default_agent_provider` in `UserPrefsStore` `grein.db`; keeps modal open).
  - `Esc` / `q` (`Q`) / `Ctrl+C`: Close modal (`↑/↓/j/k Select · Enter New sibling · s Switch · d Default · Esc/q Close`).

### Two-Tier Keymap Profiles (`Settings` & `:keymap` / `/:keymap`)

Keymap profiles follow Grein's Two-Tier architecture (`KeymapProfileProvider` SPI with `MacOsKeymapProvider` and `LinuxKeymapProvider` leaf plugins):

- **Live `Keymap profile` in `Settings`:** Cycles **`Auto (<OS>)`** → **`macOS`** → **`Linux`** (persisted in `grein.db` under `ui.keymap_profile`), updating `app.keymap` immediately without restarting.
- **Command Toggle (`:keymap <preset>` / `/:keymap <preset>`):** Pass no arguments to view the active preset, or pass `macos` (`mac`, `leader`) or `standard` (`default`, `linux`) to switch hints under `keybinding.preset`:
  - **`macos` (`MacOsKeymapProvider` — Auto-selected on macOS):** Detailed hints (when `Compact hints` is off) and `?` Help modal emphasize `Ctrl+G`-first shortcuts (`Ctrl+G manage · Ctrl+G z sidebar · PgUp/PgDn scroll · Ctrl+G 1..9 root`, plus `Ctrl+G Ctrl+P/N, [/]` in Help) without `Alt+` or `Shift+Arrow` clutter. **All `Alt+` and `Shift+Arrows` bindings stay active** whenever your terminal sends them, while `Ctrl+G` workflows preserve Swedish/Nordic/European `Option` symbols (`@`, `[`, `]`, `{`, `}`, `\`, `|`, `~`).
  - **`standard` (`LinuxKeymapProvider` — Auto-selected on Linux/non-macOS):** Detailed hints and `?` Help modal display `Alt+Z`, `Alt+K`/`Alt+J`, `Alt+H`/`Alt+L`, `Alt+1..9`, and `Shift+↑/↓/←/→` hints.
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
| `toggle_zoom` | `zoom` | `alt+z` | Toggle sidebar zoom |
| `scroll_up` | `page_up`, `scrollback_up` | `alt+k` | Scroll terminal/transcript/`⎇ Diff` up |
| `scroll_down` | `page_down`, `scrollback_down` | `alt+j` | Scroll terminal/transcript/`⎇ Diff` down |
| `prev_sibling` | `previous_sibling`, `sibling_prev` | `alt+h` | Switch to previous sibling thread |
| `next_sibling` | `sibling_next` | `alt+l` | Switch to next sibling thread |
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
| `command_palette` | `palette`, `cmd` | `unbound` | Open sidebar command palette |
| `help` | `show_help` | `unbound` | Open help modal |
| `toggle_cards` | `cards` | `ctrl+o` | Toggle tool/shell cards |
| `copy_reply` | `copy` | `unbound` | Copy last reply or terminal screen |
| `quit` | `exit` | `unbound` | Quit Grein |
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
    - **Apple `Terminal.app` (`apple-terminal`):** On pre-Tahoe `Terminal.app`, `grein terminal setup --apply` binds `Shift+Up`/`Down`/`Left`/`Right` (`\x1b[1;2A`/`B`/`D`/`C` under `keyMapBoundKeys` for `$F700`–`$F703`) and enables `useOptionAsMetaKey = true` on target profiles in `com.apple.Terminal.plist` (and writes an importable XML snippet at `$XDG_CONFIG_HOME/grein/apple-terminal/grein.terminal`). **macOS `cfprefsd` warning:** Quit `Terminal.app` completely (`Cmd+Q`) before/after `--apply` or `--revert` and relaunch it so `cfprefsd` reloads the plist instead of overwriting changes from its in-memory cache.
    - **iTerm2 (`iterm2`):** Writes an isolated **iTerm2 Dynamic Profile** JSON file (`~/Library/Application Support/iTerm2/DynamicProfiles/`) instead of mutating `com.googlecode.iterm2.plist`, keeping your existing profiles clean and making `--revert` non-destructive. (If you also want single-chord `Alt+` shortcuts, set Left/Right Option to **Esc+** under *Profiles → Keys*, noting this replaces Option symbol composition on that key.)
    - **Ghostty (`ghostty`):** Updates Ghostty's configuration file—located on macOS at `~/Library/Application Support/com.mitchellh.ghostty/config` (or `$XDG_CONFIG_HOME/ghostty/config` / `~/.config/ghostty/config` on Linux).
    - **Kitty (`kitty`), WezTerm (`wezterm`), Alacritty (`alacritty`):** Send `Shift+Arrows` and `truecolor` out of the box; `grein terminal setup` ensures `Shift+Enter` / extended key reporting is enabled cleanly with reversible backups.
    - **`tmux` (`tmux`):** Configures `set -s extended-keys always`, `set -g extended-keys-format csi-u`, `set -sg escape-time 10`, and `set -g allow-passthrough on` in `tmux.conf`. While `TerminalInputDecoder` now decodes `modifyOtherKeys` format 2 (`CSI 27;...~`), pairing `extended-keys always` with `extended-keys-format csi-u` gives full Kitty/CSI-u disambiguation across `tmux` panes, and `allow-passthrough on` enables `ChainedClipboardDriver`'s `\x1bPtmux;...\x1b\\` `OSC 52` clipboard fallback.
    - **`zellij` (`zellij`):** Configures Zellij pane/keybinding compatibility in Zellij's config directory cleanly and reversibly.
- **Running `tmux` inside Grein's embedded `>_` PTY:** Embedded shells scrub `TMUX` and `TMUX_PANE` on spawn and trigger `alternate_screen` passthrough automatically when you launch nested `tmux`, `nvim`, or `helix` inside a Grein terminal.
