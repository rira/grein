# Terminal Compatibility & Setup

> Recommended terminals, host configuration commands, Apple `Terminal.app` caveats, and live key diagnostics for **grein**.
> See also: [`README.md`](../README.md) · [`KEYBINDINGS.md`](./KEYBINDINGS.md) · [`FEATURES.md`](./FEATURES.md)

---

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

---

## Host Terminal Setup CLI

Inspect detected terminal capabilities and apply or revert recommended settings directly from the CLI:

```bash
# Check terminal capabilities & readiness (8 apps/multiplexers)
grein terminal status [--json]

# Preview, apply, or revert host configuration
grein terminal setup <APP|auto> --dry-run
grein terminal setup <APP|auto> --apply
grein terminal setup <APP|auto> --revert
```

Supported `<APP>` targets include `ghostty`, `kitty`, `alacritty`, `wezterm`, `iterm2`, `tmux`, `zellij`, and `apple-terminal`. Pass `auto` to target the currently detected terminal.

---

## Apple `Terminal.app` Caveats & Built-In Workarounds

- **No CSI-u (`Ctrl+Shift+O`/`P`/`C`):** `Terminal.app` sends identical bytes for `Ctrl+Shift+<letter>` and `Ctrl+<letter>`; use **`Ctrl+G o`** (Quick-Switcher), **`Ctrl+G :`** (Command Palette), and **`Ctrl+G w`** / **`Ctrl+G z`**, which work out of the box.
- **Navigation Chords:** Run `grein terminal setup apple-terminal --apply` to bind `Shift+Arrows` and `Ctrl+Shift+Arrows` (`^$F700`–`^$F703`) without forcing `useOptionAsMetaKey`.
- **Mouse Capture vs. `Cmd+C` / Right-Click:** AppKit intercepts `Cmd+C` and right-click while mouse capture is active. Copy selections via **`Ctrl+C`**, hold **`Fn+drag`** → **`Cmd+C`**, or press **`Ctrl+G m`** (or `/:mouse off`, showing `mouse:off` in the status bar) for native drag selection + **`Cmd+C`**.
- **Clipboard Screenshots vs. Text:** Raw clipboard screenshots use **`Ctrl+V`**, whereas **`Cmd+V`** works via bracketed paste for text and copied/dragged image file paths.

---

## Zero-Collision Ergonomics & International Keyboards

Grein avoids terminal-conflicting `Alt+1..9` and `Alt+` navigation defaults (all remain customizable via `:bind`) and preserves Nordic/European `Option` symbols (`@ [ ] { } \ | ~`) out of the box via `Shift+Arrows`, `Ctrl+G 1..9`, `Ctrl+G z`, `Ctrl+G w`, `Ctrl+G o`, `Ctrl+G m`, `Ctrl+G :`, and `Ctrl+Shift+P`/`O`/`Arrows`.

---

## Live Key & Environment Diagnostics

If a chord does not register as expected inside your terminal or multiplexer, inspect what actually reaches `grein`:

```bash
# Inspect live key events, raw bytes & DISAMBIGUATE_ESCAPE_CODES
grein keys
grein keys --raw
grein keys --no-enhance

# Check git, $SHELL, ACP agents, TERM_PROGRAM/color mode & databases
grein doctor [--json]
```
