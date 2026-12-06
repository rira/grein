use super::{PolicyError, SecurityPolicyPatch};

fn parse_bool(key: &str, val: &str) -> Result<bool, PolicyError> {
    val.parse::<bool>()
        .map_err(|e| PolicyError::ParseError(format!("Invalid boolean for {key}: {e}")))
}

fn is_array_key(key: &str) -> bool {
    matches!(
        key,
        "allowed_command_prefixes"
            | "allow_commands"
            | "deny_commands"
            | "allow_tools"
            | "deny_tools"
    )
}

fn store_array(patch: &mut SecurityPolicyPatch, key: &str, items: Vec<String>) {
    match key {
        "allowed_command_prefixes" => patch.allowed_command_prefixes.extend(items),
        "allow_commands" => patch.allow_commands.extend(items),
        "deny_commands" => patch.deny_commands.extend(items),
        "allow_tools" => patch.allow_tools.extend(items),
        "deny_tools" => patch.deny_tools.extend(items),
        _ => {}
    }
}

#[derive(Default)]
pub(super) struct TomlQuoteState {
    pub(super) in_double: bool,
    pub(super) in_single: bool,
    pub(super) escaped: bool,
}

impl TomlQuoteState {
    pub(super) fn step_is_unquoted(&mut self, ch: char) -> bool {
        if self.in_double {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == '"' {
                self.in_double = false;
            }
            false
        } else if self.in_single {
            if ch == '\'' {
                self.in_single = false;
            }
            false
        } else {
            match ch {
                '"' => {
                    self.in_double = true;
                    false
                }
                '\'' => {
                    self.in_single = true;
                    false
                }
                _ => true,
            }
        }
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut state = TomlQuoteState::default();
    for (idx, ch) in line.char_indices() {
        if state.step_is_unquoted(ch) && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn contains_unquoted_closing_bracket(line: &str) -> bool {
    let mut state = TomlQuoteState::default();
    line.chars()
        .any(|ch| state.step_is_unquoted(ch) && ch == ']')
}

fn split_toml_array_elements(content: &str) -> Vec<&str> {
    let mut state = TomlQuoteState::default();
    let mut pieces = Vec::new();
    let mut start = 0;
    for (idx, ch) in content.char_indices() {
        if state.step_is_unquoted(ch) && ch == ',' {
            pieces.push(&content[start..idx]);
            start = idx + 1;
        }
    }
    pieces.push(&content[start..]);
    pieces
}

pub(super) fn parse_toml_policy(content: &str) -> Result<SecurityPolicyPatch, PolicyError> {
    let mut patch = SecurityPolicyPatch::default();

    let mut inside_array: Option<String> = None;
    let mut array_buffer = String::new();

    for raw_line in content.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if let Some(key) = &inside_array {
            array_buffer.push(' ');
            array_buffer.push_str(line);
            if contains_unquoted_closing_bracket(line) {
                let items = parse_string_array(&array_buffer)?;
                store_array(&mut patch, key, items);
                inside_array = None;
                array_buffer.clear();
            }
            continue;
        }

        // Section headers: [permissions], [policy], [worktree] (keys are section-agnostic).
        if line.starts_with('[') && line.ends_with(']') && !line.contains('=') {
            continue;
        }

        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim();
            let val = val.trim();

            match key {
                "allow_read_tools" | "auto_allow_read_tools" => {
                    patch.allow_read_tools = Some(parse_bool(key, val)?);
                }
                "auto_allow_writes_in_worktrees" => {
                    patch.auto_allow_writes_in_worktrees = Some(parse_bool(key, val)?);
                }
                "allow_all" => {
                    patch.allow_all = Some(parse_bool(key, val)?);
                }
                k if is_array_key(k) => {
                    if val.starts_with('[') && val.ends_with(']') {
                        let items = parse_string_array(val)?;
                        store_array(&mut patch, k, items);
                    } else if val.starts_with('[') {
                        inside_array = Some(k.to_string());
                        array_buffer = val.to_string();
                    } else {
                        return Err(PolicyError::ParseError(format!(
                            "Expected array for {k}, got {val}"
                        )));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(key) = inside_array {
        return Err(PolicyError::ParseError(format!("Unclosed array for {key}")));
    }

    Ok(patch)
}

fn unescape_double_quoted(raw: &str) -> Result<String, PolicyError> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => {
                return Err(PolicyError::ParseError(
                    "Trailing backslash in string element".to_string(),
                ));
            }
        }
    }
    Ok(out)
}

fn parse_string_array(raw: &str) -> Result<Vec<String>, PolicyError> {
    let trimmed = raw.trim();
    let content = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| PolicyError::ParseError(format!("Malformed array: {raw}")))?;

    let mut items = Vec::new();
    for piece in split_toml_array_elements(content) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        if let Some(inner) = piece.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            items.push(unescape_double_quoted(inner)?);
        } else if let Some(inner) = piece.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            items.push(inner.to_string());
        } else {
            return Err(PolicyError::ParseError(format!(
                "Malformed string element: {piece}"
            )));
        }
    }
    Ok(items)
}
