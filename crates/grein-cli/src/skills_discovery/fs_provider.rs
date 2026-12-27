use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use grein_core::port::dto::AgentSlashCommand;

use super::port::AgentCommandDiscoveryPort;

pub const MAX_DISCOVERED_FILES: usize = 512;
pub const MAX_FILE_BYTES: usize = 16 * 1024;
const MAX_COMMAND_DIR_DEPTH: usize = 16;

#[derive(Clone, Copy)]
enum CommandKind {
    Skill,
    Workflow,
    Cmd,
}

impl CommandKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Skill => "[skill]",
            Self::Workflow => "[workflow]",
            Self::Cmd => "[cmd]",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FsAgentCommandDiscoveryProvider {
    home_override: Option<Option<PathBuf>>,
}

impl FsAgentCommandDiscoveryProvider {
    pub fn new() -> Self {
        Self {
            home_override: None,
        }
    }

    pub fn with_home_dir(home_dir: Option<PathBuf>) -> Self {
        Self {
            home_override: Some(home_dir),
        }
    }

    fn resolve_home(&self) -> Option<PathBuf> {
        match &self.home_override {
            Some(explicit) => explicit.clone(),
            None => std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }
    }
}

impl AgentCommandDiscoveryPort for FsAgentCommandDiscoveryProvider {
    fn discover_commands(
        &self,
        provider_hint: Option<&str>,
        workspace_cwd: Option<&Path>,
    ) -> Vec<AgentSlashCommand> {
        let hint = normalize_provider_hint(provider_hint);
        let gemini = includes_gemini(hint.as_deref());
        let claude = includes_claude(hint.as_deref());
        let home = self.resolve_home();

        let mut collector = DiscoveryCollector::new();

        // 1. Repo-local (highest precedence)
        if let Some(repo) = workspace_cwd {
            collector.scan_skills_dir(&repo.join(".agents/skills"));
            if gemini {
                collector.scan_skills_dir(&repo.join(".gemini/skills"));
                collector.scan_flat_md_dir(&repo.join(".agent/workflows"), CommandKind::Workflow);
                collector.scan_flat_md_dir(&repo.join(".gemini/workflows"), CommandKind::Workflow);
            }
            if claude {
                collector.scan_commands_dir(&repo.join(".claude/commands"));
                collector.scan_skills_dir(&repo.join(".claude/skills"));
            }
        }

        // 2. User-global (medium precedence)
        if let Some(home_dir) = home.as_deref() {
            if gemini {
                collector.scan_skills_dir(&home_dir.join(".gemini/config/skills"));
                collector.scan_flat_md_dir(
                    &home_dir.join(".gemini/antigravity/global_workflows"),
                    CommandKind::Workflow,
                );
            }
            if claude {
                collector.scan_commands_dir(&home_dir.join(".claude/commands"));
                collector.scan_skills_dir(&home_dir.join(".claude/skills"));
            }
        }

        // 3. Builtin (lowest precedence)
        if let Some(home_dir) = home.as_deref() {
            if gemini {
                collector.scan_skills_dir(&home_dir.join(".gemini/antigravity-cli/builtin/skills"));
            }
        }

        collector.finish()
    }
}

fn normalize_provider_hint(provider_hint: Option<&str>) -> Option<String> {
    provider_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .map(|s| s.to_ascii_lowercase())
}

fn includes_gemini(hint: Option<&str>) -> bool {
    match hint {
        None => true,
        Some(h) => {
            h == "agy" || h.ends_with(".agy") || h.contains("antigravity") || h.contains("gemini")
        }
    }
}

fn includes_claude(hint: Option<&str>) -> bool {
    match hint {
        None => true,
        Some(h) => h.contains("claude"),
    }
}

struct DiscoveryCollector {
    files_seen: usize,
    seen_names: HashSet<String>,
    results: Vec<AgentSlashCommand>,
}

impl DiscoveryCollector {
    fn new() -> Self {
        Self {
            files_seen: 0,
            seen_names: HashSet::new(),
            results: Vec::new(),
        }
    }

    fn at_limit(&self) -> bool {
        self.files_seen >= MAX_DISCOVERED_FILES
    }

    fn push_command(&mut self, cmd: AgentSlashCommand) {
        let key = cmd.name.to_ascii_lowercase();
        if self.seen_names.insert(key) {
            self.results.push(cmd);
        }
    }

    fn read_bounded_regular_file(&mut self, path: &Path) -> Option<String> {
        if self.at_limit() {
            return None;
        }
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }
        self.files_seen += 1;
        let file = fs::File::open(path).ok()?;
        let cap = usize::try_from(meta.len().min(MAX_FILE_BYTES as u64)).unwrap_or(MAX_FILE_BYTES);
        let mut buf = Vec::with_capacity(cap);
        file.take(MAX_FILE_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    fn scan_skills_dir(&mut self, dir: &Path) {
        if self.at_limit() {
            return;
        }
        let Ok(entries) = sorted_non_symlink_entries(dir) else {
            return;
        };
        for (entry_path, is_dir) in entries {
            if self.at_limit() {
                break;
            }
            if !is_dir {
                continue;
            }
            let Some(dir_name) = entry_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let skill_file = entry_path.join("SKILL.md");
            let Some(content) = self.read_bounded_regular_file(&skill_file) else {
                continue;
            };
            if let Some(cmd) = parse_command_file(&content, dir_name, CommandKind::Skill) {
                self.push_command(cmd);
            }
        }
    }

    fn scan_flat_md_dir(&mut self, dir: &Path, kind: CommandKind) {
        if self.at_limit() {
            return;
        }
        let Ok(entries) = sorted_non_symlink_entries(dir) else {
            return;
        };
        for (entry_path, is_dir) in entries {
            if self.at_limit() {
                break;
            }
            if is_dir || !is_markdown_file(&entry_path) {
                continue;
            }
            let Some(stem) = entry_path
                .file_stem()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(content) = self.read_bounded_regular_file(&entry_path) else {
                continue;
            };
            if let Some(cmd) = parse_command_file(&content, stem, kind) {
                self.push_command(cmd);
            }
        }
    }

    fn scan_commands_dir(&mut self, root: &Path) {
        self.scan_commands_recursive(root, &[], 0);
    }

    fn scan_commands_recursive(&mut self, dir: &Path, prefix_parts: &[String], depth: usize) {
        if self.at_limit() || depth > MAX_COMMAND_DIR_DEPTH {
            return;
        }
        let Ok(entries) = sorted_non_symlink_entries(dir) else {
            return;
        };
        for (entry_path, is_dir) in entries {
            if self.at_limit() {
                break;
            }
            if is_dir {
                if let Some(seg) = entry_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let mut next_prefix = prefix_parts.to_vec();
                    next_prefix.push(seg.to_string());
                    self.scan_commands_recursive(&entry_path, &next_prefix, depth + 1);
                }
                continue;
            }
            if !is_markdown_file(&entry_path) {
                continue;
            }
            let Some(stem) = entry_path
                .file_stem()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let fallback_name = if prefix_parts.is_empty() {
                stem.to_string()
            } else {
                format!("{}:{stem}", prefix_parts.join(":"))
            };
            let Some(content) = self.read_bounded_regular_file(&entry_path) else {
                continue;
            };
            if let Some(cmd) = parse_command_file(&content, &fallback_name, CommandKind::Cmd) {
                self.push_command(cmd);
            }
        }
    }

    fn finish(mut self) -> Vec<AgentSlashCommand> {
        self.results.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });
        self.results
    }
}

fn sorted_non_symlink_entries(dir: &Path) -> std::io::Result<Vec<(PathBuf, bool)>> {
    let dir_meta = fs::symlink_metadata(dir)?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        out.push((path, meta.is_dir()));
    }
    out.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(out)
}

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn is_yaml_block_scalar(val: &str) -> bool {
    matches!(val, ">" | ">-" | ">+" | "|" | "|-" | "|+")
}

fn strip_yaml_quotes(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_command_file(
    content: &str,
    fallback_name: &str,
    kind: CommandKind,
) -> Option<AgentSlashCommand> {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = stripped.lines().collect();

    let mut fm_name: Option<String> = None;
    let mut fm_desc: Option<String> = None;
    let mut body_start = 0usize;

    if lines.first().map(|l| l.trim()) == Some("---") {
        if let Some(end_rel) = lines[1..].iter().position(|l| {
            let t = l.trim();
            t == "---" || t == "..."
        }) {
            let fm = &lines[1..1 + end_rel];
            body_start = 2 + end_rel;
            let mut idx = 0usize;
            while idx < fm.len() {
                let line = fm[idx];
                let trimmed = line.trim();
                if trimmed.is_empty()
                    || trimmed.starts_with('#')
                    || line.starts_with(' ')
                    || line.starts_with('\t')
                {
                    idx += 1;
                    continue;
                }
                let Some((raw_key, raw_rest)) = line.split_once(':') else {
                    idx += 1;
                    continue;
                };
                let key = raw_key.trim();
                let val = raw_rest.trim();
                let extracted = if is_yaml_block_scalar(val) {
                    let mut first_line: Option<String> = None;
                    let mut j = idx + 1;
                    while j < fm.len() {
                        let sub = fm[j];
                        let sub_trimmed = sub.trim();
                        if sub_trimmed.is_empty() || sub.starts_with(' ') || sub.starts_with('\t') {
                            if first_line.is_none() && !sub_trimmed.is_empty() {
                                first_line = Some(strip_yaml_quotes(sub_trimmed));
                            }
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    idx = j;
                    first_line.unwrap_or_default()
                } else {
                    idx += 1;
                    strip_yaml_quotes(val)
                };
                if !extracted.is_empty() {
                    if key == "name" && fm_name.is_none() {
                        fm_name = Some(extracted);
                    } else if key == "description" && fm_desc.is_none() {
                        fm_desc = Some(extracted);
                    }
                }
            }
        }
    }

    let raw_name = fm_name.unwrap_or_else(|| fallback_name.to_string());
    let clean_name = raw_name.trim().trim_start_matches('/').to_string();
    if clean_name.is_empty() {
        return None;
    }

    let body_start = if body_start == 0 && lines.first().map(|l| l.trim()) == Some("---") {
        1
    } else {
        body_start
    };
    let body_desc = if fm_desc.is_none() {
        lines[body_start..]
            .iter()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty() && *l != "---" && *l != "...")
            .map(str::to_string)
    } else {
        None
    };

    let raw_desc = fm_desc
        .or(body_desc)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let description = if raw_desc.is_empty() {
        kind.prefix().to_string()
    } else {
        format!("{} {raw_desc}", kind.prefix())
    };

    Some(AgentSlashCommand {
        name: clean_name,
        description,
        arg_hint: None,
    })
}
