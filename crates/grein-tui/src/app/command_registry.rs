use std::sync::OnceLock;

use crate::keymap::BindableAction;
use crate::theme::ThemePreset;

use super::pickers::find_config_option;
use super::types::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub category: &'static str,
    pub arg_hint: &'static str,
    pub description: &'static str,
    pub bindable_action: Option<BindableAction>,
}

pub const COMMAND_SPECS: &[CommandSpec] = &[
    CommandSpec {
        name: "agent",
        aliases: &[],
        category: "Agents",
        arg_hint: "[provider] [title]",
        description: "Open agent picker or spawn sibling thread",
        bindable_action: None,
    },
    CommandSpec {
        name: "profile",
        aliases: &["profiles"],
        category: "Workspace",
        arg_hint: "[name|default|new|switch]",
        description: "Switch profile or manage profile roots",
        bindable_action: None,
    },
    CommandSpec {
        name: "mode",
        aliases: &[],
        category: "Agents",
        arg_hint: "[--default] [value]",
        description: "Open mode picker or set agent mode",
        bindable_action: None,
    },
    CommandSpec {
        name: "model",
        aliases: &[],
        category: "Agents",
        arg_hint: "[--default] [value]",
        description: "Open model picker or set agent model",
        bindable_action: None,
    },
    CommandSpec {
        name: "effort",
        aliases: &["thinking"],
        category: "Agents",
        arg_hint: "[--default] [value]",
        description: "Open reasoning effort picker or set effort",
        bindable_action: None,
    },
    CommandSpec {
        name: "commands",
        aliases: &[],
        category: "Agents",
        arg_hint: "",
        description: "Show available agent slash commands",
        bindable_action: None,
    },
    CommandSpec {
        name: "theme",
        aliases: &[],
        category: "Appearance",
        arg_hint: "[preset]",
        description: "Open theme picker or set theme",
        bindable_action: None,
    },
    CommandSpec {
        name: "colors",
        aliases: &["color"],
        category: "Appearance",
        arg_hint: "",
        description: "Customize theme color overrides",
        bindable_action: None,
    },
    CommandSpec {
        name: "settings",
        aliases: &["setting"],
        category: "Settings",
        arg_hint: "",
        description: "Open global settings modal",
        bindable_action: None,
    },
    CommandSpec {
        name: "keymap",
        aliases: &[],
        category: "Settings",
        arg_hint: "[standard|macos]",
        description: "Switch keymap preset (standard|macos)",
        bindable_action: None,
    },
    CommandSpec {
        name: "mouse",
        aliases: &[],
        category: "Settings",
        arg_hint: "[on|off]",
        description: "Toggle mouse capture (or set on|off)",
        bindable_action: None,
    },
    CommandSpec {
        name: "bind",
        aliases: &[],
        category: "Settings",
        arg_hint: "<action> <chord>",
        description: "Bind WRITE key: :bind <action> <chord>",
        bindable_action: None,
    },
    CommandSpec {
        name: "unbind",
        aliases: &[],
        category: "Settings",
        arg_hint: "<action>",
        description: "Reset/unbind action: :unbind <action>",
        bindable_action: None,
    },
    CommandSpec {
        name: "keybinds",
        aliases: &["binds"],
        category: "Settings",
        arg_hint: "[custom]",
        description: "Show live keybindings",
        bindable_action: None,
    },
    CommandSpec {
        name: "sidebar",
        aliases: &[],
        category: "View",
        arg_hint: "[dynamic|fixed|min|max|overflow]",
        description: "Configure sidebar width/dynamic/overflow",
        bindable_action: None,
    },
    CommandSpec {
        name: "worktree",
        aliases: &["wt"],
        category: "Git",
        arg_hint: "[branch|path]",
        description: "Ensure or switch thread worktree",
        bindable_action: Some(BindableAction::Worktree),
    },
    CommandSpec {
        name: "worktrees",
        aliases: &[],
        category: "Git",
        arg_hint: "[filter]",
        description: "Switch to Worktrees sidebar view",
        bindable_action: Some(BindableAction::ToggleWorktrees),
    },
    CommandSpec {
        name: "prune",
        aliases: &[],
        category: "Git",
        arg_hint: "",
        description: "Prune stale git worktrees",
        bindable_action: None,
    },
    CommandSpec {
        name: "autocomplete",
        aliases: &[],
        category: "Settings",
        arg_hint: "[on|off|status]",
        description: "Toggle inline word autocomplete (on|off)",
        bindable_action: None,
    },
    CommandSpec {
        name: "term",
        aliases: &["terminal", "zsh", "sh", "shell", "bash"],
        category: "Threads",
        arg_hint: "[--root] [path]",
        description: "Spawn terminal shell [path]",
        bindable_action: Some(BindableAction::NewTerminal),
    },
    CommandSpec {
        name: "fork",
        aliases: &["branch", "grein"],
        category: "Threads",
        arg_hint: "[title]",
        description: "Fork selected branch",
        bindable_action: Some(BindableAction::ForkThread),
    },
    CommandSpec {
        name: "new",
        aliases: &["root"],
        category: "Threads",
        arg_hint: "[--profile <name>] [path] [title]",
        description: "Create new root agent thread [path] [title]",
        bindable_action: Some(BindableAction::NewAgent),
    },
    CommandSpec {
        name: "group",
        aliases: &["folder"],
        category: "Workspace",
        arg_hint: "[title]",
        description: "Create group folder",
        bindable_action: None,
    },
    CommandSpec {
        name: "rename",
        aliases: &[],
        category: "Threads",
        arg_hint: "[title]",
        description: "Rename thread",
        bindable_action: None,
    },
    CommandSpec {
        name: "join",
        aliases: &["merge"],
        category: "Threads",
        arg_hint: "[summary]",
        description: "Join branch into parent",
        bindable_action: None,
    },
    CommandSpec {
        name: "delete",
        aliases: &["close"],
        category: "Threads",
        arg_hint: "[thread]",
        description: "Delete or close thread",
        bindable_action: None,
    },
    CommandSpec {
        name: "copy",
        aliases: &[],
        category: "Session",
        arg_hint: "[code|all]",
        description: "Copy reply/screen/code/all",
        bindable_action: Some(BindableAction::CopyReply),
    },
    CommandSpec {
        name: "usage",
        aliases: &["context"],
        category: "Session",
        arg_hint: "",
        description: "Show context token usage",
        bindable_action: None,
    },
    CommandSpec {
        name: "clear",
        aliases: &[],
        category: "Session",
        arg_hint: "",
        description: "Reset ACP session and clear transcript",
        bindable_action: None,
    },
    CommandSpec {
        name: "permissions",
        aliases: &[],
        category: "Session",
        arg_hint: "",
        description: "Open deferred permission requests",
        bindable_action: None,
    },
    CommandSpec {
        name: "resume",
        aliases: &["conversation", "conversations"],
        category: "Session",
        arg_hint: "[query]",
        description: "Resume an existing agent conversation",
        bindable_action: None,
    },
    CommandSpec {
        name: "resume-queue",
        aliases: &[],
        category: "Session",
        arg_hint: "",
        description: "Resume paused prompt queue on active thread",
        bindable_action: None,
    },
    CommandSpec {
        name: "steer",
        aliases: &[],
        category: "Session",
        arg_hint: "<prompt>",
        description: "Steer active turn immediately",
        bindable_action: Some(BindableAction::Steer),
    },
    CommandSpec {
        name: "unqueue",
        aliases: &[],
        category: "Session",
        arg_hint: "[index]",
        description: "Pop queued prompt back to composer for editing",
        bindable_action: None,
    },
    CommandSpec {
        name: "btw",
        aliases: &[],
        category: "Session",
        arg_hint: "[question]",
        description: "Ask a read-only side question with thread context",
        bindable_action: None,
    },
    CommandSpec {
        name: "ask",
        aliases: &[],
        category: "Session",
        arg_hint: "[question]",
        description: "Ask a fresh context-free side question",
        bindable_action: None,
    },
    CommandSpec {
        name: "cd",
        aliases: &[],
        category: "Workspace",
        arg_hint: "<path>",
        description: "Change active thread working directory",
        bindable_action: None,
    },
    CommandSpec {
        name: "zoom",
        aliases: &[],
        category: "View",
        arg_hint: "",
        description: "Toggle sidebar zoom",
        bindable_action: Some(BindableAction::ToggleZoom),
    },
    CommandSpec {
        name: "switch",
        aliases: &["go", "jump"],
        category: "View",
        arg_hint: "[query]",
        description: "Open fuzzy thread/shell quick-switcher",
        bindable_action: Some(BindableAction::QuickSwitch),
    },
    CommandSpec {
        name: "trace",
        aliases: &["waterfall"],
        category: "View",
        arg_hint: "[export [path] | close]",
        description: "Toggle execution trace waterfall inspector or export NDJSON",
        bindable_action: Some(BindableAction::ToggleTrace),
    },
    CommandSpec {
        name: "tower",
        aliases: &["dashboard", "fleet"],
        category: "View",
        arg_hint: "[recent|all|attention|busy|inbox|group|close]",
        description: "Toggle fleet Control Tower dashboard",
        bindable_action: Some(BindableAction::ToggleTower),
    },
    CommandSpec {
        name: "race",
        aliases: &[],
        category: "Agents",
        arg_hint: "[open|new|close|cancel|--providers]",
        description: "Launch fork-and-race or open Race Scorecard",
        bindable_action: None,
    },
    CommandSpec {
        name: "snapshots",
        aliases: &["snapshot", "snaps", "timeline", "rewind"],
        category: "View",
        arg_hint: "[open|close|refresh]",
        description: "Open workspace snapshots timeline",
        bindable_action: None,
    },
    CommandSpec {
        name: "checkpoint",
        aliases: &[],
        category: "Session",
        arg_hint: "[--open] [label]",
        description: "Save a pinned workspace checkpoint snapshot",
        bindable_action: None,
    },
    CommandSpec {
        name: "pin",
        aliases: &[],
        category: "View",
        arg_hint: "[thread|1..4]",
        description: "Pin thread into split pane slot",
        bindable_action: None,
    },
    CommandSpec {
        name: "unpin",
        aliases: &[],
        category: "View",
        arg_hint: "[thread|1..4]",
        description: "Unpin thread from split layout",
        bindable_action: None,
    },
    CommandSpec {
        name: "unpin-all",
        aliases: &["unpinall"],
        category: "View",
        arg_hint: "",
        description: "Unpin all split panes",
        bindable_action: None,
    },
    CommandSpec {
        name: "resize",
        aliases: &["resizesplit"],
        category: "Layout",
        arg_hint: "[reset|align|<pct>|col|left|right <pct>]",
        description: "Resize split pane layout ratios",
        bindable_action: None,
    },
    CommandSpec {
        name: "help",
        aliases: &["?"],
        category: "Help",
        arg_hint: "",
        description: "Open keybindings help",
        bindable_action: Some(BindableAction::Help),
    },
    CommandSpec {
        name: "reload",
        aliases: &[],
        category: "Session",
        arg_hint: "[--server]",
        description: "Reload client (or --server to restart daemon)",
        bindable_action: None,
    },
    CommandSpec {
        name: "quit",
        aliases: &["q", "exit"],
        category: "Session",
        arg_hint: "",
        description: "Quit Grein",
        bindable_action: Some(BindableAction::Quit),
    },
];

pub fn palette_command_specs() -> &'static [(&'static str, &'static str)] {
    static SPECS: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut out = Vec::new();
        for spec in COMMAND_SPECS {
            out.push((spec.name, spec.description));
            for &alias in spec.aliases {
                out.push((alias, spec.description));
            }
        }
        out
    })
}

pub fn static_grein_command_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut out = Vec::new();
        for spec in COMMAND_SPECS {
            out.push(spec.name);
        }
        for spec in COMMAND_SPECS {
            out.extend_from_slice(spec.aliases);
        }
        out
    })
}

fn push_unique_ci(out: &mut Vec<String>, val: String) {
    if !val.is_empty()
        && !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&val))
    {
        out.push(val);
    }
}

fn loaded_profile_names(app: &App) -> Vec<String> {
    if app.ui_prefs.profiles.is_empty() {
        vec!["default".to_string()]
    } else {
        let mut out = Vec::with_capacity(app.ui_prefs.profiles.len());
        for p in &app.ui_prefs.profiles {
            push_unique_ci(&mut out, p.name.clone());
        }
        out
    }
}

pub fn resolve_arg_candidates(app: &App, tokens_before_cursor: &[&str]) -> Vec<String> {
    let Some(&raw_cmd) = tokens_before_cursor.first() else {
        return Vec::new();
    };
    let cmd = raw_cmd.trim_start_matches(['/', ':']).to_ascii_lowercase();
    let prior = &tokens_before_cursor[1..];
    let mut out = Vec::new();

    match cmd.as_str() {
        "profile" | "profiles" => {
            if prior.is_empty() {
                for sub in ["default", "switch", "new"] {
                    push_unique_ci(&mut out, sub.to_string());
                }
                for name in loaded_profile_names(app) {
                    push_unique_ci(&mut out, name);
                }
            } else if prior.len() == 1
                && (prior[0].eq_ignore_ascii_case("default")
                    || prior[0].eq_ignore_ascii_case("new")
                    || prior[0].eq_ignore_ascii_case("switch"))
            {
                for name in loaded_profile_names(app) {
                    push_unique_ci(&mut out, name);
                }
            }
        }
        "new" | "root" => {
            if prior
                .last()
                .is_some_and(|t| *t == "--profile" || *t == "-p")
            {
                for name in loaded_profile_names(app) {
                    push_unique_ci(&mut out, name);
                }
            } else if prior.last().is_some_and(|t| *t == "--cwd") {
                return Vec::new();
            } else {
                let has_profile = prior
                    .iter()
                    .any(|t| *t == "--profile" || *t == "-p" || t.starts_with("--profile="));
                let has_cwd = prior
                    .iter()
                    .any(|t| *t == "--cwd" || t.starts_with("--cwd="));
                if !has_profile {
                    out.push("--profile".to_string());
                }
                if !has_cwd {
                    out.push("--cwd".to_string());
                }
            }
        }
        "agent" => {
            if prior.is_empty() {
                for provider in &app.ui_prefs.agent_providers {
                    push_unique_ci(&mut out, provider.id.clone());
                }
            }
        }
        "theme" => {
            if prior.is_empty() {
                for preset in ThemePreset::all() {
                    out.push(preset.as_str().to_string());
                }
            }
        }
        "model" | "mode" | "thinking" | "effort" => {
            let config_id = match cmd.as_str() {
                "model" => "model",
                "mode" => "mode",
                _ => "thought_level",
            };
            let is_default_prefix = prior.len() == 1
                && (prior[0] == "--default" || prior[0].eq_ignore_ascii_case("default"));
            if prior.is_empty() || is_default_prefix {
                if let Some(opt) = app
                    .thread_store
                    .thread_config_options
                    .get(&app.thread_store.active_thread_id)
                    .and_then(|opts| find_config_option(opts, config_id))
                {
                    for choice in &opt.options {
                        push_unique_ci(&mut out, choice.value.clone());
                    }
                }
                if prior.is_empty() {
                    push_unique_ci(&mut out, "--default".to_string());
                }
            }
        }
        "bind" | "unbind" => {
            if prior.is_empty() {
                for action in BindableAction::all() {
                    out.push(action.as_str().to_string());
                }
            }
        }
        "keymap" => {
            if prior.is_empty() {
                out.push("standard".to_string());
                out.push("macos".to_string());
            }
        }
        "mouse" => {
            if prior.is_empty() {
                out.push("on".to_string());
                out.push("off".to_string());
            }
        }
        "sidebar" => {
            if prior.is_empty() {
                for sub in ["dynamic", "fixed", "min", "max", "overflow"] {
                    out.push(sub.to_string());
                }
            } else if prior.len() == 1 && prior[0].eq_ignore_ascii_case("overflow") {
                out.push("on".to_string());
                out.push("off".to_string());
            }
        }
        "resize" | "resizesplit" => {
            if prior.is_empty() {
                for sub in [
                    "reset", "align", "col", "left", "right", "50", "60", "65", "70",
                ] {
                    out.push(sub.to_string());
                }
            } else if prior.len() == 1
                && (prior[0].eq_ignore_ascii_case("col")
                    || prior[0].eq_ignore_ascii_case("left")
                    || prior[0].eq_ignore_ascii_case("right"))
            {
                for pct in ["30", "35", "40", "50", "60", "65", "70"] {
                    out.push(pct.to_string());
                }
            }
        }
        "autocomplete" => {
            if prior.is_empty() {
                for sub in ["on", "off", "status"] {
                    out.push(sub.to_string());
                }
            }
        }
        "copy" => {
            if prior.is_empty() {
                out.push("code".to_string());
                out.push("all".to_string());
            }
        }
        "reload" => {
            if prior.is_empty() {
                out.push("--server".to_string());
            }
        }
        "tower" | "dashboard" | "fleet" => {
            if prior.is_empty() {
                for sub in [
                    "recent",
                    "all",
                    "attention",
                    "busy",
                    "inbox",
                    "group",
                    "close",
                ] {
                    out.push(sub.to_string());
                }
            }
        }
        "race" => {
            if prior.is_empty() {
                for sub in ["open", "new", "close", "cancel", "--providers"] {
                    out.push(sub.to_string());
                }
            } else if prior.last().is_some_and(|t| *t == "--providers") {
                for provider in &app.ui_prefs.agent_providers {
                    push_unique_ci(&mut out, provider.id.clone());
                }
            }
        }
        "term" | "terminal" | "zsh" | "sh" | "shell" | "bash" => {
            if prior.is_empty() {
                out.push("--root".to_string());
            }
        }
        "keybinds" | "binds" if prior.is_empty() => {
            out.push("custom".to_string());
        }
        "trace" | "waterfall" if prior.is_empty() => {
            out.push("export".to_string());
            out.push("close".to_string());
        }
        "snapshots" | "snapshot" | "timeline" | "rewind" if prior.is_empty() => {
            for sub in ["open", "close", "refresh"] {
                out.push(sub.to_string());
            }
        }
        "checkpoint" if prior.is_empty() => {
            out.push("--open".to_string());
        }
        _ => {}
    }

    out
}

pub fn resolve_composer_arg_candidates(app: &App, before_cursor: &str) -> Vec<String> {
    if before_cursor.contains('\n') || before_cursor.contains('\r') {
        return Vec::new();
    }
    let trimmed = before_cursor.trim_start();
    if !trimmed.starts_with("/:") {
        return Vec::new();
    }
    let ends_with_ws = before_cursor
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace);
    let mut tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    if !ends_with_ws {
        if tokens.len() < 2 {
            return Vec::new();
        }
        tokens.pop();
    }
    let cmd = tokens[0].trim_start_matches(['/', ':']);
    if cmd.eq_ignore_ascii_case("wt") || cmd.eq_ignore_ascii_case("worktree") {
        return Vec::new();
    }
    resolve_arg_candidates(app, &tokens)
}
