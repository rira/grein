use super::{
    normalize_section_name, SectionPatch, SettingsFormat, SettingsPatch, SettingsSnapshot,
    SETTINGS_VERSION, THEME_NAMESPACE,
};
use crate::error::CoreError;
use crate::port::outbound::SettingsCodec;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default)]
pub struct TomlSettingsCodec;

impl SettingsCodec for TomlSettingsCodec {
    fn format(&self) -> SettingsFormat {
        SettingsFormat::Toml
    }

    fn format_name(&self) -> &'static str {
        "toml"
    }

    fn encode(&self, snapshot: &SettingsSnapshot) -> crate::Result<String> {
        format_toml_snapshot(snapshot)
    }

    fn encode_section(
        &self,
        section: &str,
        entries: &BTreeMap<String, String>,
    ) -> crate::Result<String> {
        let section = normalize_section_name(section)?;
        format_toml_single_section(section, entries)
    }

    fn decode(&self, raw: &str) -> crate::Result<SettingsPatch> {
        parse_toml_settings(raw)
    }

    fn decode_theme(&self, raw: &str) -> crate::Result<SettingsPatch> {
        parse_toml_theme(raw)
    }
}

pub(super) fn format_toml_snapshot(snapshot: &SettingsSnapshot) -> Result<String, CoreError> {
    let mut out = format!("# grein configuration\nversion = {}\n", snapshot.version);
    for (section, entries) in &snapshot.preferences {
        if entries.is_empty() {
            continue;
        }
        out.push('\n');
        format_toml_section(&mut out, section, entries);
    }
    Ok(out)
}

pub(super) fn format_toml_single_section(
    section: &str,
    entries: &BTreeMap<String, String>,
) -> Result<String, CoreError> {
    let mut out = String::new();
    format_toml_section(&mut out, section, entries);
    Ok(out)
}

fn is_bare_toml_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn escape_toml_string(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn format_toml_key(key: &str) -> String {
    if is_bare_toml_key(key) {
        key.to_string()
    } else {
        format!("\"{}\"", escape_toml_string(key))
    }
}

fn format_toml_section(out: &mut String, section: &str, entries: &BTreeMap<String, String>) {
    out.push('[');
    out.push_str(&format_toml_key(section));
    out.push_str("]\n");
    for (key, value) in entries {
        out.push_str(&format_toml_key(key));
        out.push_str(" = \"");
        out.push_str(&escape_toml_string(value));
        out.push_str("\"\n");
    }
}

pub(super) fn parse_toml_settings(raw: &str) -> Result<SettingsPatch, CoreError> {
    let doc = parse_toml_document(raw)?;
    let mut preferences = BTreeMap::new();
    for (key, val) in doc.root_entries {
        if val.is_some() {
            return Err(CoreError::Validation(format!(
                "unexpected top-level key '{key}' outside any [section]"
            )));
        }
        preferences.insert(key, SectionPatch::ResetToDefault);
    }
    for (section, entries) in doc.sections {
        let patch = if entries.is_empty() {
            SectionPatch::ResetToDefault
        } else {
            SectionPatch::Entries(entries)
        };
        preferences.insert(section, patch);
    }
    Ok(SettingsPatch {
        version: doc.version.unwrap_or(SETTINGS_VERSION),
        preferences,
    })
}

pub(super) fn parse_toml_theme(raw: &str) -> Result<SettingsPatch, CoreError> {
    let mut doc = parse_toml_document(raw)?;
    let version = doc.version.unwrap_or(SETTINGS_VERSION);
    let mut preferences = BTreeMap::new();

    if let Some(entries) = doc.sections.remove(THEME_NAMESPACE) {
        ensure_no_root_scalars(&doc.root_entries)?;
        let patch = if entries.is_empty() {
            SectionPatch::ResetToDefault
        } else {
            SectionPatch::Entries(entries)
        };
        preferences.insert(THEME_NAMESPACE.to_string(), patch);
        return Ok(SettingsPatch {
            version,
            preferences,
        });
    }

    if matches!(doc.root_entries.get(THEME_NAMESPACE), Some(None)) {
        ensure_no_root_scalars(&doc.root_entries)?;
        preferences.insert(THEME_NAMESPACE.to_string(), SectionPatch::ResetToDefault);
        return Ok(SettingsPatch {
            version,
            preferences,
        });
    }

    if !doc.sections.is_empty() {
        return Err(CoreError::Validation(
            "settings TOML does not contain a [theme] section".to_string(),
        ));
    }

    if doc.root_entries.is_empty() {
        return Err(CoreError::Validation(
            "theme TOML contains neither a [theme] section nor theme keys".to_string(),
        ));
    }

    preferences.insert(
        THEME_NAMESPACE.to_string(),
        SectionPatch::Entries(doc.root_entries),
    );
    Ok(SettingsPatch {
        version,
        preferences,
    })
}

fn ensure_no_root_scalars(
    root_entries: &BTreeMap<String, Option<String>>,
) -> Result<(), CoreError> {
    for (key, val) in root_entries {
        if val.is_some() {
            return Err(CoreError::Validation(format!(
                "unexpected top-level key '{key}' outside any [section]"
            )));
        }
    }
    Ok(())
}

struct ParsedToml {
    version: Option<u32>,
    root_entries: BTreeMap<String, Option<String>>,
    sections: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MultilineKind {
    Basic,
    Literal,
}

fn unique_sentinel(raw: &str, prefix: &str) -> String {
    let mut candidate = format!("{prefix}__");
    while raw.contains(&candidate) {
        candidate.push('_');
    }
    candidate
}

fn advance_escaped(s: &str, backslash_idx: usize) -> usize {
    let next = backslash_idx + 1;
    match s.get(next..).and_then(|tail| tail.chars().next()) {
        Some(ch) => next + ch.len_utf8(),
        None => s.len(),
    }
}

fn consume_multiline(line: &str, mut i: usize, kind: &mut Option<MultilineKind>) -> usize {
    let bytes = line.as_bytes();
    while i < bytes.len() {
        match kind {
            Some(MultilineKind::Basic) => {
                if bytes[i] == b'\\' {
                    i = advance_escaped(line, i);
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    i += 3;
                    while i < bytes.len() && bytes[i] == b'"' {
                        i += 1;
                    }
                    *kind = None;
                    return i;
                }
            }
            Some(MultilineKind::Literal) => {
                if bytes[i..].starts_with(b"'''") {
                    i += 3;
                    while i < bytes.len() && bytes[i] == b'\'' {
                        i += 1;
                    }
                    *kind = None;
                    return i;
                }
            }
            None => return i,
        }
        i += 1;
    }
    i
}

fn scan_code_until(
    line: &str,
    mut i: usize,
    stop_char: Option<u8>,
    multiline: &mut Option<MultilineKind>,
) -> Option<usize> {
    let bytes = line.as_bytes();
    while i < bytes.len() {
        if multiline.is_some() {
            i = consume_multiline(line, i, multiline);
            continue;
        }
        match bytes[i] {
            b'#' => return if stop_char.is_none() { Some(i) } else { None },
            c if Some(c) == stop_char => return Some(i),
            b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                *multiline = Some(MultilineKind::Basic);
                i = consume_multiline(line, i + 3, multiline);
            }
            b'\'' if bytes[i..].starts_with(b"'''") => {
                *multiline = Some(MultilineKind::Literal);
                i = consume_multiline(line, i + 3, multiline);
            }
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = advance_escaped(line, i);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'\'' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    if stop_char.is_none() {
        Some(bytes.len())
    } else {
        None
    }
}

fn rewrite_null_resets(raw: &str, null_sentinel: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut last_flushed = 0usize;
    let mut i = 0usize;
    let mut inline_depth = 0usize;
    let mut multiline: Option<MultilineKind> = None;

    while i < bytes.len() {
        if let Some(kind) = multiline {
            match kind {
                MultilineKind::Basic => {
                    if bytes[i] == b'\\' {
                        i = advance_escaped(raw, i);
                        continue;
                    }
                    if bytes[i..].starts_with(b"\"\"\"") {
                        i += 3;
                        while i < bytes.len() && bytes[i] == b'"' {
                            i += 1;
                        }
                        multiline = None;
                        continue;
                    }
                }
                MultilineKind::Literal => {
                    if bytes[i..].starts_with(b"'''") {
                        i += 3;
                        while i < bytes.len() && bytes[i] == b'\'' {
                            i += 1;
                        }
                        multiline = None;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                multiline = Some(MultilineKind::Basic);
                i += 3;
            }
            b'\'' if bytes[i..].starts_with(b"'''") => {
                multiline = Some(MultilineKind::Literal);
                i += 3;
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i = advance_escaped(raw, i);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'\'' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'\'' {
                    i += 1;
                }
            }
            b'{' => {
                inline_depth += 1;
                i += 1;
            }
            b'}' => {
                inline_depth = inline_depth.saturating_sub(1);
                i += 1;
            }
            b'=' => {
                let mut j = i + 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if bytes[j..].starts_with(b"null") {
                    let after_null = j + 4;
                    let mut k = after_null;
                    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                        k += 1;
                    }
                    let valid_delim = k == bytes.len()
                        || matches!(bytes[k], b'\n' | b'\r' | b'#')
                        || (inline_depth > 0 && matches!(bytes[k], b',' | b'}'));
                    if valid_delim {
                        out.push_str(&raw[last_flushed..j]);
                        out.push('"');
                        out.push_str(null_sentinel);
                        out.push('"');
                        last_flushed = after_null;
                        i = after_null;
                        continue;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }

    if last_flushed == 0 {
        raw.to_string()
    } else {
        out.push_str(&raw[last_flushed..]);
        out
    }
}

fn rewrite_assignments<F>(raw: &str, mut transform: F) -> (String, bool)
where
    F: FnMut(&str, &str) -> Option<String>,
{
    let mut out = String::with_capacity(raw.len());
    let mut changed = false;
    let mut multiline = None;

    for chunk in raw.split_inclusive('\n') {
        let (line, eol) = if let Some(stripped) = chunk.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = chunk.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (chunk, "")
        };

        if multiline.is_some() {
            let _ = consume_multiline(line, 0, &mut multiline);
            out.push_str(chunk);
            continue;
        }

        if let Some(eq_pos) = scan_code_until(line, 0, Some(b'='), &mut multiline) {
            let mut rhs_multiline = None;
            let val_end = scan_code_until(line, eq_pos + 1, None, &mut rhs_multiline)
                .unwrap_or(line.len());
            if rhs_multiline.is_some() {
                multiline = rhs_multiline;
                out.push_str(chunk);
                continue;
            }
            let lhs = &line[..eq_pos];
            let rhs_val = &line[eq_pos + 1..val_end];
            let trimmed = rhs_val.trim();
            if let Some(replacement) = transform(lhs.trim(), trimmed) {
                out.push_str(&line[..eq_pos + 1]);
                out.push(' ');
                out.push_str(&replacement);
                out.push_str(&line[val_end..]);
                out.push_str(eol);
                changed = true;
                continue;
            }
        }

        out.push_str(chunk);
    }

    (out, changed)
}

fn needs_raw_number_preservation(lhs: &str, val: &str) -> bool {
    if lhs == "version" || val.is_empty() {
        return false;
    }
    let first = val.as_bytes()[0];
    if first == b'+' {
        return true;
    }
    (first.is_ascii_digit() || first == b'-')
        && !val.starts_with("0x")
        && !val.starts_with("0o")
        && !val.starts_with("0b")
        && !val.contains(':')
        && val.contains(['e', 'E'])
}

fn parse_toml_document(raw: &str) -> Result<ParsedToml, CoreError> {
    let raw = raw.trim_start_matches('\u{feff}');
    let null_sentinel = unique_sentinel(raw, "__GREIN_NULL_RESET");
    let num_sentinel = unique_sentinel(raw, "__GREIN_NUM_RAW");

    let null_rewritten = rewrite_null_resets(raw, &null_sentinel);
    let table: toml::Table = toml::from_str(&null_rewritten)
        .map_err(|e| CoreError::Validation(format!("invalid settings TOML: {e}")))?;

    let (num_rewritten, num_changed) = rewrite_assignments(&null_rewritten, |lhs, val| {
        needs_raw_number_preservation(lhs, val)
            .then(|| format!("\"{num_sentinel}{}\"", val.replace('_', "")))
    });
    let mut table = if num_changed {
        toml::from_str::<toml::Table>(&num_rewritten)
            .map_err(|e| CoreError::Validation(format!("invalid settings TOML: {e}")))?
    } else {
        table
    };

    let version = match table.remove("version") {
        Some(toml::Value::Integer(v)) => Some(u32::try_from(v).map_err(|_| {
            CoreError::Validation(
                "invalid settings 'version': expected unsigned integer".to_string(),
            )
        })?),
        Some(_) => {
            return Err(CoreError::Validation(
                "invalid settings 'version': expected unsigned integer".to_string(),
            ));
        }
        None => None,
    };

    let mut root_entries = BTreeMap::new();
    let mut sections = BTreeMap::new();

    for (key, value) in table {
        if key.trim().is_empty() {
            return Err(CoreError::Validation("key cannot be empty".to_string()));
        }
        match value {
            toml::Value::Table(sub) => {
                let mut entries = BTreeMap::new();
                flatten_section_table(
                    &key,
                    None,
                    sub,
                    &null_sentinel,
                    &num_sentinel,
                    &mut entries,
                )?;
                sections.insert(key, entries);
            }
            other => {
                let scalar = value_to_option_string(
                    "<root>",
                    &key,
                    other,
                    &null_sentinel,
                    &num_sentinel,
                )?;
                root_entries.insert(key, scalar);
            }
        }
    }

    Ok(ParsedToml {
        version,
        root_entries,
        sections,
    })
}

fn flatten_section_table(
    section: &str,
    prefix: Option<&str>,
    table: toml::Table,
    null_sentinel: &str,
    num_sentinel: &str,
    out: &mut BTreeMap<String, Option<String>>,
) -> Result<(), CoreError> {
    for (key, value) in table {
        if key.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "key cannot be empty in section '[{section}]'"
            )));
        }
        let full_key = match prefix {
            Some(p) => format!("{p}.{key}"),
            None => key,
        };
        match value {
            toml::Value::Table(sub) => {
                if sub.is_empty() {
                    return Err(CoreError::Validation(format!(
                        "nested empty table '{section}.{full_key}' is not supported"
                    )));
                }
                flatten_section_table(
                    section,
                    Some(&full_key),
                    sub,
                    null_sentinel,
                    num_sentinel,
                    out,
                )?;
            }
            other => {
                let scalar = value_to_option_string(
                    section,
                    &full_key,
                    other,
                    null_sentinel,
                    num_sentinel,
                )?;
                out.insert(full_key, scalar);
            }
        }
    }
    Ok(())
}

fn value_to_option_string(
    section: &str,
    key: &str,
    value: toml::Value,
    null_sentinel: &str,
    num_sentinel: &str,
) -> Result<Option<String>, CoreError> {
    match value {
        toml::Value::String(s) => {
            if s == null_sentinel {
                Ok(None)
            } else if let Some(raw_num) = s.strip_prefix(num_sentinel) {
                Ok(Some(raw_num.to_string()))
            } else {
                Ok(Some(s))
            }
        }
        toml::Value::Integer(i) => Ok(Some(i.to_string())),
        toml::Value::Float(f) => Ok(Some(f.to_string())),
        toml::Value::Boolean(b) => Ok(Some(b.to_string())),
        toml::Value::Array(_) | toml::Value::Datetime(_) | toml::Value::Table(_) => {
            Err(CoreError::Validation(format!(
                "invalid value for '{section}.{key}': arrays, datetimes, and nested tables are not supported"
            )))
        }
    }
}
