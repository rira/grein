use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Parser, Clone, PartialEq, Eq)]
#[command(
    name = "grein",
    version,
    about = "Terminal-native DAG workspace for parallel ACP AI coding agents"
)]
pub struct Cli {
    #[arg(
        long,
        global = true,
        help = "Open interactive pre-launch mode and profile menu"
    )]
    pub menu: bool,
    #[arg(
        long,
        global = true,
        help = "Run in an ephemeral sandbox with read-only preferences overlay and temporary session state"
    )]
    pub sandbox: bool,
    #[arg(
        short = 'p',
        long = "profile",
        global = true,
        value_name = "NAME",
        help = "Execution profile name to apply"
    )]
    pub profile: Option<String>,
    #[arg(
        long,
        global = true,
        value_name = "HOST",
        help = "Attach to an existing grein daemon on a remote SSH host"
    )]
    pub remote: Option<String>,
    #[arg(
        long = "remote-socket",
        global = true,
        value_name = "PATH",
        requires = "remote",
        help = "Override remote daemon Unix socket path (used with --remote)"
    )]
    pub remote_socket: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum Command {
    #[command(about = "Run daemon background server")]
    Daemon(DaemonArgs),
    #[command(about = "Attach client to running daemon")]
    Attach(AttachArgs),
    #[command(about = "List session threads")]
    Threads(ThreadsArgs),
    #[command(about = "Show workspace status")]
    Status(StatusArgs),
    #[command(about = "Inspect ACP agents")]
    Agents(AgentsArgs),
    #[command(about = "Run environment and workspace diagnostics")]
    Doctor(DoctorArgs),
    /// Inspect raw terminal key events and macOS modifier support
    Keys(KeysArgs),
    #[command(about = "Inspect terminal capabilities and configure native terminal settings")]
    Terminal(TerminalArgs),
    #[command(about = "Export or import global user settings")]
    Settings(SettingsArgs),
    #[command(about = "Export or import theme presets and color overrides")]
    Theme(ThemeArgs),
    #[command(about = "Manage execution and sandbox profiles")]
    Profile(ProfileArgs),
    #[command(about = "Run stdio MCP server for AI agent integration")]
    Mcp(McpArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct DaemonArgs {
    #[arg(
        short,
        long,
        global = true,
        value_name = "SOCKET",
        help = "Unix domain socket path"
    )]
    pub socket: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "DB",
        help = "Session database path override"
    )]
    pub db: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<DaemonCommand>,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum DaemonCommand {
    #[command(about = "Start daemon server")]
    Start,
    #[command(about = "Stop running daemon")]
    Stop,
    #[command(about = "Restart daemon server")]
    Restart,
    #[command(about = "Show daemon process and socket status")]
    Status(DaemonStatusArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct DaemonStatusArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct AttachArgs {
    #[arg(short, long, value_name = "SOCKET", help = "Unix domain socket path")]
    pub socket: Option<PathBuf>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct McpArgs {
    #[arg(
        short,
        long,
        value_name = "SOCKET",
        help = "Unix domain socket path override for connecting to grein daemon (overrides GREIN_DAEMON_SOCKET)"
    )]
    pub socket: Option<PathBuf>,
    #[arg(
        long,
        value_name = "DB",
        help = "Session database path override (used when no daemon socket is active)"
    )]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct ThreadsArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
    #[arg(long, value_name = "DB", help = "Session database path override")]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct StatusArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
    #[arg(
        short,
        long,
        value_name = "SOCKET",
        help = "Unix domain socket path override"
    )]
    pub socket: Option<PathBuf>,
    #[arg(long, value_name = "DB", help = "Session database path override")]
    pub db: Option<PathBuf>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct AgentsArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
    #[arg(
        short,
        long,
        value_name = "CONFIG",
        help = "Agent configuration file path override"
    )]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct DoctorArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct KeysArgs {
    /// Disable kitty/CSI-u keyboard enhancement protocol probing
    #[arg(long)]
    pub no_enhance: bool,
    /// Print raw hex and escape bytes for each key event
    #[arg(long)]
    pub raw: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct TerminalArgs {
    #[command(subcommand)]
    pub command: TerminalCommand,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum TerminalCommand {
    #[command(about = "Show active terminal capabilities and setup status")]
    Status(TerminalStatusArgs),
    #[command(about = "Plan, apply, or revert native terminal configuration")]
    Setup(TerminalSetupArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct TerminalStatusArgs {
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct TerminalSetupArgs {
    #[arg(
        value_name = "APP",
        default_value = "auto",
        help = "Terminal target (auto, apple-terminal, iterm2, ghostty, kitty, wezterm, alacritty, tmux, zellij)"
    )]
    pub app: String,
    #[arg(
        long,
        conflicts_with_all = ["apply", "revert"],
        help = "Preview planned changes without writing files (default)"
    )]
    pub dry_run: bool,
    #[arg(
        long,
        conflicts_with_all = ["dry_run", "revert"],
        help = "Apply configuration changes with .grein.bak backups"
    )]
    pub apply: bool,
    #[arg(
        long,
        conflicts_with_all = ["dry_run", "apply"],
        help = "Revert configuration changes and restore backups"
    )]
    pub revert: bool,
    #[arg(long, help = "Output in JSON format")]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum OutputFormatArg {
    #[default]
    Toml,
    Json,
}

pub type ProfileFormatArg = OutputFormatArg;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum InputFormatArg {
    #[default]
    Auto,
    Toml,
    Json,
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct SettingsArgs {
    #[command(subcommand)]
    pub command: SettingsCommand,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum SettingsCommand {
    #[command(about = "Export user preferences to TOML or JSON")]
    Export(SettingsExportArgs),
    #[command(about = "Import user preferences from TOML or JSON (or '-' for stdin)")]
    Import(SettingsImportArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct SettingsExportArgs {
    #[arg(
        value_name = "FILE",
        help = "Destination file path (omit or '-' for stdout)"
    )]
    pub file: Option<PathBuf>,
    #[arg(long, value_enum, help = "Output format (toml or json)")]
    pub format: Option<OutputFormatArg>,
    #[arg(
        long,
        value_name = "SECTIONS",
        value_delimiter = ',',
        help = "Comma-separated sections to include (e.g. theme,keybinding,ui)"
    )]
    pub only: Vec<String>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct SettingsImportArgs {
    #[arg(value_name = "FILE", help = "Source file path or '-' for stdin")]
    pub file: PathBuf,
    #[arg(long, value_enum, default_value_t = InputFormatArg::Auto, help = "Input format")]
    pub format: InputFormatArg,
    #[arg(
        long,
        value_name = "SECTIONS",
        value_delimiter = ',',
        help = "Comma-separated sections to import (e.g. theme,keybinding,ui)"
    )]
    pub only: Vec<String>,
    #[arg(
        long,
        help = "Replace targeted section(s) or all preferences instead of merging"
    )]
    pub replace: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct ThemeArgs {
    #[command(subcommand)]
    pub command: ThemeCommand,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum ThemeCommand {
    #[command(about = "Export active resolved theme palette to TOML or JSON")]
    Export(ThemeExportArgs),
    #[command(
        about = "Import theme preset or color overrides from TOML or JSON (or '-' for stdin)"
    )]
    Import(ThemeImportArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct ThemeExportArgs {
    #[arg(
        value_name = "FILE",
        help = "Destination file path (omit or '-' for stdout)"
    )]
    pub file: Option<PathBuf>,
    #[arg(long, value_enum, help = "Output format (toml or json)")]
    pub format: Option<OutputFormatArg>,
}

#[derive(Debug, Args, Clone, PartialEq, Eq, Default)]
pub struct ThemeImportArgs {
    #[arg(value_name = "FILE", help = "Source file path or '-' for stdin")]
    pub file: PathBuf,
    #[arg(long, value_enum, default_value_t = InputFormatArg::Auto, help = "Input format")]
    pub format: InputFormatArg,
    #[arg(long, help = "Replace theme overrides instead of merging")]
    pub replace: bool,
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub command: ProfileCommand,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum ProfileCommand {
    #[command(about = "List available profiles")]
    List {
        #[arg(long, help = "Output in JSON format")]
        json: bool,
    },
    #[command(about = "Show profile configuration")]
    Show {
        #[arg(value_name = "NAME", help = "Profile name")]
        name: String,
        #[arg(
            long,
            value_enum,
            default_value_t = OutputFormatArg::Toml,
            help = "Output format (toml or json)"
        )]
        format: OutputFormatArg,
    },
    #[command(about = "Create a new profile")]
    Create {
        #[arg(value_name = "NAME", help = "Profile name")]
        name: String,
        #[arg(
            long,
            value_name = "FILE",
            help = "Seed profile from a TOML/JSON file (or '-' for stdin)"
        )]
        from: Option<PathBuf>,
        #[arg(
            long,
            value_name = "BACKEND",
            help = "Isolation backend (host or podman)"
        )]
        isolation: Option<String>,
        #[arg(long, help = "Require confirmation when entering this profile's root")]
        prompt_on_enter: bool,
        #[arg(long, value_name = "TEXT", help = "Short badge label shown in the UI")]
        badge: Option<String>,
        #[arg(
            long,
            value_name = "TONE",
            help = "Badge tone (info, warning, error, accent)"
        )]
        tone: Option<String>,
    },
    #[command(about = "Edit a profile in $VISUAL/$EDITOR")]
    Edit {
        #[arg(value_name = "NAME", help = "Profile name")]
        name: String,
    },
    #[command(about = "Import a profile from TOML or JSON (or '-' for stdin)")]
    Import {
        #[arg(value_name = "FILE", help = "Source file path or '-' for stdin")]
        file: PathBuf,
    },
    #[command(about = "Export a profile to TOML or JSON")]
    Export {
        #[arg(value_name = "NAME", help = "Profile name")]
        name: String,
        #[arg(
            value_name = "FILE",
            help = "Destination file path (omit or '-' for stdout)"
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            value_enum,
            default_value_t = ProfileFormatArg::Toml,
            help = "Output format (toml or json)"
        )]
        format: ProfileFormatArg,
    },
    #[command(about = "Delete a saved profile")]
    Delete {
        #[arg(value_name = "NAME", help = "Profile name")]
        name: String,
    },
    #[command(about = "Show or set the default profile")]
    Default {
        #[arg(
            value_name = "NAME",
            help = "Profile name to set as default (omit to show current default)"
        )]
        name: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keys_subcommand_and_flags() {
        let default = Cli::try_parse_from(["grein", "keys"]).expect("parse grein keys");
        assert_eq!(
            default.command,
            Some(Command::Keys(KeysArgs {
                no_enhance: false,
                raw: false,
            }))
        );

        let no_enhance =
            Cli::try_parse_from(["grein", "keys", "--no-enhance", "--raw"]).expect("parse flags");
        assert_eq!(
            no_enhance.command,
            Some(Command::Keys(KeysArgs {
                no_enhance: true,
                raw: true,
            }))
        );
    }

    #[test]
    fn parses_terminal_subcommands_and_rejects_conflicting_setup_flags() {
        let status = Cli::try_parse_from(["grein", "terminal", "status", "--json"])
            .expect("parse terminal status");
        assert_eq!(
            status.command,
            Some(Command::Terminal(TerminalArgs {
                command: TerminalCommand::Status(TerminalStatusArgs { json: true }),
            }))
        );

        let setup = Cli::try_parse_from([
            "grein",
            "terminal",
            "setup",
            "ghostty",
            "--dry-run",
            "--json",
        ])
        .expect("parse terminal setup");
        assert_eq!(
            setup.command,
            Some(Command::Terminal(TerminalArgs {
                command: TerminalCommand::Setup(TerminalSetupArgs {
                    app: "ghostty".to_string(),
                    dry_run: true,
                    apply: false,
                    revert: false,
                    json: true,
                }),
            }))
        );

        assert!(Cli::try_parse_from([
            "grein", "terminal", "setup", "kitty", "--apply", "--revert"
        ])
        .is_err());
    }

    #[test]
    fn parses_menu_sandbox_profile_and_daemon_db_override() {
        let default = Cli::try_parse_from(["grein"]).expect("parse default");
        assert!(!default.menu);
        assert!(!default.sandbox);
        assert!(default.profile.is_none());
        assert!(default.command.is_none());

        let menu_flag = Cli::try_parse_from(["grein", "--menu", "--sandbox", "-p", "work"])
            .expect("parse --menu");
        assert!(menu_flag.menu);
        assert!(menu_flag.sandbox);
        assert_eq!(menu_flag.profile.as_deref(), Some("work"));
        assert!(menu_flag.command.is_none());

        assert!(Cli::try_parse_from(["grein", "--agent"]).is_err());
        assert!(Cli::try_parse_from(["grein", "--standalone"]).is_err());
        assert!(Cli::try_parse_from(["grein", "standalone"]).is_err());

        let daemon_start = Cli::try_parse_from([
            "grein",
            "daemon",
            "start",
            "--socket",
            "/tmp/test.sock",
            "--db",
            "/tmp/test.db",
        ])
        .expect("parse daemon start with db");
        assert_eq!(
            daemon_start.command,
            Some(Command::Daemon(DaemonArgs {
                socket: Some(PathBuf::from("/tmp/test.sock")),
                db: Some(PathBuf::from("/tmp/test.db")),
                command: Some(DaemonCommand::Start),
            }))
        );
    }

    #[test]
    fn parses_remote_host_flag() {
        let basic = Cli::try_parse_from(["grein", "--remote", "devbox"]).expect("parse --remote");
        assert_eq!(basic.remote.as_deref(), Some("devbox"));
        assert!(basic.remote_socket.is_none());
        assert!(basic.command.is_none());
    }

    #[test]
    fn parses_remote_with_explicit_socket() {
        let with_socket = Cli::try_parse_from([
            "grein",
            "--remote",
            "user@host",
            "--remote-socket",
            "/run/grein.sock",
        ])
        .expect("parse --remote with --remote-socket");
        assert_eq!(with_socket.remote.as_deref(), Some("user@host"));
        assert_eq!(
            with_socket.remote_socket,
            Some(PathBuf::from("/run/grein.sock"))
        );
    }

    #[test]
    fn remote_socket_requires_remote_flag() {
        assert!(Cli::try_parse_from(["grein", "--remote-socket", "/run/grein.sock"]).is_err());
    }
}
