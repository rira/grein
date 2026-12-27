use std::collections::HashSet;
use std::path::Component;

use super::port::{ContainerError, ContainerMount};

const ALLOWED_LONG_BOOL_FLAGS: &[&str] = &[
    "--init",
    "--read-only",
    "--read-only-tmpfs",
    "--no-hosts",
    "--no-healthcheck",
    "--sig-proxy",
    "--quiet",
    "--tty",
    "--interactive",
    "--detach",
    "--rm",
];

const ALLOWED_LONG_VALUE_FLAGS: &[&str] = &[
    "--pids-limit",
    "--memory",
    "--memory-reservation",
    "--memory-swap",
    "--memory-swappiness",
    "--cpus",
    "--cpu-shares",
    "--cpu-period",
    "--cpu-quota",
    "--cpuset-cpus",
    "--cpuset-mems",
    "--blkio-weight",
    "--ulimit",
    "--shm-size",
    "--tmpfs",
    "--hostname",
    "--stop-signal",
    "--stop-timeout",
    "--restart",
    "--label",
    "--env",
    "--cap-drop",
    "--dns",
    "--dns-opt",
    "--dns-search",
];

const ALLOWED_SHORT_BOOL_FLAGS: &[char] = &['t', 'i', 'd', 'q'];
const ALLOWED_SHORT_VALUE_FLAGS: &[char] = &['m', 'e', 'l'];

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

pub(super) fn validate_network<'a>(net: &'a str, kind: &str) -> Result<&'a str, ContainerError> {
    validate_non_flag_token(net, kind)?;
    let lower = net.to_ascii_lowercase();
    let has_disallowed_opt = lower.split([':', ',', ';']).any(|part| {
        let key = part.split_once('=').map_or(part, |(k, _)| k);
        matches!(
            key,
            "allow_host_loopback"
                | "host_loopback"
                | "host-gw"
                | "--map-gw"
                | "map-gw"
                | "--map-guest-addr"
                | "map-guest-addr"
                | "--map-host-loopback"
                | "map-host-loopback"
                | "--host-loopback"
        )
    });
    if lower == "host"
        || lower.starts_with("container:")
        || lower.starts_with("ns:")
        || has_disallowed_opt
    {
        return Err(ContainerError::InvalidSpec(format!(
            "{kind} `{net}` is disallowed for container isolation"
        )));
    }
    Ok(net)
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
    if !workdir.starts_with('/') {
        return Err(ContainerError::InvalidSpec(format!(
            "workdir `{workdir}` must start with `/`"
        )));
    }
    if workdir.chars().any(char::is_control) {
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

fn normalize_mount_source(
    source: &std::path::Path,
    source_str: &str,
) -> Result<String, ContainerError> {
    let mut parts = Vec::new();
    for component in source.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                return Err(ContainerError::InvalidSpec(format!(
                    "mount source `{source_str}` must not contain `..` traversal segments"
                )));
            }
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::Prefix(_) => {
                return Err(ContainerError::InvalidSpec(format!(
                    "mount source `{source_str}` contains unsupported path prefix"
                )));
            }
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn canonicalize_mount_source_or_ancestor(
    source: &std::path::Path,
    source_str: &str,
) -> Result<std::path::PathBuf, ContainerError> {
    let mut current = source;
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        match std::fs::canonicalize(current) {
            Ok(mut resolved) => {
                for segment in tail.iter().rev() {
                    resolved.push(segment);
                }
                return Ok(resolved);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::symlink_metadata(current)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    return Err(ContainerError::InvalidSpec(format!(
                        "mount source `{source_str}` contains unresolvable symlink `{}`",
                        current.display()
                    )));
                }
                let Some(parent) = current.parent() else {
                    return Err(ContainerError::InvalidSpec(format!(
                        "failed to canonicalize mount source `{source_str}`: {err}"
                    )));
                };
                if parent == current {
                    return Err(ContainerError::InvalidSpec(format!(
                        "failed to canonicalize mount source `{source_str}`: {err}"
                    )));
                }
                if let Some(name) = current.file_name() {
                    tail.push(name);
                }
                current = parent;
            }
            Err(err) => {
                return Err(ContainerError::InvalidSpec(format!(
                    "failed to canonicalize mount source `{source_str}`: {err}"
                )));
            }
        }
    }
}

fn is_sensitive_mount_source(normalized: &str) -> bool {
    if normalized == "/"
        || normalized.ends_with("/docker.sock")
        || normalized.ends_with("/podman.sock")
    {
        return true;
    }
    for prefix in [
        "/etc",
        "/private/etc",
        "/proc",
        "/sys",
        "/dev",
        "/run",
        "/var/run",
        "/private/var/run",
        "/run/podman",
        "/run/user",
        "/var/run/docker.sock",
        "/run/podman/podman.sock",
    ] {
        if normalized == prefix
            || normalized
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return true;
        }
    }
    false
}

fn validate_tmpfs_value(val: &str) -> Result<(), ContainerError> {
    let (target, opts_opt) = match val.split_once(':') {
        Some((t, o)) => (t, Some(o)),
        None => (val, None),
    };
    let normalized = normalize_mount_target(target)?;
    if matches!(normalized.as_str(), "/" | "/etc" | "/etc/grein")
        || normalized.starts_with("/etc/grein/")
    {
        return Err(ContainerError::InvalidSpec(format!(
            "tmpfs target `{target}` collides with protected path"
        )));
    }
    if let Some(opts) = opts_opt {
        for raw_opt in opts.split(',') {
            let key = raw_opt
                .split_once('=')
                .map_or(raw_opt, |(k, _)| k)
                .trim()
                .to_ascii_lowercase();
            if matches!(key.as_str(), "exec" | "suid" | "dev") {
                return Err(ContainerError::InvalidSpec(format!(
                    "tmpfs option `{key}` is disallowed for container isolation"
                )));
            }
        }
    }
    Ok(())
}

fn validate_mount(mount: &ContainerMount) -> Result<(String, String), ContainerError> {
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
    let normalized_source = normalize_mount_source(&mount.source, &source_str)?;
    if is_sensitive_mount_source(&normalized_source) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` targets a sensitive host path"
        )));
    }
    let canonical_path = canonicalize_mount_source_or_ancestor(&mount.source, &source_str)?;
    let Some(canonical_raw) = canonical_path.to_str() else {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` resolves to a non-UTF-8 path"
        )));
    };
    if canonical_raw.starts_with('-') || canonical_raw.contains([':', '\0', '\n', '\r']) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` resolves to an invalid path `{canonical_raw}`"
        )));
    }
    let canonical_source = normalize_mount_source(&canonical_path, &source_str)?;
    if is_sensitive_mount_source(&canonical_source) {
        return Err(ContainerError::InvalidSpec(format!(
            "mount source `{source_str}` targets a sensitive host path"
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
    Ok((canonical_source, normalized))
}

pub(super) fn validate_mounts(mounts: &[ContainerMount]) -> Result<Vec<String>, ContainerError> {
    let mut seen_targets = HashSet::with_capacity(mounts.len());
    let mut canonical_sources = Vec::with_capacity(mounts.len());
    for mount in mounts {
        let (canonical_source, normalized) = validate_mount(mount)?;
        if !seen_targets.insert(normalized) {
            return Err(ContainerError::InvalidSpec(format!(
                "mount target `{}` collides with an existing mount",
                mount.target
            )));
        }
        canonical_sources.push(canonical_source);
    }
    Ok(canonical_sources)
}

fn redact_if_kv(token: &str) -> &str {
    if token.contains('=') {
        "<redacted>"
    } else {
        token
    }
}

fn validate_extra_value(val: &str, context: &str) -> Result<(), ContainerError> {
    if val.is_empty() {
        return Err(ContainerError::InvalidSpec(format!(
            "empty value for podman flag `{context}` in extra_args"
        )));
    }
    if matches!(context, "--env" | "-e") && val.contains('=') {
        return Err(ContainerError::InvalidSpec(format!(
            "podman flag `{context}` in extra_args must not contain `=` values; use ContainerRunSpec::env"
        )));
    }
    if val.starts_with('-') {
        let display_val = redact_if_kv(val);
        return Err(ContainerError::InvalidSpec(format!(
            "value `{display_val}` for podman flag `{context}` must not start with `-`"
        )));
    }
    if context == "--tmpfs" {
        validate_tmpfs_value(val)?;
    }
    Ok(())
}

pub(super) fn validate_extra_args(extra_args: &[String]) -> Result<(), ContainerError> {
    let mut expecting_value_for: Option<&str> = None;
    for arg in extra_args {
        if arg.contains(['\0', '\n', '\r']) {
            return Err(ContainerError::InvalidSpec(
                "extra_args contains control characters".to_string(),
            ));
        }
        if let Some(flag_name) = expecting_value_for.take() {
            validate_extra_value(arg, flag_name)?;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" || arg == "--" {
            let display_arg = redact_if_kv(arg);
            return Err(ContainerError::InvalidSpec(format!(
                "invalid extra_args token `{display_arg}`"
            )));
        }
        if arg.starts_with("--") {
            let (flag_name, inline_val) = match arg.split_once('=') {
                Some((name, val)) => (name, Some(val)),
                None => (arg.as_str(), None),
            };
            if ALLOWED_LONG_BOOL_FLAGS.contains(&flag_name) {
                if inline_val.is_some() {
                    return Err(ContainerError::InvalidSpec(format!(
                        "boolean podman flag `{flag_name}` does not take a value"
                    )));
                }
                continue;
            }
            if ALLOWED_LONG_VALUE_FLAGS.contains(&flag_name) {
                if let Some(val) = inline_val {
                    validate_extra_value(val, flag_name)?;
                } else {
                    expecting_value_for = Some(flag_name);
                }
                continue;
            }
            return Err(ContainerError::InvalidSpec(format!(
                "disallowed podman flag `{flag_name}` in extra_args"
            )));
        }
        let short = &arg[1..];
        let mut idx = 0;
        while idx < short.len() {
            let rest = &short[idx..];
            let Some(ch) = rest.chars().next() else {
                break;
            };
            if ALLOWED_SHORT_BOOL_FLAGS.contains(&ch) {
                idx += ch.len_utf8();
                continue;
            }
            if ALLOWED_SHORT_VALUE_FLAGS.contains(&ch) {
                let after = &rest[ch.len_utf8()..];
                if after.is_empty() {
                    expecting_value_for = Some(match ch {
                        'm' => "-m",
                        'e' => "-e",
                        'l' => "-l",
                        _ => "-?",
                    });
                } else {
                    let val = after.strip_prefix('=').unwrap_or(after);
                    validate_extra_value(val, &format!("-{ch}"))?;
                }
                break;
            }
            return Err(ContainerError::InvalidSpec(format!(
                "disallowed podman flag `-{ch}` in extra_args"
            )));
        }
    }
    if expecting_value_for.is_some() {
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

fn format_bundled_short_env_arg(arg: &str) -> Option<(String, bool)> {
    let short = arg.strip_prefix('-')?;
    if short.is_empty() || short.starts_with('-') {
        return None;
    }
    let mut offset = 0usize;
    while offset < short.len() {
        let rest = &short[offset..];
        let ch = rest.chars().next()?;
        if ALLOWED_SHORT_BOOL_FLAGS.contains(&ch) {
            offset += ch.len_utf8();
            continue;
        }
        if ch == 'e' {
            let prefix_end = 1 + offset + ch.len_utf8();
            let prefix = &arg[..prefix_end];
            let after_e = &arg[prefix_end..];
            if after_e.is_empty() {
                return Some((arg.to_string(), true));
            }
            if let Some(after_eq) = after_e.strip_prefix('=') {
                return Some((format!("{prefix}={}", redact_env_kv(after_eq)), false));
            }
            return Some((format!("{prefix}{}", redact_env_kv(after_e)), false));
        }
        return None;
    }
    None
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
        } else if let Some((formatted, next_env)) = format_bundled_short_env_arg(arg) {
            redact_next_env = next_env;
            redacted.push(formatted);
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
