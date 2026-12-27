use std::path::{Path, PathBuf};

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};
use crate::terminal::providers::{
    apply_two_file_setup, detect_two_file_status, has_marked_block, home_dir, plan_two_file_setup,
    revert_two_file_setup, strip_marked_block, xdg_config_dir, MainConfigHook, MainPlanChange,
    MainUpdateResult, TwoFileIncludeSpec,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct WezTermSetupProvider;

const BEGIN_MARKER: &str = "-- BEGIN GREIN TERMINAL CONFIG";
const END_MARKER: &str = "-- END GREIN TERMINAL CONFIG";

const GREIN_LUA_SNIPPET: &str = "\
local M = {}

function M.apply_to_config(config)
  config.enable_kitty_keyboard = true
  return config
end

return M
";

fn resolve_paths(fs: &dyn ConfigFsPort) -> Result<(PathBuf, PathBuf), TerminalSetupError> {
    let home = home_dir(fs)?;
    let xdg_wezterm = xdg_config_dir(fs)?.join("wezterm");
    let dot_wezterm = home.join(".wezterm.lua");
    let xdg_main = xdg_wezterm.join("wezterm.lua");

    let main_path = if fs.exists(&dot_wezterm) && !fs.exists(&xdg_main) {
        dot_wezterm
    } else {
        xdg_main
    };
    let snippet_path = xdg_wezterm.join("grein.lua");
    Ok((main_path, snippet_path))
}

fn loader_block(snippet_path: &Path, config_ident: &str) -> String {
    let escaped = snippet_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "{BEGIN_MARKER}\n\
local _grein_ok, _grein = pcall(dofile, \"{escaped}\")\n\
if _grein_ok and type(_grein) == \"table\" and type(_grein.apply_to_config) == \"function\" then\n\
  _grein.apply_to_config({config_ident})\n\
end\n\
{END_MARKER}"
    )
}

fn skip_lua_long_bracket(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let mut eq_count = 0usize;
    while bytes.get(i) == Some(&b'=') {
        eq_count += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let mut matched = 0usize;
            while matched < eq_count && bytes.get(i + 1 + matched) == Some(&b'=') {
                matched += 1;
            }
            if matched == eq_count && bytes.get(i + 1 + eq_count) == Some(&b']') {
                return Some(i + 2 + eq_count);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

fn skip_lua_quoted_string(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_lua_comment(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'-') || bytes.get(start + 1) != Some(&b'-') {
        return None;
    }
    if let Some(end) = skip_lua_long_bracket(bytes, start + 2) {
        return Some(end);
    }
    let mut i = start + 2;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    Some(i)
}

fn find_top_level_return_offset(content: &str) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut prev_dot_or_colon = false;
    let mut last_return = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(end) = skip_lua_comment(bytes, i) {
            i = end;
            continue;
        }
        if let Some(end) = skip_lua_long_bracket(bytes, i) {
            prev_dot_or_colon = false;
            i = end;
            continue;
        }
        if b == b'"' || b == b'\'' {
            prev_dot_or_colon = false;
            i = skip_lua_quoted_string(bytes, i, b);
            continue;
        }
        if b == b'{' || b == b'(' {
            depth += 1;
            prev_dot_or_colon = false;
            i += 1;
            continue;
        }
        if b == b'}' || b == b')' {
            depth = depth.saturating_sub(1);
            prev_dot_or_colon = false;
            i += 1;
            continue;
        }
        if b == b'.' || b == b':' {
            prev_dot_or_colon = true;
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &content[start..i];
            if !prev_dot_or_colon {
                match ident {
                    "function" | "if" | "do" | "repeat" => depth += 1,
                    "end" | "until" => depth = depth.saturating_sub(1),
                    "return" if depth == 0 => last_return = Some(start),
                    _ => {}
                }
            }
            prev_dot_or_colon = false;
            continue;
        }
        prev_dot_or_colon = false;
        i += 1;
    }

    last_return
}

fn is_lua_identifier(ident: &str) -> bool {
    let mut bytes = ident.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !matches!(
        ident,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn analyze_return_tail(after_return: &str) -> Result<(&str, &str), String> {
    let bytes = after_return.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if let Some(end) = skip_lua_comment(bytes, i) {
            i = end;
        } else {
            break;
        }
    }
    let expr_start = i;
    let mut depth = 0usize;
    let mut prev_dot_or_colon = false;
    let mut last_token_end = expr_start;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(end) = skip_lua_comment(bytes, i) {
            i = end;
            continue;
        }
        if depth == 0 && b == b';' {
            break;
        }
        if depth == 0 && b == b',' {
            return Err(
                "top-level `return` returns multiple values; cannot automatically inject Grein config"
                    .to_string(),
            );
        }
        if let Some(end) = skip_lua_long_bracket(bytes, i) {
            prev_dot_or_colon = false;
            i = end;
            last_token_end = i;
            continue;
        }
        if b == b'"' || b == b'\'' {
            prev_dot_or_colon = false;
            i = skip_lua_quoted_string(bytes, i, b);
            last_token_end = i;
            continue;
        }
        if b == b'{' || b == b'(' {
            depth += 1;
            prev_dot_or_colon = false;
            i += 1;
            last_token_end = i;
            continue;
        }
        if b == b'}' || b == b')' {
            depth = depth.saturating_sub(1);
            prev_dot_or_colon = false;
            i += 1;
            last_token_end = i;
            continue;
        }
        if b == b'.' || b == b':' {
            prev_dot_or_colon = true;
            i += 1;
            last_token_end = i;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &after_return[start..i];
            if !prev_dot_or_colon {
                match ident {
                    "function" | "if" | "do" | "repeat" => depth += 1,
                    "end" | "until" => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            prev_dot_or_colon = false;
            last_token_end = i;
            continue;
        }
        prev_dot_or_colon = false;
        i += 1;
        last_token_end = i;
    }

    let expr = after_return[expr_start..last_token_end].trim();
    if expr.is_empty() {
        return Err(
            "bare top-level `return` has no config value; cannot automatically inject Grein config"
                .to_string(),
        );
    }
    let trailing = &after_return[last_token_end..];
    Ok((expr, trailing))
}

fn unwrap_grein_return(content: &str) -> String {
    let Some(start) = content.find("local _grein_config = ") else {
        return content.to_string();
    };
    let rest = &content[start + "local _grein_config = ".len()..];
    let Some(ret_rel) = rest.rfind("return _grein_config") else {
        return content.to_string();
    };
    let expr_part = rest[..ret_rel].trim_end();
    let tail_part = &rest[ret_rel + "return _grein_config".len()..];
    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..start]);
    out.push_str("return ");
    out.push_str(expr_part);
    out.push_str(tail_part);
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn build_updated_wezterm_lua(
    existing: Option<&str>,
    main_path: &Path,
    snippet_path: &Path,
) -> Result<(String, Option<String>), TerminalSetupError> {
    let Some(prev) = existing else {
        let block = loader_block(snippet_path, "config");
        let content = format!(
            "local wezterm = require(\"wezterm\")\n\
local config = wezterm.config_builder and wezterm.config_builder() or {{}}\n\n\
{block}\n\n\
return config\n"
        );
        return Ok((content, None));
    };

    let cleaned = unwrap_grein_return(&strip_marked_block(
        main_path,
        prev,
        BEGIN_MARKER,
        END_MARKER,
    )?);
    if let Some(ret_offset) = find_top_level_return_offset(&cleaned) {
        let after_ret = &cleaned[ret_offset + "return".len()..];
        let (expr, trailing) = analyze_return_tail(after_ret).map_err(|message| {
            TerminalSetupError::InvalidConfig {
                path: main_path.to_path_buf(),
                message,
            }
        })?;
        if is_lua_identifier(expr) {
            let block = loader_block(snippet_path, expr);
            let line_start = cleaned[..ret_offset].rfind('\n').map_or(0, |p| p + 1);
            let mut out = String::with_capacity(cleaned.len() + block.len() + 4);
            let before_line = cleaned[..line_start].trim_end_matches('\n');
            if !before_line.is_empty() {
                out.push_str(before_line);
                out.push_str("\n\n");
            }
            out.push_str(&block);
            out.push_str("\n\n");
            out.push_str(&cleaned[line_start..]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return Ok((out, None));
        }

        let block = loader_block(snippet_path, "_grein_config");
        let prefix = &cleaned[..ret_offset];
        let mut out = String::with_capacity(cleaned.len() + block.len() + 64);
        out.push_str(prefix);
        out.push_str("local _grein_config = ");
        out.push_str(expr);
        out.push_str("\n\n");
        out.push_str(&block);
        out.push_str("\n\nreturn _grein_config");
        out.push_str(trailing);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return Ok((out, None));
    }

    let block = loader_block(snippet_path, "config");
    let mut out = cleaned.trim_end_matches('\n').to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&block);
    out.push('\n');
    let warning = Some(
        "Could not detect a trailing `return <config>` identifier in wezterm.lua; ensure `_grein.apply_to_config(...)` runs on your returned config table."
            .to_string(),
    );
    Ok((out, warning))
}

struct WezTermBlockHook {
    main_path: PathBuf,
    snippet_path: PathBuf,
}

impl MainConfigHook for WezTermBlockHook {
    fn is_configured(&self, content: &str) -> bool {
        has_marked_block(content, BEGIN_MARKER, END_MARKER)
    }

    fn validate(&self, content: &str) -> Result<(), TerminalSetupError> {
        strip_marked_block(&self.main_path, content, BEGIN_MARKER, END_MARKER).map(|_| ())
    }

    fn plan_change(&self, existing: Option<&str>) -> Result<MainPlanChange, TerminalSetupError> {
        let (updated, warning) =
            build_updated_wezterm_lua(existing, &self.main_path, &self.snippet_path)?;
        Ok(MainPlanChange {
            summary: "Insert marked Grein loader block into wezterm.lua".to_string(),
            snippet: updated,
            warning,
        })
    }

    fn apply_update(&self, existing: Option<&str>) -> Result<MainUpdateResult, TerminalSetupError> {
        let (content, warning) =
            build_updated_wezterm_lua(existing, &self.main_path, &self.snippet_path)?;
        Ok(MainUpdateResult { content, warning })
    }

    fn strip(&self, content: &str) -> Result<String, TerminalSetupError> {
        Ok(unwrap_grein_return(&strip_marked_block(
            &self.main_path,
            content,
            BEGIN_MARKER,
            END_MARKER,
        )?))
    }
}

fn build_spec(fs: &dyn ConfigFsPort) -> Result<TwoFileIncludeSpec, TerminalSetupError> {
    let (main_config_path, snippet_path) = resolve_paths(fs)?;
    let hook = WezTermBlockHook {
        main_path: main_config_path.clone(),
        snippet_path: snippet_path.clone(),
    };
    Ok(TwoFileIncludeSpec {
        kind: TerminalKind::WezTerm,
        display_name: "WezTerm",
        main_config_path,
        snippet_path,
        snippet_content: GREIN_LUA_SNIPPET.to_string(),
        snippet_plan_summary: "Write WezTerm Lua snippet with enable_kitty_keyboard = true"
            .to_string(),
        plan_manual_steps: vec![
            "Reload WezTerm config (Ctrl+Shift+R or automatic reload).".to_string()
        ],
        apply_manual_steps: vec![
            "Reload WezTerm configuration if hot-reload is disabled.".to_string()
        ],
        main_hook: Box::new(hook),
    })
}

impl TerminalSetupProvider for WezTermSetupProvider {
    fn kind(&self) -> TerminalKind {
        TerminalKind::WezTerm
    }

    fn display_name(&self) -> &'static str {
        "WezTerm"
    }

    fn matches_active(&self, env: &TerminalEnv) -> Option<u8> {
        if env.wezterm_executable.is_some() {
            Some(80)
        } else if env
            .term_program
            .as_deref()
            .is_some_and(|tp| tp.eq_ignore_ascii_case("WezTerm"))
        {
            Some(69)
        } else {
            None
        }
    }

    fn detect_status(
        &self,
        env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<TerminalStatusEntry, TerminalSetupError> {
        let spec = build_spec(fs)?;
        detect_two_file_status(&spec, self.matches_active(env).is_some(), fs)
    }

    fn plan_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupPlan, TerminalSetupError> {
        let spec = build_spec(fs)?;
        plan_two_file_setup(&spec, fs)
    }

    fn apply_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        apply_two_file_setup(&spec, fs)
    }

    fn revert_setup(
        &self,
        _env: &TerminalEnv,
        fs: &dyn ConfigFsPort,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        let spec = build_spec(fs)?;
        revert_two_file_setup(&spec, fs)
    }
}
