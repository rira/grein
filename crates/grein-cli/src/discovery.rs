use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AcpAgentKind {
    Agy,
    Claude,
    Custom,
}

impl AcpAgentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Custom => "custom",
        }
    }
}

const CLAUDE_NATIVE_ACP_STEMS: &[&str] = &["claude-agent-acp", "claude-code-acp"];

const DISCOVERY_CANDIDATES: &[(AcpAgentKind, &[&str])] = &[
    (AcpAgentKind::Agy, &["agy"]),
    (AcpAgentKind::Claude, CLAUDE_NATIVE_ACP_STEMS),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAgent {
    pub kind: AcpAgentKind,
    pub executable_path: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    IoError(String),
}

pub(crate) trait ExecutableLocator: Send + Sync {
    fn locate_in_path(&self, name: &OsStr, search_path: Option<&OsStr>) -> Option<PathBuf>;
    fn is_executable(&self, path: &Path) -> bool;
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WhichExecutableLocator;

impl ExecutableLocator for WhichExecutableLocator {
    fn locate_in_path(&self, name: &OsStr, search_path: Option<&OsStr>) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        let raw_paths = search_path?;
        let non_empty: Vec<PathBuf> = std::env::split_paths(raw_paths)
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect();
        if non_empty.is_empty() {
            return None;
        }
        let joined = std::env::join_paths(&non_empty).ok()?;
        which::which_in(name, Some(joined), ".").ok()
    }

    fn is_executable(&self, path: &Path) -> bool {
        let Some(file_name) = path.file_name() else {
            return false;
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        which::which_in(file_name, Some(parent.as_os_str()), ".").is_ok()
    }
}

fn find_kind_executable(
    locator: &dyn ExecutableLocator,
    kind: AcpAgentKind,
    candidate_names: &[&str],
    search_path: Option<&OsStr>,
) -> Option<AcpAgent> {
    for name in candidate_names {
        if let Some(executable_path) = locator.locate_in_path(OsStr::new(name), search_path) {
            return Some(AcpAgent {
                kind,
                executable_path,
                args: Vec::new(),
            });
        }
    }
    None
}

pub fn discover_acp_agents(search_path: Option<&str>) -> Vec<AcpAgent> {
    let env_path;
    let effective_path = match search_path {
        Some(p) => Some(OsStr::new(p)),
        None => {
            env_path = std::env::var_os("PATH");
            env_path.as_deref()
        }
    };
    let locator = WhichExecutableLocator;

    let mut discovered = Vec::new();
    let mut seen_kinds = HashSet::new();

    for &(kind, candidate_names) in DISCOVERY_CANDIDATES {
        if !seen_kinds.insert(kind) {
            continue;
        }
        if let Some(agent) = find_kind_executable(&locator, kind, candidate_names, effective_path) {
            discovered.push(agent);
        }
    }

    discovered
}

pub(crate) fn claude_acp_args(_executable: &Path) -> Vec<String> {
    Vec::new()
}

/// Raw agent declaration collected from `[[agents]]` or `[agent]`.
#[derive(Default)]
struct RawAgent {
    name: Option<String>,
    kind: Option<String>,
    command: Vec<String>,
    executable: Option<String>,
}

trait AgentManifestDecoder {
    fn decode(&self, contents: &str) -> Result<Vec<RawAgent>, String>;
}

struct TomlAgentManifestDecoder;

impl TomlAgentManifestDecoder {
    fn decode_table(table: &toml::Table) -> Result<RawAgent, String> {
        let command = match table.get("command") {
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "expected string in `command` array".to_string())
                })
                .collect::<Result<Vec<String>, String>>()?,
            Some(toml::Value::String(s)) => vec![s.clone()],
            _ => Vec::new(),
        };
        Ok(RawAgent {
            name: table
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            kind: table
                .get("kind")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            command,
            executable: table
                .get("executable")
                .or_else(|| table.get("path"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
        })
    }
}

impl AgentManifestDecoder for TomlAgentManifestDecoder {
    fn decode(&self, contents: &str) -> Result<Vec<RawAgent>, String> {
        let root: toml::Table = toml::from_str(contents).map_err(|e| e.to_string())?;
        let mut agents = Vec::new();
        if let Some(toml::Value::Array(entries)) = root.get("agents") {
            for entry in entries {
                if let Some(table) = entry.as_table() {
                    agents.push(Self::decode_table(table)?);
                }
            }
        }
        if let Some(toml::Value::Table(table)) = root.get("agent") {
            agents.push(Self::decode_table(table)?);
        }
        Ok(agents)
    }
}

pub(crate) fn kind_from_label(label: &str) -> AcpAgentKind {
    let trimmed = label.trim();
    let stem = Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed);
    match stem.trim().to_ascii_lowercase().as_str() {
        "agy" => AcpAgentKind::Agy,
        s if s == "claude" || CLAUDE_NATIVE_ACP_STEMS.contains(&s) => AcpAgentKind::Claude,
        _ => AcpAgentKind::Custom,
    }
}

fn into_agent(raw: RawAgent) -> Option<AcpAgent> {
    let executable = match raw.executable {
        Some(exe) if !exe.is_empty() => exe,
        _ => raw.command.first().filter(|c| !c.is_empty())?.clone(),
    };
    let kind = match raw.kind.as_deref().or(raw.name.as_deref()) {
        Some(label) => kind_from_label(label),
        None => kind_from_label(&executable),
    };
    let args = raw.command.get(1..).unwrap_or_default().to_vec();
    Some(AcpAgent {
        kind,
        executable_path: PathBuf::from(executable),
        args,
    })
}

pub fn resolve_agents_configuration<P: AsRef<Path>>(
    config_path: Option<P>,
    search_path: Option<&str>,
) -> Result<Vec<AcpAgent>, DiscoveryError> {
    let path = match config_path.as_ref().map(|p| p.as_ref()) {
        Some(p) if p.exists() => p,
        _ => return Ok(discover_acp_agents(search_path)),
    };

    let contents = fs::read_to_string(path)
        .map_err(|e| DiscoveryError::IoError(format!("{}: {e}", path.display())))?;
    let decoder = TomlAgentManifestDecoder;
    let raw_agents = decoder
        .decode(&contents)
        .map_err(|e| DiscoveryError::IoError(format!("{}: {e}", path.display())))?;

    let agents: Vec<AcpAgent> = raw_agents.into_iter().filter_map(into_agent).collect();
    if agents.is_empty() {
        Ok(discover_acp_agents(search_path))
    } else {
        Ok(agents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_exec(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write exec");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod");
        }
        path
    }

    #[test]
    fn claude_agent_acp_in_later_path_beats_claude_in_earlier_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let early = temp.path().join("early");
        let late = temp.path().join("late");
        fs::create_dir_all(&early).unwrap();
        fs::create_dir_all(&late).unwrap();

        let _early_claude = write_exec(&early, "claude");
        let late_acp = write_exec(&late, "claude-agent-acp");

        let search = std::env::join_paths([&early, &late])
            .expect("join_paths")
            .to_string_lossy()
            .into_owned();
        let discovered = discover_acp_agents(Some(&search));

        assert_eq!(
            discovered,
            vec![AcpAgent {
                kind: AcpAgentKind::Claude,
                executable_path: late_acp,
                args: Vec::new(),
            }]
        );
    }

    #[test]
    fn claude_code_acp_beats_claude_when_claude_agent_acp_is_absent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let early = temp.path().join("early");
        let late = temp.path().join("late");
        fs::create_dir_all(&early).unwrap();
        fs::create_dir_all(&late).unwrap();

        let _early_claude = write_exec(&early, "claude");
        let late_code_acp = write_exec(&late, "claude-code-acp");

        let search = std::env::join_paths([&early, &late])
            .expect("join_paths")
            .to_string_lossy()
            .into_owned();
        let discovered = discover_acp_agents(Some(&search));

        assert_eq!(
            discovered,
            vec![AcpAgent {
                kind: AcpAgentKind::Claude,
                executable_path: late_code_acp,
                args: Vec::new(),
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_and_duplicate_path_entries_discover_cleanly_without_duplicates() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let dir1 = temp.path().join("dir1");
        let dir2 = temp.path().join("dir2");
        let target_dir = temp.path().join("targets");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();
        fs::create_dir_all(&target_dir).unwrap();

        let _code_acp = write_exec(&dir1, "claude-code-acp");
        let real_agent_acp = write_exec(&target_dir, "real-claude-agent-acp");
        let linked_agent_acp = dir2.join("claude-agent-acp");
        symlink(&real_agent_acp, &linked_agent_acp).expect("symlink executable");
        symlink(target_dir.join("missing"), dir1.join("agy")).expect("broken symlink");

        let search = std::env::join_paths([&dir1, &dir2, &dir1])
            .expect("join_paths")
            .to_string_lossy()
            .into_owned();
        let discovered = discover_acp_agents(Some(&search));

        assert_eq!(
            discovered,
            vec![AcpAgent {
                kind: AcpAgentKind::Claude,
                executable_path: linked_agent_acp,
                args: Vec::new(),
            }]
        );
    }

    #[test]
    fn kind_from_label_maps_claude_acp_aliases_and_preserves_existing() {
        assert_eq!(kind_from_label("agy"), AcpAgentKind::Agy);
        assert_eq!(kind_from_label("AGY"), AcpAgentKind::Agy);
        assert_eq!(kind_from_label("/usr/bin/agy"), AcpAgentKind::Agy);
        assert_eq!(kind_from_label("claude"), AcpAgentKind::Claude);
        assert_eq!(kind_from_label("claude-agent-acp"), AcpAgentKind::Claude);
        assert_eq!(kind_from_label("claude-code-acp"), AcpAgentKind::Claude);
        assert_eq!(
            kind_from_label("/nix/store/123-claude/bin/CLAUDE-AGENT-ACP"),
            AcpAgentKind::Claude
        );
        assert_eq!(kind_from_label("custom-tool"), AcpAgentKind::Custom);
        assert_eq!(AcpAgentKind::Agy.label(), "agy");
        assert_eq!(AcpAgentKind::Claude.label(), "claude");
        assert_eq!(AcpAgentKind::Custom.label(), "custom");
    }

    #[test]
    fn plain_claude_cli_is_never_discovered_on_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bin_dir = temp.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let _plain_claude = write_exec(&bin_dir, "claude");

        let search = bin_dir.to_string_lossy().into_owned();
        let discovered = discover_acp_agents(Some(&search));
        assert!(discovered.is_empty());
    }

    #[test]
    fn claude_acp_args_always_returns_empty_without_invalid_acp_flag() {
        assert!(claude_acp_args(Path::new("claude-agent-acp")).is_empty());
        assert!(claude_acp_args(Path::new("/nix/store/abc/bin/claude-agent-acp")).is_empty());
        assert!(claude_acp_args(Path::new("/usr/local/bin/claude-code-acp")).is_empty());
        assert!(claude_acp_args(Path::new("CLAUDE-CODE-ACP.exe")).is_empty());
        assert!(claude_acp_args(Path::new("/usr/bin/claude")).is_empty());
        assert!(claude_acp_args(Path::new("claude")).is_empty());
        assert!(claude_acp_args(Path::new("/opt/wrapped-claude-acp")).is_empty());
    }

    #[test]
    fn toml_command_array_preserves_trailing_args_on_acp_agent() {
        #[derive(serde::Serialize)]
        struct AgentEntry {
            name: &'static str,
            command: Vec<&'static str>,
        }
        #[derive(serde::Serialize)]
        struct Manifest {
            agents: Vec<AgentEntry>,
        }

        let ws = grein_test_util::TempWorkspace::new().expect("temp workspace");
        let cfg_path = ws
            .write_toml(
                "grein.toml",
                &Manifest {
                    agents: vec![AgentEntry {
                        name: "claude",
                        command: vec!["npx", "-y", "@agentclientprotocol/claude-agent-acp"],
                    }],
                },
            )
            .expect("write cfg");

        let resolved = resolve_agents_configuration(Some(&cfg_path), None).expect("resolve agents");
        assert_eq!(
            resolved,
            vec![AcpAgent {
                kind: AcpAgentKind::Claude,
                executable_path: PathBuf::from("npx"),
                args: vec![
                    "-y".to_string(),
                    "@agentclientprotocol/claude-agent-acp".to_string()
                ],
            }]
        );
    }
}
