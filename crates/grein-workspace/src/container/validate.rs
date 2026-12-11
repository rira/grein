use std::collections::HashSet;

use super::port::{ContainerError, ContainerMount};

const FORBIDDEN_EXTRA_FLAGS: &[&str] = &[
    "--privileged",
    "--cap-add",
    "--pid",
    "--ipc",
    "--uts",
    "--userns",
    "--cgroupns",
    "--net",
    "--network",
    "--security-opt",
    "--device",
    "--volume",
    "--volumes-from",
    "--mount",
    "--entrypoint",
    "--user",
    "--pod",
    "--env-file",
];

const SAFE_BOOLEAN_EXTRA_FLAGS: &[&str] = &[
    "--init",
    "--read-only",
    "--read-only-tmpfs",
    "--no-hosts",
    "--no-healthcheck",
    "--oom-kill-disable",
    "--sig-proxy",
    "--quiet",
    "-q",
    "--tty",
    "-t",
    "--interactive",
    "-i",
    "--detach",
    "-d",
    "--rm",
];

fn sanitize_slug_part(raw: &str, max_len: usize, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    let mut prev_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

pub fn sanitize_pod_name(profile: &str, scope_id: &str) -> String {
    let slug = sanitize_slug_part(profile, 24, "default");
    let short_id = sanitize_slug_part(scope_id, 16, "0");
    format!("grein-pod-{slug}-{short_id}")
}

pub(super) fn validate_resource_name<'a>(
    name: &'a str,
    kind: &str,
) -> Result<&'a str, ContainerError> {
    if name.is_empty() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{name}` must start with an ASCII alphanumeric character"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{name}` contains invalid characters"
        )));
    }
    Ok(name)
}

pub(super) fn validate_non_flag_token<'a>(
    value: &'a str,
    kind: &str,
) -> Result<&'a str, ContainerError> {
    if value.trim().is_empty() {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} must not be empty"
        )));
    }
    if value.starts_with('-') {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{value}` must not start with `-`"
        )));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{value}` must not contain whitespace or control characters"
        )));
    }
    Ok(value)
}

pub(super) fn validate_workdir(workdir: &str) -> Result<(), ContainerError> {
    if workdir.trim().is_empty() {
        return Err(ContainerError::InvalidSpec(
            "workdir must not be empty".to_string(),
        ));
    }
    if workdir.starts_with('-') {
        return Err(ContainerError::InvalidSpec(format!(
            "workdir `{workdir}` must not start with `-`"
        )));
    }
    if workdir.contains(['\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(
            "workdir contains control characters".to_string(),
        ));
    }
    Ok(())
}

fn normalize_mount_target(target: &str) -> Result<String, ContainerError> {
    if target.trim().is_empty() || !target.starts_with('/') {
        return Err(ContainerError::InvalidSpec(format!(
            "mount target `{target}` must be an absolute path"
        )));
    }
    if target.contains([':', '\0', '\n', '\r', '\\']) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount target `{target}` contains invalid delimiter or control character"
        )));
    }
    let mut parts = Vec::new();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(ContainerError::InvalidSpec(format!(
                    "mount target `{target}` must not contain `..` traversal segments"
                )));
            }
            part => parts.push(part),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn validate_mount(mount: &ContainerMount) -> Result<String, ContainerError> {
    if mount.source.as_os_str().is_empty() {
        return Err(ContainerError::InvalidSpec(
            "mount source must not be empty".to_string(),
        ));
    }
    let source_str = mount.source.to_string_lossy();
    if source_str.starts_with('-') || !mount.source.is_absolute() {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` must be an absolute path"
        )));
    }
    if source_str.contains([':', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` contains invalid delimiter or control character"
        )));
    }
    let normalized = normalize_mount_target(&mount.target)?;
    if matches!(normalized.as_str(), "/" | "/etc" | "/etc/grein") {
        return Err(ContainerError::InvalidSpec(format!(
            "mount target `{}` collides with protected `/etc/grein` path",
            mount.target
        )));
    }
    if normalized == "/etc/grein/mcp.json" && !mount.read_only {
        return Err(ContainerError::InvalidSpec(
            "mount target `/etc/grein/mcp.json` must be read-only".to_string(),
        ));
    }
    Ok(normalized)
}

pub(super) fn validate_mounts(mounts: &[ContainerMount]) -> Result<(), ContainerError> {
    let mut seen_targets = HashSet::with_capacity(mounts.len());
    for mount in mounts {
        let normalized = validate_mount(mount)?;
        if !seen_targets.insert(normalized) {
            return Err(ContainerError::InvalidSpec(format!(
                "mount target `{}` collides with an existing mount",
                mount.target
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_extra_args(extra_args: &[String]) -> Result<(), ContainerError> {
    let mut expecting_value = false;
    for arg in extra_args {
        if arg.contains(['\0', '\n', '\r']) {
            return Err(ContainerError::InvalidSpec(
                "extra_args contains control characters".to_string(),
            ));
        }
        if expecting_value {
            expecting_value = false;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" || arg == "--" {
            return Err(ContainerError::InvalidSpec(format!(
                "invalid extra_args token `{arg}`"
            )));
        }
        if arg.starts_with("--") {
            let flag_name = arg.split('=').next().unwrap_or(arg);
            if FORBIDDEN_EXTRA_FLAGS.contains(&flag_name) {
                return Err(ContainerError::InvalidSpec(format!(
                    "forbidden podman flag `{flag_name}` in extra_args"
                )));
            }
            if !arg.contains('=') && !SAFE_BOOLEAN_EXTRA_FLAGS.contains(&flag_name) {
                expecting_value = true;
            }
            continue;
        }
        let short = &arg[1..];
        let before_eq = short.split('=').next().unwrap_or(short);
        let has_eq = short.contains('=');
        let mut chars = before_eq.chars().peekable();
        while let Some(ch) = chars.next() {
            if matches!(ch, 'v' | 'u') {
                return Err(ContainerError::InvalidSpec(format!(
                    "forbidden podman flag `-{ch}` in extra_args"
                )));
            }
            if matches!(ch, 't' | 'i' | 'd' | 'q' | 'P') {
                continue;
            }
            if chars.peek().is_none() && !has_eq {
                expecting_value = true;
            }
            break;
        }
    }
    if expecting_value {
        return Err(ContainerError::InvalidSpec(
            "dangling value-taking flag at end of extra_args".to_string(),
        ));
    }
    Ok(())
}

fn redact_env_kv(token: &str) -> String {
    match token.split_once('=') {
        Some((key, _)) => format!("{key}=[REDACTED]"),
        None => token.to_string(),
    }
}

pub(super) fn format_redacted_command(program: &str, args: &[String]) -> String {
    let mut redacted = Vec::with_capacity(args.len());
    let mut redact_next_env = false;
    for arg in args {
        if redact_next_env {
            redact_next_env = false;
            redacted.push(redact_env_kv(arg));
        } else if arg == "-e" || arg == "--env" {
            redact_next_env = true;
            redacted.push(arg.clone());
        } else if let Some(rest) = arg.strip_prefix("--env=") {
            redacted.push(format!("--env={}", redact_env_kv(rest)));
        } else if let Some(rest) = arg.strip_prefix("-e") {
            if rest.is_empty() {
                redacted.push(arg.clone());
            } else if let Some(after_eq) = rest.strip_prefix('=') {
                redacted.push(format!("-e={}", redact_env_kv(after_eq)));
            } else {
                redacted.push(format!("-e{}", redact_env_kv(rest)));
            }
        } else {
            redacted.push(arg.clone());
        }
    }
    if redacted.is_empty() {
        program.to_string()
    } else {
        format!("{program} {}", redacted.join(" "))
    }
}

pub(super) fn validate_env_pair(key: &str, value: &str) -> Result<(), ContainerError> {
    if key.trim().is_empty() || key.contains(['=', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "invalid environment variable key `{key}`"
        )));
    }
    if value.contains('\0') {
        return Err(ContainerError::InvalidSpec(format!(
            "environment variable `{key}` value contains NUL byte"
        )));
    }
    Ok(())
}

pub(super) fn validate_label_pair(key: &str, value: &str) -> Result<(), ContainerError> {
    if key.trim().is_empty()
        || key.contains('=')
        || key.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ContainerError::InvalidSpec(format!(
            "invalid label key `{key}`"
        )));
    }
    if value.contains(['\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "label `{key}` value contains control characters"
        )));
    }
    Ok(())
}
