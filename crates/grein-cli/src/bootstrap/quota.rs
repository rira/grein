use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use grein_core::port::dto::{ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot};
use serde::Deserialize;

use crate::engine::{EngineError, ProviderQuotaPort};

const DEFAULT_QUOTA_TIMEOUT: Duration = Duration::from_secs(10);

pub struct AgyCliQuotaProvider {
    timeout: Duration,
}

impl Default for AgyCliQuotaProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AgyCliQuotaProvider {
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_QUOTA_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

#[derive(Deserialize)]
struct AgyUsageResponse {
    status: String,
    #[serde(default)]
    command: Option<AgyUsageCommand>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct AgyUsageCommand {
    #[serde(default)]
    name: Option<String>,
    data: AgyUsageData,
}

#[derive(Deserialize)]
struct AgyUsageData {
    #[serde(default)]
    groups: Vec<AgyUsageGroup>,
}

#[derive(Deserialize)]
struct AgyUsageGroup {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    buckets: Vec<AgyUsageBucket>,
}

#[derive(Deserialize)]
struct AgyUsageBucket {
    id: String,
    name: String,
    window: String,
    remaining_fraction: f64,
    #[serde(default)]
    reset_time: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[cfg(unix)]
fn is_etxtbsy(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(26)
}

#[cfg(not(unix))]
fn is_etxtbsy(_err: &std::io::Error) -> bool {
    false
}

fn non_empty_opt(raw: Option<String>) -> Option<String> {
    raw.filter(|s| !s.trim().is_empty())
}

fn parse_agy_usage_json(
    provider_id: &str,
    display_name: &str,
    stdout: &[u8],
) -> Result<ProviderQuotaSnapshot, EngineError> {
    let parsed: AgyUsageResponse = serde_json::from_slice(stdout).map_err(|e| {
        EngineError::Transport(format!("invalid JSON from `agy usage --json`: {e}"))
    })?;

    if parsed.status != "SUCCESS" {
        let detail = parsed.error.map(|v| format!(": {v}")).unwrap_or_default();
        return Err(EngineError::Transport(format!(
            "`agy usage --json` returned status `{}`{detail}",
            parsed.status
        )));
    }

    let command = parsed.command.ok_or_else(|| {
        EngineError::Transport("`agy usage --json` response missing `command` field".to_string())
    })?;
    if let Some(name) = command.name.as_deref() {
        if name != "usage" {
            return Err(EngineError::Transport(format!(
                "`agy usage --json` returned unexpected command `{name}`"
            )));
        }
    }

    let mut groups = Vec::with_capacity(command.data.groups.len());
    for raw_group in command.data.groups {
        let mut buckets = Vec::with_capacity(raw_group.buckets.len());
        for raw_bucket in raw_group.buckets {
            if !raw_bucket.remaining_fraction.is_finite() {
                return Err(EngineError::Transport(format!(
                    "`agy usage --json` returned non-finite remaining_fraction for `{}`",
                    raw_bucket.id
                )));
            }
            buckets.push(ProviderQuotaBucket {
                id: raw_bucket.id,
                name: raw_bucket.name,
                window: raw_bucket.window,
                remaining_fraction: raw_bucket.remaining_fraction.clamp(0.0, 1.0),
                reset_time: non_empty_opt(raw_bucket.reset_time),
                description: non_empty_opt(raw_bucket.description),
            });
        }
        groups.push(ProviderQuotaGroup {
            name: raw_group.name,
            description: non_empty_opt(raw_group.description),
            buckets,
        });
    }

    Ok(ProviderQuotaSnapshot {
        provider_id: provider_id.to_string(),
        provider_display_name: display_name.to_string(),
        groups,
    })
}

#[async_trait]
impl ProviderQuotaPort for AgyCliQuotaProvider {
    async fn fetch_quota(
        &self,
        provider_id: &str,
        display_name: &str,
        executable: &str,
        cwd: &Path,
    ) -> Result<ProviderQuotaSnapshot, EngineError> {
        let mut cmd = tokio::process::Command::new(executable);
        cmd.args(["usage", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if cwd.is_dir() {
            cmd.current_dir(cwd);
        }

        let mut attempt = 0u8;
        let child = loop {
            match cmd.spawn() {
                Ok(child) => break child,
                Err(e) if is_etxtbsy(&e) && attempt < 8 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => {
                    return Err(EngineError::Transport(format!(
                        "failed to spawn `{executable} usage --json`: {e}"
                    )));
                }
            }
        };
        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                EngineError::Transport(format!(
                    "`{executable} usage --json` timed out after {}ms",
                    self.timeout.as_millis()
                ))
            })?
            .map_err(|e| {
                EngineError::Transport(format!(
                    "failed waiting for `{executable} usage --json`: {e}"
                ))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            return Err(EngineError::Transport(format!(
                "`{executable} usage --json` exited with {}{suffix}",
                output.status
            )));
        }

        parse_agy_usage_json(provider_id, display_name, &output.stdout)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn write_script(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn fetch_quota_parses_valid_json_clamps_fractions_and_handles_omitted_fields() {
        let temp = tempfile::tempdir().expect("tempdir");
        let args_log = temp.path().join("args.txt");
        let pwd_log = temp.path().join("pwd.txt");
        let work_dir = temp.path().join("workspace");
        fs::create_dir_all(&work_dir).expect("mkdir");

        let script = write_script(
            temp.path(),
            "fake-agy",
            &format!(
                r#"printf '%s\n' "$*" > "{}"
pwd > "{}"
cat <<'JSON'
{{
  "status": "SUCCESS",
  "command": {{
    "name": "usage",
    "data": {{
      "groups": [
        {{
          "name": "Claude",
          "description": "Shared Claude quota",
          "buckets": [
            {{
              "id": "claude-weekly",
              "name": "Weekly",
              "window": "weekly",
              "remaining_fraction": 1.25,
              "reset_time": "2026-12-20T00:00:00Z",
              "description": "Weekly pool"
            }},
            {{
              "id": "claude-5h",
              "name": "5h",
              "window": "5h",
              "remaining_fraction": -0.1
            }}
          ]
        }},
        {{
          "name": "Gemini",
          "buckets": [
            {{
              "id": "gemini-5h",
              "name": "5h",
              "window": "5h",
              "remaining_fraction": 0.99,
              "reset_time": null
            }}
          ]
        }}
      ]
    }}
  }}
}}
JSON"#,
                args_log.display(),
                pwd_log.display()
            ),
        );

        let provider = AgyCliQuotaProvider::new();
        let snap = provider
            .fetch_quota("agy", "Antigravity (agy)", &script, &work_dir)
            .await
            .expect("fetch_quota");

        assert_eq!(
            fs::read_to_string(&args_log).unwrap().trim(),
            "usage --json"
        );
        assert_eq!(
            Path::new(fs::read_to_string(&pwd_log).unwrap().trim())
                .canonicalize()
                .unwrap(),
            work_dir.canonicalize().unwrap()
        );
        assert_eq!(snap.provider_id, "agy");
        assert_eq!(snap.provider_display_name, "Antigravity (agy)");
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.groups[0].name, "Claude");
        assert_eq!(
            snap.groups[0].description.as_deref(),
            Some("Shared Claude quota")
        );
        assert_eq!(snap.groups[0].buckets[0].remaining_fraction, 1.0);
        assert_eq!(
            snap.groups[0].buckets[0].reset_time.as_deref(),
            Some("2026-12-20T00:00:00Z")
        );
        assert_eq!(snap.groups[0].buckets[1].remaining_fraction, 0.0);
        assert_eq!(snap.groups[0].buckets[1].reset_time, None);
        assert_eq!(snap.groups[0].buckets[1].description, None);
        assert_eq!(snap.groups[1].description, None);
        assert_eq!(snap.groups[1].buckets[0].remaining_fraction, 0.99);
        assert_eq!(snap.groups[1].buckets[0].reset_time, None);
    }

    #[tokio::test]
    async fn fetch_quota_reports_transport_errors_on_failure_cases() {
        let temp = tempfile::tempdir().expect("tempdir");
        let provider = AgyCliQuotaProvider::with_timeout(Duration::from_secs(5));

        // 1. Spawn error
        let missing = temp.path().join("does-not-exist");
        let err = provider
            .fetch_quota(
                "agy",
                "Antigravity",
                &missing.to_string_lossy(),
                temp.path(),
            )
            .await
            .expect_err("missing executable");
        assert!(matches!(err, EngineError::Transport(ref m) if m.contains("failed to spawn")));

        // 2. Non-zero exit
        let fail_script = write_script(temp.path(), "fail-agy", "echo 'auth expired' >&2; exit 2");
        let err = provider
            .fetch_quota("agy", "Antigravity", &fail_script, temp.path())
            .await
            .expect_err("non-zero exit");
        assert!(matches!(err, EngineError::Transport(ref m) if m.contains("auth expired")));

        // 3. Invalid JSON
        let bad_json = write_script(temp.path(), "bad-json", "echo '{not json'");
        let err = provider
            .fetch_quota("agy", "Antigravity", &bad_json, temp.path())
            .await
            .expect_err("invalid json");
        assert!(matches!(err, EngineError::Transport(ref m) if m.contains("invalid JSON")));

        // 4. Non-SUCCESS status
        let err_status = write_script(
            temp.path(),
            "err-status",
            r#"echo '{"status":"ERROR","error":"not logged in"}'"#,
        );
        let err = provider
            .fetch_quota("agy", "Antigravity", &err_status, temp.path())
            .await
            .expect_err("non-success status");
        assert!(matches!(err, EngineError::Transport(ref m) if m.contains("status `ERROR`")));

        // 5. Timeout
        let timeout_provider = AgyCliQuotaProvider::with_timeout(Duration::from_millis(100));
        let slow_script = write_script(temp.path(), "slow-agy", "sleep 2");
        let err = timeout_provider
            .fetch_quota("agy", "Antigravity", &slow_script, temp.path())
            .await
            .expect_err("timeout");
        assert!(matches!(err, EngineError::Transport(ref m) if m.contains("timed out")));
    }

    #[test]
    fn parse_agy_usage_json_rejects_non_finite_fraction() {
        let payload = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"id":"b","name":"B","window":"5h","remaining_fraction":1e400}]}]}}}"#;
        let err = parse_agy_usage_json("agy", "Antigravity", payload)
            .expect_err("non-finite or overflowing JSON float must fail parsing");
        assert!(matches!(err, EngineError::Transport(_)));
    }
}
