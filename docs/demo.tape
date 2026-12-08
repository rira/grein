# Reproducible VHS demo tape for grein
# Run from the repository root: vhs docs/demo.tape

Output docs/demo.gif

Require grein
Require git

Set Shell "bash"
Set FontSize 14
Set Width 1280
Set Height 720
Set Padding 16
Set Theme "TokyoNight"
Set TypingSpeed 40ms

Hide
Type 'unset GREIN_STATE_DIR GREIN_DATA_DIR GREIN_CACHE_DIR GREIN_RUNTIME_DIR GREIN_CONFIG_DIR GREIN_ACP_BIN'
Enter
Type 'DEMO_TMP="/tmp/grein-demo-$$" && rm -rf "$DEMO_TMP" && mkdir -p "$DEMO_TMP/workspace" && export XDG_CONFIG_HOME="$DEMO_TMP/xdg/config" XDG_STATE_HOME="$DEMO_TMP/xdg/state" XDG_DATA_HOME="$DEMO_TMP/xdg/data" XDG_CACHE_HOME="$DEMO_TMP/xdg/cache" XDG_RUNTIME_DIR="$DEMO_TMP/xdg/run" GREIN_CONFIG_DB="$DEMO_TMP/grein.db"'
Enter
Type 'REPO="$DEMO_TMP/workspace" && git -C "$REPO" init -q -b main && git -C "$REPO" config user.name demo && git -C "$REPO" config user.email demo@example.com'
Enter
Type 'echo "pub fn grein_demo() -> i32 { 1 }" > "$REPO/lib.rs" && git -C "$REPO" add . && git -C "$REPO" commit -q -m init'
Enter
Type 'mkdir -p "$XDG_DATA_HOME/grein/worktrees/demo" && git -C "$REPO" worktree add -q -b feat/demo-wt "$XDG_DATA_HOME/grein/worktrees/demo/feat-demo" HEAD'
Enter
Type 'echo "pub fn grein_demo() -> i32 { 42 }" > "$XDG_DATA_HOME/grein/worktrees/demo/feat-demo/lib.rs"'
Enter
Type 'cd "$REPO" && clear && grein'
Enter
Sleep 1.5s
Show

# 1. Terminal-first WRITE mode in live $SHELL (GREIN=1) and MANAGE scrollback (PageUp / PageDown)
Sleep 700ms
Type 'echo "GREIN=$GREIN" && seq 1 20'
Enter
Sleep 1.0s
Ctrl+G
Sleep 400ms
PageUp
Sleep 600ms
PageDown
Sleep 500ms

# 2. Structural Group (:group), child agent (a), fork branch (f), and sibling shell (s)
Type ":"
Sleep 300ms
Type "group demo"
Sleep 400ms
Enter
Sleep 700ms
Type "a"
Sleep 700ms
Ctrl+G
Sleep 350ms
Type "f"
Sleep 700ms
Ctrl+G
Sleep 350ms
Type "s"
Sleep 700ms

# 3. Split Screen Mode: PinSlotPickerModal (p), 1+1 and 1+2 tiling, Ctrl+G w focus & per-pane footers
Ctrl+G
Sleep 350ms
Type "p"
Sleep 1.2s
Type "1"
Sleep 800ms
Type "k"
Sleep 450ms
Type "p"
Sleep 1.2s
Type "1"
Sleep 800ms
Type "k"
Sleep 350ms
Enter
Sleep 650ms
Ctrl+G
Sleep 250ms
Type "w"
Sleep 650ms
Type 'git status -sb'
Enter
Sleep 900ms
Ctrl+G
Sleep 250ms
Type "w"
Sleep 650ms
Type "inspect @lib"
Sleep 450ms
Tab
Sleep 450ms
Ctrl+C
Sleep 300ms
Type '!git log --oneline -n 2'
Enter
Sleep 1.1s

# 4. Collapse split layout (:unpin-all) and jump via Fuzzy Quick-Switcher (:switch / Ctrl+Shift+O)
Ctrl+G
Sleep 350ms
Type ":"
Sleep 300ms
Type "unpin-all"
Sleep 350ms
Enter
Sleep 650ms
Type ":"
Sleep 300ms
Type "switch"
Sleep 350ms
Enter
Sleep 550ms
Type "Agent 2"
Sleep 900ms
Enter
Sleep 700ms

# 5. Worktrees live diff preview (Tab), live Theme switcher (:theme), and fuzzy Help (? -> /)
Ctrl+G
Sleep 350ms
Tab
Sleep 800ms
Down
Sleep 300ms
Down
Sleep 1.1s
Type ":"
Sleep 300ms
Type "theme"
Sleep 400ms
Enter
Sleep 600ms
Type "j"
Sleep 350ms
Type "j"
Sleep 350ms
Type "j"
Sleep 350ms
Type "j"
Sleep 350ms
Type "j"
Sleep 550ms
Enter
Sleep 700ms
Type "?"
Sleep 450ms
Type "/"
Type "split"
Sleep 800ms
Escape
Sleep 300ms
Escape
Sleep 300ms

# 6. Jump straight back to Root 1 $SHELL (1)
Type "1"
Sleep 550ms
Type 'echo "v0.13.1 · split · quick-switch · pane telemetry"'
Enter
Sleep 1.2s

Hide
Ctrl+G
Sleep 250ms
Type "q"
Sleep 400ms
Ctrl+U
Type 'grein daemon stop >/dev/null 2>&1 || true; cd / && rm -rf "$DEMO_TMP"'
Enter
