use super::{PolicyConfigDecoder, PolicyError, SecurityPolicy, SecurityPolicyPatch};

struct TomlCratePolicyDecoder;

static TOML_CRATE_DECODER: TomlCratePolicyDecoder = TomlCratePolicyDecoder;

pub(super) fn decoder() -> &'static dyn PolicyConfigDecoder {
    &TOML_CRATE_DECODER
}

pub(super) fn from_toml_configs(
    global_toml: Option<&str>,
    local_toml: Option<&str>,
) -> Result<SecurityPolicy, PolicyError> {
    SecurityPolicy::from_configs_with_decoder(decoder(), global_toml, local_toml)
}

const ALLOWED_SECTIONS: &[&str] = &["permissions", "worktree", "policy"];

impl PolicyConfigDecoder for TomlCratePolicyDecoder {
    fn decode(&self, content: &str) -> Result<SecurityPolicyPatch, PolicyError> {
        let table: toml::Table =
            toml::from_str(content).map_err(|e| PolicyError::ParseError(e.to_string()))?;
        let mut patch = SecurityPolicyPatch::default();
        apply_table(&table, &mut patch, true)?;
        Ok(patch)
    }
}

fn apply_table(
    table: &toml::Table,
    patch: &mut SecurityPolicyPatch,
    allow_sections: bool,
) -> Result<(), PolicyError> {
    for (key, val) in table {
        match key.as_str() {
            "allow_read_tools" | "auto_allow_read_tools" => {
                patch.allow_read_tools = Some(expect_bool(key, val)?);
            }
            "auto_allow_writes_in_worktrees" => {
                patch.auto_allow_writes_in_worktrees = Some(expect_bool(key, val)?);
            }
            "allow_all" => {
                patch.allow_all = Some(expect_bool(key, val)?);
            }
            "allowed_command_prefixes" => {
                patch
                    .allowed_command_prefixes
                    .extend(expect_string_array(key, val)?);
            }
            "allow_commands" => {
                patch.allow_commands.extend(expect_string_array(key, val)?);
            }
            "deny_commands" => {
                patch.deny_commands.extend(expect_string_array(key, val)?);
            }
            "allow_tools" => {
                patch.allow_tools.extend(expect_string_array(key, val)?);
            }
            "deny_tools" => {
                patch.deny_tools.extend(expect_string_array(key, val)?);
            }
            section if allow_sections && ALLOWED_SECTIONS.contains(&section) => {
                let nested = val.as_table().ok_or_else(|| {
                    PolicyError::ParseError(format!(
                        "Expected table for section [{section}], got {val}"
                    ))
                })?;
                apply_table(nested, patch, false)?;
            }
            unknown => {
                return Err(PolicyError::ParseError(format!(
                    "Unknown policy configuration key or section: '{unknown}'"
                )));
            }
        }
    }
    Ok(())
}

fn expect_bool(key: &str, val: &toml::Value) -> Result<bool, PolicyError> {
    val.as_bool().ok_or_else(|| {
        PolicyError::ParseError(format!(
            "Invalid boolean for {key}: expected boolean, got {val}"
        ))
    })
}

fn expect_string_array(key: &str, val: &toml::Value) -> Result<Vec<String>, PolicyError> {
    let arr = val
        .as_array()
        .ok_or_else(|| PolicyError::ParseError(format!("Expected array for {key}, got {val}")))?;
    let mut items = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            PolicyError::ParseError(format!("Malformed string element in {key}: {item}"))
        })?;
        items.push(s.to_string());
    }
    Ok(items)
}
