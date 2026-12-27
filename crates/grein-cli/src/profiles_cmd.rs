use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use grein_core::port::outbound::PreferenceRepository;
use grein_core::profiles::{
    parse_profile_json, parse_profile_toml, render_profile_json, render_profile_template_toml,
    render_profile_toml, validate_profile_name, BadgeTone, IsolationBackend, ProfileConfig,
    DEFAULT_PROFILE_NAME,
};

use crate::args::{OutputFormatArg, ProfileArgs, ProfileCommand};

pub fn run_default_editor(path: &Path) -> io::Result<()> {
    let editor_cmd = std::env::var("VISUAL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "vi".to_string());

    let status = if !editor_cmd.chars().any(char::is_whitespace) || Path::new(&editor_cmd).exists()
    {
        Command::new(&editor_cmd).arg(path).status()?
    } else {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{editor_cmd} \"$1\""))
            .arg("grein-edit")
            .arg(path)
            .status()?
    };

    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "editor '{editor_cmd}' exited with status {status}"
        )))
    }
}

pub fn handle_profile(args: &ProfileArgs, prefs: &dyn PreferenceRepository) -> Result<(), String> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    handle_profile_with(
        args.command.clone(),
        prefs,
        &mut stdin,
        &mut stdout,
        &run_default_editor,
    )
}

pub fn handle_profile_with(
    cmd: ProfileCommand,
    prefs: &dyn PreferenceRepository,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    editor_runner: &dyn Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    match cmd {
        ProfileCommand::List { json } => handle_list(json, prefs, stdout),
        ProfileCommand::Show { name, format } => handle_show(&name, format, prefs, stdout),
        ProfileCommand::Create {
            name,
            from,
            isolation,
            prompt_on_enter,
            badge,
            tone,
        } => handle_create(
            &name,
            from.as_deref(),
            isolation.as_deref(),
            prompt_on_enter,
            badge,
            tone.as_deref(),
            prefs,
            stdin,
            stdout,
        ),
        ProfileCommand::Edit { name } => handle_edit(&name, prefs, stdout, editor_runner),
        ProfileCommand::Import { file } => handle_import(&file, prefs, stdin, stdout),
        ProfileCommand::Export { name, file, format } => {
            handle_export(&name, file.as_deref(), format, prefs, stdout)
        }
        ProfileCommand::Delete { name } => handle_delete(&name, prefs, stdout),
        ProfileCommand::Default { name } => handle_default(name.as_deref(), prefs, stdout),
    }
}

fn read_source(path: &Path, stdin: &mut dyn Read) -> Result<String, String> {
    if path == Path::new("-") {
        let mut buf = String::new();
        stdin
            .read_to_string(&mut buf)
            .map_err(|e| format!("failed to read from stdin: {e}"))?;
        Ok(buf)
    } else {
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))
    }
}

fn parse_auto_profile(raw: &str) -> Result<ProfileConfig, String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('{') {
        parse_profile_json(raw).map_err(|e| e.to_string())
    } else {
        parse_profile_toml(raw).map_err(|e| e.to_string())
    }
}

fn parse_isolation_backend(raw: &str) -> Result<IsolationBackend, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "host" => Ok(IsolationBackend::Host),
        "podman" => Ok(IsolationBackend::Podman),
        other => Err(format!(
            "invalid isolation backend '{other}'; expected 'host' or 'podman'"
        )),
    }
}

fn parse_badge_tone(raw: &str) -> Result<BadgeTone, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "info" => Ok(BadgeTone::Info),
        "warning" => Ok(BadgeTone::Warning),
        "error" => Ok(BadgeTone::Error),
        "accent" => Ok(BadgeTone::Accent),
        other => Err(format!(
            "invalid badge tone '{other}'; expected 'info', 'warning', 'error', or 'accent'"
        )),
    }
}

fn write_line(stdout: &mut dyn Write, text: &str) -> Result<(), String> {
    writeln!(stdout, "{text}").map_err(|e| format!("failed to write output: {e}"))
}

fn write_content(stdout: &mut dyn Write, content: &str) -> Result<(), String> {
    if content.ends_with('\n') {
        stdout
            .write_all(content.as_bytes())
            .map_err(|e| format!("failed to write output: {e}"))
    } else {
        writeln!(stdout, "{content}").map_err(|e| format!("failed to write output: {e}"))
    }
}

fn handle_list(
    json: bool,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let summaries = prefs.list_profile_summaries().map_err(|e| e.to_string())?;
    if json {
        let encoded =
            serde_json::to_string_pretty(&summaries).map_err(|e| format!("JSON error: {e}"))?;
        write_content(stdout, &encoded)?;
        return Ok(());
    }

    for summary in summaries {
        let default_tag = if summary.is_default { " (default)" } else { "" };
        let badge = summary.badge.as_deref().unwrap_or("-");
        write_line(
            stdout,
            &format!(
                "{}{}  backend={}  prompt_on_enter={}  mcp={}  badge={}",
                summary.name,
                default_tag,
                summary.backend,
                summary.prompt_on_enter,
                summary.mcp_count,
                badge
            ),
        )?;
    }
    Ok(())
}

fn handle_show(
    name: &str,
    format: OutputFormatArg,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let normalized = validate_profile_name(name).map_err(|e| e.to_string())?;
    let cfg = prefs
        .get_profile(&normalized)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("profile '{normalized}' not found"))?;

    let rendered = match format {
        OutputFormatArg::Toml => {
            if normalized == DEFAULT_PROFILE_NAME {
                render_profile_template_toml(&cfg).map_err(|e| e.to_string())?
            } else {
                render_profile_toml(&cfg).map_err(|e| e.to_string())?
            }
        }
        OutputFormatArg::Json => render_profile_json(&cfg).map_err(|e| e.to_string())?,
    };
    write_content(stdout, &rendered)
}

#[allow(clippy::too_many_arguments)]
fn handle_create(
    name: &str,
    from: Option<&Path>,
    isolation: Option<&str>,
    prompt_on_enter: bool,
    badge: Option<String>,
    tone: Option<&str>,
    prefs: &dyn PreferenceRepository,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let normalized = validate_profile_name(name).map_err(|e| e.to_string())?;
    if normalized == DEFAULT_PROFILE_NAME {
        return Err(
            "cannot create built-in 'default' profile; use 'grein profile edit default' to customize it"
                .to_string(),
        );
    }
    if prefs
        .get_profile(&normalized)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(format!(
            "profile '{normalized}' already exists; use 'grein profile edit {normalized}' or delete it first"
        ));
    }

    let mut cfg = match from {
        Some(path) => {
            let raw = read_source(path, stdin)?;
            let mut parsed = parse_auto_profile(&raw)?;
            parsed.name = normalized.clone();
            parsed
        }
        None => ProfileConfig {
            name: normalized.clone(),
            ..ProfileConfig::default()
        },
    };

    if let Some(raw_backend) = isolation {
        cfg.isolation.backend = parse_isolation_backend(raw_backend)?;
    }
    if prompt_on_enter {
        cfg.prompt_on_enter = true;
    }
    if let Some(badge_text) = badge {
        cfg.badge = Some(badge_text);
    }
    if let Some(raw_tone) = tone {
        cfg.badge_tone = parse_badge_tone(raw_tone)?;
    }

    cfg.normalize().map_err(|e| e.to_string())?;
    prefs.upsert_profile(&cfg).map_err(|e| e.to_string())?;
    write_line(stdout, &format!("Created profile '{normalized}'"))
}

struct TempEditDir {
    dir: Option<tempfile::TempDir>,
    path: PathBuf,
    preserve: bool,
}

impl TempEditDir {
    fn create(normalized_name: &str) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("grein-profile-{normalized_name}-"))
            .tempdir()
            .map_err(|e| format!("failed to create temporary directory: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("failed to chmod temporary directory: {e}"))?;
        }
        let path = dir.path().to_path_buf();
        Ok(Self {
            dir: Some(dir),
            path,
            preserve: false,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempEditDir {
    fn drop(&mut self) {
        if self.preserve {
            if let Some(dir) = self.dir.take() {
                let _ = dir.keep();
            }
        }
    }
}

fn handle_edit(
    name: &str,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
    editor_runner: &dyn Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    let normalized = validate_profile_name(name).map_err(|e| e.to_string())?;
    let starter = match prefs.get_profile(&normalized).map_err(|e| e.to_string())? {
        Some(existing) => existing,
        None => ProfileConfig {
            name: normalized.clone(),
            ..ProfileConfig::default()
        },
    };

    let template = render_profile_template_toml(&starter).map_err(|e| e.to_string())?;
    let mut temp_dir = TempEditDir::create(&normalized)?;
    let temp_file = temp_dir
        .path()
        .join(format!("grein-profile-{normalized}.toml"));
    {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&temp_file)
            .map_err(|e| format!("failed to create temporary profile file: {e}"))?;
        file.write_all(template.as_bytes())
            .map_err(|e| format!("failed to write temporary profile file: {e}"))?;
    }

    editor_runner(&temp_file).map_err(|e| format!("editor failed: {e}"))?;

    let edited = fs::read_to_string(&temp_file)
        .map_err(|e| format!("failed to read edited profile file: {e}"))?;
    let cfg = match parse_profile_toml(&edited) {
        Ok(cfg) => cfg,
        Err(err) => {
            temp_dir.preserve = true;
            return Err(format!(
                "{err} (edited file preserved at {})",
                temp_file.display()
            ));
        }
    };
    if cfg.name != normalized {
        temp_dir.preserve = true;
        return Err(format!(
            "edited profile name '{}' does not match target '{normalized}' (edited file preserved at {})",
            cfg.name,
            temp_file.display()
        ));
    }

    prefs.upsert_profile(&cfg).map_err(|e| e.to_string())?;
    write_line(stdout, &format!("Saved profile '{normalized}'"))
}

fn handle_import(
    file: &Path,
    prefs: &dyn PreferenceRepository,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let raw = read_source(file, stdin)?;
    let cfg = parse_auto_profile(&raw)?;
    prefs.upsert_profile(&cfg).map_err(|e| e.to_string())?;
    write_line(stdout, &format!("Imported profile '{}'", cfg.name))
}

fn handle_export(
    name: &str,
    file: Option<&Path>,
    format: OutputFormatArg,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let normalized = validate_profile_name(name).map_err(|e| e.to_string())?;
    let cfg = prefs
        .get_profile(&normalized)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("profile '{normalized}' not found"))?;

    let rendered = match format {
        OutputFormatArg::Toml => render_profile_toml(&cfg).map_err(|e| e.to_string())?,
        OutputFormatArg::Json => render_profile_json(&cfg).map_err(|e| e.to_string())?,
    };

    match file {
        None => write_content(stdout, &rendered),
        Some(path) if path == Path::new("-") => write_content(stdout, &rendered),
        Some(path) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| {
                        format!("failed to create directory {}: {e}", parent.display())
                    })?;
                }
            }
            fs::write(path, rendered.as_bytes())
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            write_line(
                stdout,
                &format!("Exported profile '{normalized}' to {}", path.display()),
            )
        }
    }
}

fn handle_delete(
    name: &str,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let normalized = validate_profile_name(name).map_err(|e| e.to_string())?;
    if normalized == DEFAULT_PROFILE_NAME {
        return Err("cannot delete built-in 'default' profile".to_string());
    }
    let deleted = prefs
        .delete_profile(&normalized)
        .map_err(|e| e.to_string())?;
    if deleted {
        write_line(stdout, &format!("Deleted profile '{normalized}'"))
    } else {
        Err(format!("profile '{normalized}' not found"))
    }
}

fn handle_default(
    name: Option<&str>,
    prefs: &dyn PreferenceRepository,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    match name {
        None => {
            let current = prefs.default_profile().map_err(|e| e.to_string())?;
            write_line(stdout, &current)
        }
        Some(raw) => {
            let normalized = validate_profile_name(raw).map_err(|e| e.to_string())?;
            if normalized != DEFAULT_PROFILE_NAME
                && prefs
                    .get_profile(&normalized)
                    .map_err(|e| e.to_string())?
                    .is_none()
            {
                return Err(format!("profile '{normalized}' not found"));
            }
            prefs
                .set_default_profile(&normalized)
                .map_err(|e| e.to_string())?;
            write_line(stdout, &format!("Default profile set to '{normalized}'"))
        }
    }
}
