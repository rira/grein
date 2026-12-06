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
Set TypingSpeed 45ms

Hide
Type 'unset GREIN_STATE_DIR GREIN_DATA_DIR GREIN_CACHE_DIR GREIN_RUNTIME_DIR GREIN_CONFIG_DIR GREIN_ACP_BIN'
Enter
Type 'DEMO_TMP=$(mktemp -d) && export XDG_CONFIG_HOME="$DEMO_TMP/xdg/config" XDG_STATE_HOME="$DEMO_TMP/xdg/state" XDG_DATA_HOME="$DEMO_TMP/xdg/data" XDG_CACHE_HOME="$DEMO_TMP/xdg/cache" XDG_RUNTIME_DIR="$DEMO_TMP/xdg/run" GREIN_CONFIG_DB="$DEMO_TMP/grein.db"'
Enter
Type 'git -C "$DEMO_TMP" init -q -b main && git -C "$DEMO_TMP" config user.name demo && git -C "$DEMO_TMP" config user.email demo@example.com'
Enter
Type 'echo "pub fn grein_demo() -> i32 { 1 }" > "$DEMO_TMP/lib.rs" && git -C "$DEMO_TMP" add . && git -C "$DEMO_TMP" commit -q -m init'
Enter
Type 'mkdir -p "$XDG_DATA_HOME/grein/worktrees/demo" && git -C "$DEMO_TMP" worktree add -q -b feat/demo-wt "$XDG_DATA_HOME/grein/worktrees/demo/feat-demo" HEAD'
Enter
Type 'echo "pub fn grein_demo() -> i32 { 42 }" > "$XDG_DATA_HOME/grein/worktrees/demo/feat-demo/lib.rs"'
Enter
Type 'cd "$DEMO_TMP" && clear && grein'
Enter
Sleep 1.5s
Show

# 1. Terminal-first WRITE mode in live $SHELL (GREIN=1) and MANAGE scrollback (PageUp / PageDown)
Sleep 800ms
Type 'echo "GREIN=$GREIN" && seq 1 20'
Enter
Sleep 1.2s
Ctrl+G
Sleep 450ms
PageUp
Sleep 700ms
PageDown
Sleep 700ms

# 2. In MANAGE mode, create a structural Group (:group), child agent (n), and child shells (s)
Type ":"
Sleep 350ms
Type "group demo"
Sleep 450ms
Enter
Sleep 800ms
Type "n"
Sleep 800ms
Ctrl+G
Sleep 450ms
Type "s"
Sleep 800ms
Ctrl+G
Sleep 450ms
Type "k"
Sleep 350ms
Type "s"
Sleep 800ms

# 3. Navigate in WRITE mode (Shift+Up/Down/Left/Right), jump to root 1 (Ctrl+G 1), and toggle symmetric copy zoom (Ctrl+G z)
Shift+Up
Sleep 450ms
Shift+Down
Sleep 450ms
Shift+Left
Sleep 450ms
Shift+Right
Sleep 450ms
Ctrl+G
Sleep 350ms
Type "1"
Sleep 450ms
Enter
Sleep 550ms
Ctrl+G
Sleep 350ms
Type "z"
Sleep 700ms
Ctrl+G
Sleep 350ms
Type "z"
Sleep 550ms

# 4. Return to MANAGE (Ctrl+G), fuzzy-filter Help (? -> /), delete a child thread (G -> d -> y), and switch to Worktrees view (Tab)
Ctrl+G
Sleep 450ms
Type "?"
Sleep 500ms
Type "/"
Type "hide"
Sleep 650ms
Enter
Sleep 350ms
Escape
Sleep 300ms
Escape
Sleep 350ms
Type "G"
Sleep 350ms
Type "d"
Sleep 450ms
Type "y"
Sleep 550ms
Tab
Sleep 900ms

# 5. Inspect the feature worktree, attached threads, and its live diff preview
Down
Sleep 350ms
Down
Sleep 1.4s

# 6. Open : command palette and live-preview themes in the tabbed Settings modal via :theme
Type ":"
Sleep 350ms
Type "theme"
Sleep 500ms
Enter
Sleep 700ms
Type "j"
Sleep 400ms
Type "j"
Sleep 400ms
Type "j"
Sleep 400ms
Type "j"
Sleep 400ms
Type "j"
Sleep 600ms
Enter
Sleep 800ms

# 7. Create a [n]ew root agent in the worktree (auto-returns to Grein + WRITE · AGENT) & use Composer word autocomplete
Type "n"
Sleep 800ms
Type "refac"
Sleep 550ms
Tab
Type " @lib"
Sleep 550ms
Tab
Sleep 650ms
Ctrl+C
Sleep 350ms

# 8. Return to MANAGE (Ctrl+G), jump to root 1 (gg), and press Enter to enter WRITE in $SHELL
Ctrl+G
Sleep 350ms
Type "gg"
Sleep 350ms
Enter
Sleep 650ms
Type 'git status -sb'
Enter
Sleep 1.4s

Hide
Ctrl+G
Sleep 250ms
Type "q"
Sleep 250ms
Type "y"
Sleep 400ms
Ctrl+U
Type 'cd / && rm -rf "$DEMO_TMP"'
Enter
