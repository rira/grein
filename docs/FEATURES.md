# Grein Features Guide

This guide covers every implemented workflow and subsystem in **grein** for users and contributors. For a full key-by-key map see [`KEYBINDINGS.md`](./KEYBINDINGS.md); for internal ports and persistence schemas see [`ARCHITECTURE.md`](./ARCHITECTURE.md).

---

## 1. `ᛇ Grein` DAG Sessions

Conversations in **grein** form a Git-like **Pure-Tree Directed Acyclic Graph (DAG)** forest of immutable turn nodes (`ConversationNode`) and explicit branch heads (`Thread`):

- **Independent Roots (`ᛉ`), Structural `Group` Folders (`▾` / `▸`), Sibling Spawns & Child Branches (`├─` / `└─`):**
  - Top-level roots (`parent_thread_id = None`) are indexed `1..9` in the sidebar and start with completely isolated context. Create a fresh root agent via `n` (`MANAGE`), `Ctrl+G n`, or `/:root` (`/:new`, or `:new` in palette).
  - **Structural `Group` Folders (`ThreadKind::Group`):** Organize threads into collapsible folders via `c` (`MANAGE · GREIN`) or `/:group [title]` (`/:folder [title]`). Creating a group while a group is selected nests it inside that group; pressing `n`, `a`, `f`, or `A` → `Enter` on a group creates a child agent inside it, while `s` spawns a child shell and `S` spawns a root shell. Selecting a group displays the **`Group Overview`** pane (`group_pane.rs`) with child status summaries and quick-key hints, sets the status pill to `GROUP` / `MANAGE · GROUP`, and keeps focus in the sidebar (hiding the Composer). Groups block unsupported actions (`w`, `m`, `o`, `y`, `/:cd`, `/clear`, and switching provider `s` in `Select Agent`) cleanly.
  - Sibling agent threads in the current tree level spawn via `A` (`Select Agent` modal → `Enter`), `/:agent <provider> [title]`, or `:agent` / `:<provider> [title]`, inheriting the target thread's `cwd` and sharing its `parent_thread_id` (`None` at root depth 0, `Some(parent)` inside sub-trees).
  - Child branches fork from the active or selected agent thread via `f` (`MANAGE`) or `/:fork` (`/:branch`, `/:grein`, `:fork`), recording an explicit `parent_thread_id` and `parent_node_id`.
- **Sibling & Root Isolation:**
  - When compiling prompts, a forked branch inherits only its ancestor trunk up to `parent_node_id` plus its own turns. Sibling branches and separate roots are strictly excluded—no global blackboard scratchpad leaks across tasks.
- **Session Reset (`/clear` & `/:clear`) & Directory Switching (`/:cd <path>`):**
  - Running `/clear` or `/:clear` in Composer (or `:clear` in `MANAGE`) clears the thread's transcript, blocks, live checklist, context usage, active tool indicators, and pending attachments while resetting its ACP session (`ResetThreadSession`) on the backend.
  - Running `/:cd <path>` (or `:cd <path>` in `MANAGE`) updates the active thread's persisted `cwd` (expanding `~` and relative paths against the current directory), restarting live `>_` terminal PTYs in the new directory or resetting the ACP session when an agent thread's `cwd` changes.
- **Subtree Collapsing & Tree Navigation:**
  - Collapse or expand individual subtrees in `MANAGE` mode with `Space`, or use `h`/`←` (fold current node or jump to parent) and `l`/`→` (unfold or step into first child while staying in `MANAGE`). Pressing `Enter` on an already-active `Group` also toggles its fold (`▸ (+N)`).
  - `H` collapses all branches; `L` expands all branches. Collapsed rows render `▸ (+N)` showing hidden descendants.
  - From `WRITE` mode, `Shift+↑`/`Shift+↓` (and `Alt+H`/`Alt+L`) step between siblings at the current `parent_thread_id` level, `Shift+←` ascends to the parent thread, `Shift+→` descends to the last-visited (or first) child, and `Alt+1..9` jumps directly to root `1..9`.
  - **Zero-Config Stock macOS & Nordic/European `MANAGE` Parity:** Without requiring `Alt+` or `Shift+Arrows`, `Ctrl+G` followed by `1..9` jumps directly to root `1..9` and returns to `WRITE`; `Ctrl+G z` / `Ctrl+G+z` (pressing `Ctrl+G` followed by `z` or `Ctrl+Z`, while clearing any stale palette/filter/search sub-state on entry) toggles sidebar zoom symmetrically (hides from `WRITE`, or unhides and stays visible when reopening `WRITE` via `Ctrl+G` then `z`/`Ctrl+Z`); and in `MANAGE · GREIN`, `Ctrl+P`/`Ctrl+N` (or `[`/`]`) step siblings at the current depth. Switch keymap profiles anytime in `Settings` (`Auto / macOS / Linux`, backed by `KeymapProfileProvider`) or via `/:keymap` / `:keymap`.
- **Configurable Transcript Header & Unified `[custom name] auto context` Naming:**
  - Rename any context inline with `r` (`MANAGE`) or `/:rename <title>` (an empty rename clears the custom name back to auto-only).
  - **Agents (`ᛉ`):** In the sidebar, display their ACP session auto-title (`Title`), or `[custom name] Title` when renamed (suppressing generic placeholders such as `Main`, `Root N`, `Branch N`, or `Untitled`). In the right-hand workspace header (`format_agent_pane_title`), active agents render `✦ org/repo` (resolved from `remote.origin.url` via `ThreadMeta.git_remote`) or `✦ ~/path` in non-Git directories—matching `>_ $(pwd)`—and `✦ [custom] · org/repo` when renamed. Toggle header segments in `Settings` via the 3 Transcript Header `[x]` checkboxes (`Project / repo`, `Git branch` → `· ⎇<branch>`, and `Model / mode` → `· <mode>/<model>`).
  - **Terminals (`>_`):** Display their live `cwd` (`~/projects` or `worktree: <slug>`), or `[custom name] ~/projects` when renamed.
- **Manual `/:join` & Decision Synthesis:**
  - Pressing `m` (`MANAGE`) or running `/:join [summary]` (`/:merge`, `:join`) commits a synthesized `DecisionLandmark` node directly onto the parent branch's `active_leaf_id` and badges the child `[joined]` (joining into a `Group` parent is blocked).
  - If the parent thread holds an active ACP session, the joined summary is delivered append-only as `[Joined Context]` on its next turn—preserving LLM prompt KV caches.
- **Live Checklist, Isolated Subagents, Compact Tool Groups, Footer Hints & Telemetry:**
  - **Live Checklist (`checklist.rs` & `ClaudeTaskTracker`):** Tracks ACP `plan` updates as well as Claude Code's `TodoWrite`, `TaskCreate`, and `TaskUpdate` tool calls (`rawInput` / `claudeToolName` extraction), rendering a collapsible step checklist and active tool spinner strip above the Composer (up to 6 visible rows with `+N more` overflow).
  - **Isolated `Subagents` Strip (`ListenerToolTracker` & `parentToolUseId`):** Active subagents—both `invoke_subagent` and Claude `Agent`/`Task` calls—render in a dedicated `Subagents` strip above the status bar (up to 5 visible rows with `●`/`✓`/`✖`, `Agent(type: role)`, optional model, live activity, and elapsed timer, plus `+N more` overflow). Child tool calls carrying `parentToolUseId` route directly into the matching subagent's live activity instead of cluttering the parent transcript.
  - **Compact Grouped Tool Calls (`Ctrl+O` / `o`):** Completed non-error tool calls default to collapsed; two or more contiguous collapsed tool calls coalesce into a single `▶ ✓ N tool calls (<summaries>) · <elapsed>  [Ctrl+O]` summary row (`render_tool_call_group`). Failed tool calls stay expanded. Toggle all tool/shell cards and the live checklist anytime via `Ctrl+O` (`ToggleCards` in `WRITE · AGENT` or `MANAGE`) or `o` (`MANAGE · GREIN`).
  - **Compact Default Footer, Live `mode · model · effort` Telemetry & `ctx X/Y (%)` Gauge:** By default (`compact_hints = true`), `WRITE` mode displays a minimal footer hint (`Ctrl+G manage · /:help`, `Esc cancel · Ctrl+G manage` when busy, `Ctrl+G manage` in live shells, or `exited · Enter restart · Ctrl+G manage` on exited shells—reflecting custom `enter_manage_mode` bindings). On the right, the status bar renders live `mode` (`theme.warning`, omitting generic `"agent"`), concrete `model` display name (`theme.text`, omitting generic `"default"`), `effort` (`theme.muted`), live status, `ctx X/Y (%)` (`muted` < 70%, `warning` 70–89%, bold `error` ≥ 90%; run `/:usage` or `/:context` for exact token counts), and `N subagents`—each independently toggleable via the 9 Footer `[x]` checkboxes in `Settings`.

---

## 2. `⎇ Worktrees` & Non-Git Shadow Fallback

Worktree isolation is opt-in per thread via `w` (`MANAGE`) or `/:worktree` (`/:wt`).

### Branch-Based Allocation & Primary-Root Anchoring
- **Non-default branches** (anything other than `main`, `master`, or detached `HEAD`): allocates under `$XDG_DATA_HOME/grein/worktrees/` (scoped to `<primary_repo_root>`) for `<branch-slug>` on branch `<branch>-wt`, auto-suffixing `-2`, `-3`, … on directory, registered-worktree, or branch-ref collisions.
- **Default / detached (`main`, `master`, or detached `HEAD`):** allocates under `$XDG_DATA_HOME/grein/worktrees/` (scoped to `<primary_repo_root>`) for `<thread_id>` on branch `worktree-<thread_id>`.
- **Primary-root anchoring & zero repo pollution:** Allocation always resolves `<primary_repo_root>` via `git worktree list --porcelain` and delegates path resolution to `grein-core::paths` (`$GREIN_DATA_DIR/worktrees/` ahead of `$XDG_DATA_HOME/grein/worktrees/`, `$GREIN_STATE_DIR/workspaces/` ahead of `$XDG_STATE_HOME/grein/workspaces/`, and `$GREIN_RUNTIME_DIR/` ahead of `$XDG_RUNTIME_DIR/grein/`)—so linked worktrees never nest inside another worktree and repositories remain free of `.grein/` files or `.git/info/exclude` mutations.

### Non-Git Shadow Snapshot Fallback
Outside Git repositories (or when `git` is unavailable on `$PATH`), `grein-workspace` falls back to ephemeral **Shadow Snapshots** under `$GREIN_CACHE_DIR/shadow/` (or `$XDG_CACHE_HOME/grein/shadow/`, scoped to `<primary_dir>` and `<thread_id>`):
- Clones files via copy-on-write reflinks (`cp --reflink=auto` on Linux, falling back to plain file copy—never hard links) while excluding `.git`.
- Computes unified diffs against the primary directory with an embedded line-diff engine and merges verified additions, modifications, and deletions back cleanly.

### Composer `/:worktree` Popup & `⎇ Worktrees` Sidebar
- **Composer `/:wt ` / `/:worktree ` popup & `/:wt` command:** Typing `/:wt ` or `/:worktree ` opens a live popup of discovered worktrees prioritizing the active repository (`↑`/`↓` navigate, `Tab` completes, `Enter` allocates or switches); submitting `/:wt` / `/:worktree [query]` executes Grein's worktree command directly.
- **`⎇ Worktrees` view (`Tab` in `MANAGE` or `/:worktrees [filter]`):**
  - Lists discovered worktrees grouped by repository (active repository first, `(primary)` pinned first), showing `●` for the active worktree, `*N` dirty counts, `[N]` attached thread badges, `/` live filtering, and `h`/`l`/`H`/`L` repo folding.
  - **Synced `Target:` footer:** Automatically tracks the active/selected thread (`Target: <thread> · <M> repos · <N> wt`).
  - **Direct launch & attach actions:** `Enter` attaches the target thread to the selected worktree, `n` creates a `[n]ew` fresh Agent root thread directly inside that worktree, `s` spawns a child `>_` shell under the active thread, and `S` spawns a top-level root `>_` shell there—all four (plus `Ctrl+G` and `Esc`) return automatically to `ᛇ Grein` in `WRITE` mode. (`Enter` and `w` guard cleanly when a `Group` folder is active.)
  - **Live `⎇ Diff` Preview:** Right pane renders `Repo:`, `Path:`, human-readable `Attached:` thread display names (never raw UUIDs), and colorized `git status --short --branch`, `--stat`, and `git diff HEAD` output (up to 400 lines, scrollable with `Ctrl+U/D`, `Ctrl+F/B`, `Alt+K/J`, or mouse wheel).
  - **Safe cleanup & ACP preservation:** `p` (`/prune`) prunes stale worktree registrations; `r` refreshes; `y` copies the worktree path; `d` safely removes non-primary worktrees (confirming when dirty or attached and moving attached threads back to `repo_root`). Attaching an agent thread already targeting the primary worktree (including default `cwd = None`) preserves its active ACP session without resetting.

---

## 3. Embedded `>_` PTY Terminals

Launching `grein` opens directly into `WRITE · SHELL` inside `$SHELL`:

- **Environment, `IXON` Flow Control & VT100 Fidelity:** Child shells receive `GREIN=1` with inherited multiplexer variables (`TMUX`, `TMUX_PANE`, `STY`, etc.) scrubbed cleanly, and `IXON` cleared on the slave PTY (`disable_pty_ixon`) so `Ctrl+S` passes through without freezing terminal output. The VT100 screen engine renders 24-bit RGB and indexed colors, bold/italic/underline/inverse styles, and wide CJK/emoji continuation cells (clamping VS16/VS15 variation-selector widths cleanly so adjacent cells never corrupt or overwrite).
- **1,000-Line Scrollback Ring Buffer:** Non-alternate-screen output scrolls into a 1,000-row ring buffer (`Alt+K`/`Alt+J`, `Ctrl+U/D`/`Ctrl+F/B` or `PageUp`/`PageDown` in `MANAGE`, or mouse wheel); typing into a scrolled-back PTY snaps cleanly back to the live prompt.
- **Terminal Query Scanner & `OSC 7` CWD Sync:** Responds to `DSR` (`CSI 5n`, `CSI 6n`, `CSI ?6n`), `DA1` (`CSI c`), `DA2` (`CSI >c`), and `OSC 10`/`11` foreground/background color queries, while syncing live working directories via `OSC 7` with OS process polling fallback (`/proc/<pid>/cwd` on Linux, `lsof` on macOS).
- **Swedish & International `AltGr` + Key Passthrough:** `CONTROL | ALT` printable non-alphabetic characters (e.g., `@£${}[]\~|€`) encode directly as UTF-8 into both PTY and Composer/palette inputs. In `WRITE · SHELL`, native shell keys (`Tab`, `Shift+Tab`, `PageUp`, `PageDown`, `Ctrl+O/Y/N/P/E/T/Q/F/S`, `Esc`, `?`) pass straight to `$SHELL`, and when an alternate-screen app (`nvim`, `htop`, `less`, `tmux`) is active, `Alt+K/J/H/L` and `Shift+Arrows` also pass through untouched.
- **Clean Running Borders & Lifecycle Controls:** Running shells keep uncluttered `>_ <cwd>` pane borders and status bar hints (omitting noisy `"● live"` pills), while exited shells display `✓ exit 0`, `✗ exit <code>`, or `✓ exited`; once exited, `Enter` restarts the PTY and `Esc` switches to `MANAGE`. Spawn a root shell directly via `S` (`MANAGE`) or `/:term --root [cwd]` (or `/:terminal --root`), and switch a live shell's directory anytime via `/:cd <path>`.

---

## 4. Composer `/:<cmd>`, Clipboard Images, Markdown & Autocomplete

- **Grein `/:<cmd>` vs. ACP `/<cmd>` & `/clear` Routing:**
  - **Grein Composer Commands (`/:<cmd>`):** Prefixing a Composer command with `/:` invokes Grein's built-in commands directly (`/:theme`, `/:colors`/`/:color`, `/:settings`/`/:setting`, `/:usage`/`/:context`, `/:group`/`/:folder`, `/:cd <path>`, `/:clear`, `/:help`/`/:?`, `/:agent`, `/:model`, `/:mode`, `/:thinking`/`/:effort`, `/:worktree`/`/:wt`, `/:term --root`, `/:copy`, `/:zoom`, `/:quit`, etc.). Unknown `/:<cmd>` inputs surface `Unknown grein command: :<name>` locally without leaking to the agent.
  - **ACP Pass-Through (`/<cmd>`) & `/clear`:** Plain `/<cmd>` submissions (`/help`, `/compact`, `/review`, `/cost`, `/model`, custom agent skills, etc.) pass cleanly to the ACP agent—except `/clear` (and `/:clear`), which resets the thread's ACP session and clears the transcript locally.
- **Visual Multiline & Readline Editing:** `Shift+Enter`, `Ctrl+J`, `Alt+Enter`, or `Ctrl+Enter` inserts a newline; `Enter` submits prompts, `/:<cmd>` / `/clear` commands, ACP `/<cmd>` prompts, or `!command` inline shell commands. `↑`/`↓` navigate wrapped visual lines while preserving horizontal column (`composer_desired_col`), and `PageUp`/`PageDown` scroll the active transcript (`±10` lines). Full readline bindings (`Ctrl+A/E/B/F/D/K/U/W`, `Alt+←/→/B/F/D/Backspace`, `Ctrl+Y` kill-ring yank, `Ctrl+V`/`Cmd+V` clipboard paste, `Ctrl+C` cancel/clear) are supported.
- **Clipboard Image Paste & ACP Delivery (`clipboard_image.rs`):**
  - Pressing `Ctrl+V`, `Cmd+V` (`SUPER+V`), or receiving an empty bracketed paste (`Event::Paste("")`) in Composer checks native clipboard image readers when text clipboard is empty or unavailable: `pngpaste` → `osascript` (`public.png` / `public.tiff` → PNG) on macOS, `wl-paste` (falling back to `xclip`) on Wayland, and `xclip` on X11 (`image/png`, `image/jpeg`, `image/webp`, `image/gif`, up to **10 MiB**).
  - Attached images stage into `pending_attachments` (formatted as `[img N · PNG · XKB]` chips via `format_attachment_chip` / `render_composer_attachment_chips`, popped with `Backspace` on an empty buffer, cleared with `Ctrl+U` on empty buffer or `Ctrl+C`, and submittable with or without text).
  - When the active ACP agent advertises `agentCapabilities.promptCapabilities.image = true`, `submit_prompt_with_images` delivers native ACP `image` content blocks alongside `text`; otherwise `InProcessEngine` writes decoded files under `<state_dir>/attachments/<id>.<ext>` and prepends `[Attached image: <path>]` to the prompt.
- **Live Composer & User-Turn Markdown Formatting:**
  - **Composer (`style_composer_markdown`):** Styles `` `inline code` `` (`inline_code`), `*italic*`, `**bold**`, `***bold italic***`, `~~strikethrough~~`, and fenced code blocks (```` ```lang ... ``` ```` / `~~~lang ... ~~~`) with language syntax + `code_comment` highlighting as you type. Raw markdown delimiters (`*`, `**`, `***`, `` ` ``, `~~`, and code fences) remain visible in `muted` and editable in-place without shifting cursor positions or wrap stops.
  - **Transcript, Tables & Readability Styling (`markdown/{mod,table,inline}.rs`):** Submitted prompts render via `render_user_markdown_lines_with_width_and_theme` with `user_accent` (`❯ `) and `user_text`, placing `❯` cleanly above leading code fences so block borders align flush on the left margin and roundtripping raw `# User:` fence fallbacks without bogus heading anchors. Both assistant (`render_markdown_lines_with_width_and_theme`) and user turns render unlabeled (```` ``` ````) and `console`/`text` (`Lang::Plain`) code fences with `╭───` / `╭─ console ─` / `╰───` frames, `│ ` gutters in `muted`, and content in `inline_code`, while syntax-highlighted languages apply `code_comment`. GFM pipe-delimited Markdown tables (`table.rs`: `try_parse_table`, `render_table`) support escaped `\|`, `:---`/`:---:`/`---:` column alignments, proportional column wrapping within `max_width`, Unicode box-drawing borders (`┌┬┐`, `├┼┤`, `│`, `└┴┘`, with row dividers on wrapped rows) in `table_border`, elevated `status_bar_bg` table headers (`BOLD` in `table_header`), and `╞═══╪═══╪═══╡` header dividers across all 16 themes. Headings (`#`–`######`) render bold in `heading`, both ordered (`1. `) and unordered (`• `) list markers share `accent_secondary` with directional arrows (`→`, `←`, `↔`, `->`, `=>` via `parse_inline_spans_with_theme_and_arrow`), `│ ` italic blockquotes (`>`) render in `muted`, and horizontal rules (`---`/`***`/`___`) render as `─` dividers in `table_border`.
- **3-Tier Inline Ghost-Text Word Autocomplete (`WRITE · AGENT`):**
  1. **Tier 1 (`SlashOrWorkspace`):** Typing `/:` completes Grein's `/:<cmd>` commands exclusively (`/:theme`, `/:colors`, `/:settings`, `/:usage`, `/:group`, `/:cd`, `/:clear`, …), while typing `/` completes `/clear` plus ACP-advertised `available_commands_update` commands (`AgentCommandsUpdated` syncs immediately). Also completes `@file` workspace paths, workspace paths/basenames (up to 5,000 files via `git ls-files` or directory walk), and Git branches/worktrees.
  2. **Tier 2 (`TranscriptOrHistory`):** Col-0 full-line recent prompt recall from SQLite history, plus identifiers from the active transcript (last 256 KB) and prompt history words (`>= 2` chars).
  3. **Tier 3 (`DictionaryWord`):** Embedded **6,878-word** English & software engineering wordlist (`>= 3` ASCII alphabetic chars, matching typed `lower`/`Title`/`UPPER` casing).
- **Completion Controls & Ghost-Text Styling:** `Tab` or `Ctrl+Y` accepts, `Shift+Tab` or `Ctrl+N` cycles next, `Ctrl+P` cycles previous, and `Ctrl+E` dismisses active ghost text (or moves to line end when inactive). Inline suggestions render in the active theme's italic `ghost_text` slot for crisp separation from typed input. Toggle and persist via `/:autocomplete [on|off|status]` or `:autocomplete`.

### `!command` Inline Shell Execution (`WRITE · AGENT`)

Prefixing a `Composer` submission with `!` in `WRITE · AGENT` executes an inline shell command and renders a collapsible `ShellExecution` transcript card without switching panes:

- **PTY, `GREIN_BANG=1`, `shellrc` & Interactive Zsh:** Runs in the user's configured `$SHELL -c` (falling back to `/bin/sh`) inside a `40×120` PTY session with `GREIN=1`, `GREIN_BANG=1`, your terminal's `PATH`, full `$SHELL` syntax, and color TTY detection (without breaking downstream pipes via `CLICOLOR_FORCE`). Automatically sources `~/.config/grein/shellrc` (`$XDG_CONFIG_HOME/grein/shellrc`, or custom `("ui", "bang_shell_rc")`) when present, and supports an optional **`Interactive zsh for ! commands`** `[x]` checkbox in `Settings` (running `zsh -i +m -o no_zle -c` when `$SHELL` is `zsh`).
- **Non-Interactive I/O Guardrails:** Binds `stdin` to `/dev/null` and detaches `/dev/tty` via `setsid` so commands never block on interactive prompts.
- **Stateless in Thread `cwd`:** Every `!command` invocation is **stateless** in the thread's `cwd` (`cd` and transient shell state do not carry over between commands). Use `/:cd <path>` or `/:wt` (`/:worktree`) to switch directories, or open a `>_` embedded terminal tab with `s`/`S` in `MANAGE` (or `/:term` / `/:term --root`) for persistent stateful shells or interactive TUIs.
- **Timeouts, Truncation & Card Controls:** Enforces a **30 s** process-group timeout (terminating child pipelines cleanly and surfacing a timeout notice in `stderr`), a **64 KiB per-stream** truncation cap (`stdout` and `stderr`), and collapsing/expanding transcript cards via `Ctrl+O` or `o` in `MANAGE` mode.

---

## 5. Themes, Tabbed Settings Modal, Two-Tier Keymaps, Fuzzy Help & Copy/Paste

- **Tabbed `Themes | Colors | Settings` Modal (`/:theme`, `/:colors`, `/:settings` or `:` palette):**
  - Open directly to a tab via `:theme` / `/:theme` (or pass `/:theme <preset>` to apply immediately), `:colors` / `/:colors` (aliases `:color` / `/:color`), or `:settings` / `/:settings` (aliases `:setting` / `/:setting`). Switch tabs with `Left`/`Right` or `Tab`, and interact with tabs, rows, and scrolling via mouse left/right clicks and wheel scroll.
  - **`Themes` Tab (16 Curated Presets with Live Preview):** Preview **12 dark** (`tokyo-night`, `catppuccin-mocha`, `nord`, `gruvbox-dark`, `rose-pine`, `kanagawa`, `dracula`, `everforest`, `one-dark`, `solarized-dark`, `github-dark`, `monokai`), **3 light** (`catppuccin-latte`, `gruvbox-light`, `rose-pine-dawn`), and **1 terminal** (`ansi`) presets with 5-dot swatches (`accent`, `accent_secondary`, `success`, `warning`, `error`) and tone tags. Confirming the already-saved preset preserves existing per-token `Colors` overrides (switching to a different preset clears overrides).
  - **`Colors` Tab (31 Customizable Tokens in `THEME_COLOR_FIELDS`):** Customize all 31 palette tokens—`bg`, `panel_bg`, `status_bar_bg`, `selection_bg`, `selection_fg`, `selection_bar`, `border_focused`, `border_unfocused`, `table_border`, `table_header`, `heading`, `text`, `user_text`, `inline_code`, `code_comment`, `muted`, `ghost_text`, `accent`, `accent_secondary`, `user_accent`, `dirty`, `success`, `error`, `warning`, `diff_add`, `diff_del`, `diff_hunk`, `pill_write_bg`, `pill_write_fg`, `pill_manage_bg`, and `pill_manage_fg`. Cycle quick swatches with `Space`/`c`, press `Enter` for inline `#rrggbb` (or `#rgb`, named ANSI, `indexed(n)`) editing with `Ctrl+V` and bracketed paste support (sanitized to single-line non-control values), or press `r`/`Backspace` to reset a token back to the preset default. Each change persists per-token in `grein.db` via `PreferencesPort::save_theme_color_override` → `UserPrefsStore::set_theme_color_override`.
  - **`Settings` Tab (Pluggable Keymaps, Interactive Zsh & 12 Chrome Checkboxes):** Toggle `Composer autocomplete`, `Sidebar width mode`, `Sidebar overflow marquee`, live **`Keymap profile`** (`Auto (<OS>)` / `macOS` / `Linux` via `KeymapProfileProvider`), **`[x] Interactive zsh for ! commands`**, **9 Footer `[x]` checkboxes** (`Compact hints`, `Git branch`, `Provider`, `Mode`, `Model`, `Effort`, `Context usage`, `Subagents`, `Hide 0 subagents`), **3 Transcript Header `[x]` checkboxes** (`Project / repo`, `Git branch`, `Model / mode`), and `Default agent provider` (when multiple providers are registered)—all persisted in `grein.db`.
- **Automatic 256-Color Terminal Fallback & `ghost_text` Contrast:** At render time on interactive TTYs, Grein detects truecolor capability from `COLORTERM` (`truecolor`/`24bit`), `TERM_PROGRAM` (`iTerm.app`, `WezTerm`, `ghostty`, `vscode`), `KITTY_WINDOW_ID`, `GHOSTTY_RESOURCES_DIR`, or `TERM` (`truecolor`/`24bit`). On non-truecolor TTYs (such as pre-Tahoe Apple `Terminal.app` or SSH/`tmux` without `COLORTERM=truecolor`), RGB palette slots are automatically downsampled to the nearest xterm 256-color cube (`16..=231`) or grayscale (`232..=255`) index while preserving contrast between `text`, italic `ghost_text`, and `panel_bg` across all 16 themes.
- **Fuzzy-Filtered Help Modal (`?` or `/:help` / `/:?`):** Press `/` inside the Help modal for Smith-Waterman-style fuzzy filtering across keys, descriptions, sections, and semantic keywords (e.g., `"hide"` matches `Alt+Z`/`z`). Press `Enter` to lock the filter and scroll with `j`/`k`; press `Esc` once to clear the filter or again to close.
- **Pane-Scoped Mouse Selection & Copy/Paste:**
  - Dragging in the right pane selects strictly inside `Transcript`, `Terminal`, or `WorktreeDiff` inner coordinates—eliminating sidebar and `│` border bleed—while rejoining soft-wrapped lines, stripping trailing padding, snapping wide PTY cells, and freezing live PTY snapshots during drag.
  - **Double-click** selects a word; **triple-click** selects the logical line; **`Alt+drag`** overrides PTY mouse forwarding so selection always works inside `nvim`/`htop`/`tmux`.
  - Release auto-copies via `pbcopy` / `wl-copy` / `xclip` / `xsel` with automatic `OSC 52` fallback (`\x1bPtmux;...` wrapped under `tmux`).
  - **Middle-click** pastes X11 primary selection (falling back to clipboard); `Ctrl+V` and bracketed paste work in Composer, palette, rename, and search prompts.
  - Keyboard copy & zoom: `y` (`MANAGE`) or `/:copy` copies the latest assistant reply or PTY screen, `/:copy code` copies the last fenced code block, `/:copy all` copies the full transcript, and `Alt+Z` / `Ctrl+G z` / `:zoom` (`/:zoom`) toggles sidebar visibility symmetrically (`Sidebar hidden (copy zoom)` ↔ `Sidebar shown`).

---

## 6. Multi-Provider ACP Agents, Headless CLI & Global Preferences

### Zero-Bundling Host Discovery Model
**grein** never bundles proprietary or unfree ACP agent binaries inside the application or `flake.nix`. Users install and upgrade their preferred agent CLIs on `$PATH` (or point to custom servers via config or environment variables) while reusing local OAuth/SSO credentials with zero API key setup:

- **Antigravity (`agy`):** Discovered on `$PATH` as `agy` and launched via `agy acp --stdio` (default auth `oauth-personal`), with live `Subagents` observation.
- **Claude Code (`claude`):** Anthropic's standalone `claude` CLI is **not** an ACP server and is not discovered on `$PATH`—you must install the `claude-agent-acp` or `claude-code-acp` adapter binary on `$PATH` (or configure a custom `[[agents]]` entry). Grein searches `$PATH` in strict priority order (**`claude-agent-acp` → `claude-code-acp`**) and launches the adapter directly with no extra flags:
  - **macOS / non-Nix (Node >= 22):**
    ```bash
    npm install -g @agentclientprotocol/claude-agent-acp
    ```
  - **Nix (ephemeral shell without global install):**
    ```bash
    NIXPKGS_ALLOW_UNFREE=1 nix shell --impure nixpkgs#claude-agent-acp -c grein
    ```
  - **Custom `[[agents]]` entry (`--config`):**
    ```toml
    [[agents]]
    name = "claude-acp"
    command = ["npx", "-y", "@agentclientprotocol/claude-agent-acp"]
    ```
- **Custom ACP Servers:** Configure via `$GREIN_ACP_BIN` (with optional `$GREIN_ACP_ARGS` and `$GREIN_ACP_AUTH_METHOD`; setting `$GREIN_ACP_BIN=""` disables ACP) or TOML (`[[agents]]` / `[agent]` with `name`, `kind`, `executable`/`path`, `command` via `--config`).

### Sibling Spawning, Concurrent Sessions & Provider Switching
- **Sibling-in-Current-Tree Spawning (`Select Agent`, `/:agent`, `:<provider>`):**
  - Open the **`Select Agent`** modal via `A` in `MANAGE`, `:agent` in the sidebar palette, or bare `/:agent` in Composer (`/:ag` ghost-text autocomplete), or spawn directly via `/:agent <provider> [title]` or `:<provider> [title]` (dynamic provider entries appear in the scrollable `:` palette dropdown). Providers match case-insensitively by short ID (`agy`, `claude`, custom stem), `plugin_id`, or display name.
  - Spawning inherits the target thread's `cwd` and shares its `parent_thread_id` (`None` at root depth 0—adding a root sibling—or `Some(parent)` inside sub-trees), then focuses the new thread in `WRITE · AGENT` (`Composer`). Unavailable providers refuse creation and surface their install hint (for example `nix shell --impure nixpkgs#claude-agent-acp`).
- **Concurrent Per-Provider Sessions, Grouped `configOptions` & Startup Buffering:**
  - The engine maintains independent stdio ACP drivers per provider alongside per-thread session bindings, allowing `agy`, `claude`, and custom ACP agents to run concurrently on separate threads in the same workspace.
  - `grein-acp` flattens grouped ACP `configOptions` entries (`options` sub-groups + scalar values), buffers up to 64 early `session/update` notifications per session prior to subscription, and `EngineRuntime` registers `ActiveAcpSession` before subscribing so startup `config_option_update`, `available_commands_update`, and `AgentMetaUpdated` telemetry never drop.
  - Inside `Select Agent`, pressing `s` switches the target agent thread to a different provider (preserving conversation history in SQLite while resetting the active ACP session and stale pending config; refuses on `>_` shell threads).
- **Persisted Default Provider (`d`) & Provider Badges:**
  - Pressing `d` in `Select Agent` persists `[ui].default_agent_provider` in `UserPrefsStore` (`grein.db`) for future new threads and pre-highlights the default in the modal.
  - Agent rows in `ᛇ Grein` show `[<provider>]` badges (e.g., `1 ᛉ Main [claude]`, `└─ Child Branch [agy]`), and the status bar displays `<provider> · <mode> · <model> · <effort>` (omitting default/empty `"agent"` and `"default"` placeholders, and resolving concrete `model` display names) alongside `ctx X/Y (%)`, `/:model`, `/:mode`, `/:thinking`/`/:effort`, `/:commands`, `/:usage`, and strict `y`/`n`/`Esc` permission approvals.

### Daemon Lifecycle, Sandbox Mode, Global Preferences & Headless CLI
- **Standalone, Daemon Lifecycle & Attach Execution:** Run single-process (`grein` / `grein standalone`) or split Client-Daemon (`grein daemon start|stop|restart|status [--json] [--socket <SOCKET>]` + `grein attach [--socket <SOCKET>]`, with PID tracking and stale socket cleanup) using SQLite DAG storage (`session.db`) in `$GREIN_STATE_DIR/workspaces/` (`$XDG_STATE_HOME/grein/workspaces/`) and daemon sockets in `$GREIN_RUNTIME_DIR/` (`$XDG_RUNTIME_DIR/grein/`), anchored to the primary Git repository root via `grein-core::paths`.
- **Ephemeral Sandbox Mode (`grein --sandbox`):** Runs with a read-only in-memory overlay of your `grein.db` preferences (`SandboxPreferenceRepository`—writes stay in memory), temporary session state (`SandboxTempDir`, deleted on drop), and a bold `SANDBOX` pill in the status bar (disallowed on `grein attach`).
- **Environment Path Overrides (`GREIN_*`):** `grein-core::paths` checks `$GREIN_STATE_DIR`, `$GREIN_RUNTIME_DIR`, `$GREIN_DATA_DIR`, and `$GREIN_CACHE_DIR` as top-priority base directory overrides ahead of `$XDG_STATE_HOME/grein`, `$XDG_RUNTIME_DIR/grein`, `$XDG_DATA_HOME/grein`, and `$XDG_CACHE_HOME/grein`, while `$GREIN_CONFIG_DB` overrides `$XDG_CONFIG_HOME/grein/grein.db`.
- **Global `UserPrefsStore`:** Persists `theme`, `keybinding` (`preset` + `:bind` overrides), `ui` (`default_agent_provider`, `keymap_profile`, `bang_interactive_shell`, `bang_shell_rc`, `sidebar_mode`, `sidebar_min_pct`, `sidebar_max_pct`, `sidebar_fixed_cols`, `sidebar_fixed_pct`, `sidebar_overflow`, `composer_autocomplete`), and `chrome` (all 12 `ChromeVisibilityPrefs` Footer & Transcript Header toggles) in `$XDG_CONFIG_HOME/grein/grein.db` (default `~/.config/grein/grein.db`, overridable via `$GREIN_CONFIG_DB`).
- **Headless Inspection & Terminal Diagnostics CLI:**
  - `grein doctor [--json]` checks `git`, `$SHELL`, ACP agents (`$GREIN_ACP_BIN` or `$PATH` discovery), `TERM`/`TERM_PROGRAM`/`COLORTERM`, detected color capability (`truecolor` vs `256-color fallback`), UTF-8 locale, `$XDG_STATE_HOME/grein/workspaces/` (`session.db`) / `$XDG_RUNTIME_DIR/grein/` socket health, and `$XDG_CONFIG_HOME/grein/grein.db`.
  - `grein keys [--no-enhance] [--raw]` launches an interactive raw `crossterm` event inspector displaying `TERM`, `TERM_PROGRAM`, `COLORTERM`, Kitty/CSI-u `DISAMBIGUATE_ESCAPE_CODES` status (`--no-enhance` disables probing), raw stdin hex/escape bytes (`--raw`), normalized chords, matched actions, and automatic hints for stripped `Shift+Arrow` escapes or macOS `Option` symbol composition.
  - `grein terminal status [--json]` and `grein terminal setup <app|auto> [--dry-run | --apply | --revert] [--json]` inspect and configure host terminal keybindings across 8 terminals and multiplexers.
  - `grein status`, `grein threads`, and `grein agents [--config <CONFIG>]` support `--json` for scripting.
  - `grein settings export|import` and `grein theme export|import` support `[FILE]` / `-` (stdout/stdin), `--format <toml|json|auto>`, `--only <sections>`, and merge-patch / `--replace` updates.
