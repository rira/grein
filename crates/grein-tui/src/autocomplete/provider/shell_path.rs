use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lru::LruCache;

use crate::autocomplete::host::extract_active_token;
use crate::autocomplete::spi::{
    is_shell_command_line, push_unique, strip_prefix_ci, CompletionMode, CompletionProvider,
    CompletionRequest, PopupCandidate, Suggestion, SuggestionTier, MAX_MATCHES,
};

const POSIX_BUILTINS: &[&str] = &[
    "alias", "cd", "clear", "echo", "env", "exit", "export", "history", "pwd", "source", "type",
    "unset", "which",
];

const MAX_DIR_READ_ENTRIES: usize = 512;
const DIR_CACHE_TTL: Duration = Duration::from_secs(2);
const PATH_CACHE_TTL: Duration = Duration::from_secs(30);
const DIR_CACHE_CAPACITY: usize = 32;
const PATH_CACHE_CAPACITY: usize = 8;
const MAX_POPUP_CANDIDATES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathExecutable {
    pub name: String,
    pub is_builtin: bool,
    pub source_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsPathEntry {
    pub full_text: String,
    pub insert_suffix: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone)]
struct DirEntryCached {
    name: String,
    is_dir: bool,
}

#[derive(Debug, Clone)]
struct DirCacheEntry {
    cached_at: Instant,
    entries: Arc<Vec<DirEntryCached>>,
}

#[derive(Debug, Clone)]
struct PathCacheEntry {
    cached_at: Instant,
    executables: Arc<Vec<PathExecutable>>,
}

static PATH_CACHE: OnceLock<Mutex<LruCache<Option<OsString>, PathCacheEntry>>> = OnceLock::new();
static DIR_CACHE: OnceLock<Mutex<LruCache<PathBuf, DirCacheEntry>>> = OnceLock::new();
static PATH_IN_FLIGHT: OnceLock<Mutex<HashSet<Option<OsString>>>> = OnceLock::new();
static DIR_IN_FLIGHT: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
static CACHE_REFRESHED: AtomicBool = AtomicBool::new(false);

pub(crate) fn take_cache_refreshed() -> bool {
    CACHE_REFRESHED.swap(false, Ordering::AcqRel)
}

struct InFlightGuard<K: Eq + std::hash::Hash + 'static> {
    set: &'static OnceLock<Mutex<HashSet<K>>>,
    key: Option<K>,
}

impl<K: Eq + std::hash::Hash + 'static> Drop for InFlightGuard<K> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if let Some(in_flight) = self.set.get() {
                if let Ok(mut set) = in_flight.lock() {
                    set.remove(&key);
                }
            }
        }
    }
}

fn new_lru_cache<K: std::hash::Hash + Eq, V>(capacity: usize) -> LruCache<K, V> {
    LruCache::new(NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN))
}

pub fn expand_tilde_with_home(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    if raw == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home_dir = home?;
        return Some(if rest.is_empty() {
            home_dir.to_path_buf()
        } else {
            home_dir.join(rest)
        });
    }
    Some(PathBuf::from(raw))
}

#[cfg(unix)]
fn is_executable_file(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_executable_file(meta: &fs::Metadata) -> bool {
    meta.is_file()
}

fn scan_path_executables_blocking(path_key: Option<OsString>) -> Arc<Vec<PathExecutable>> {
    let dirs: Vec<PathBuf> = path_key
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut executables: Vec<PathExecutable> = Vec::new();

    for &builtin in POSIX_BUILTINS {
        seen.insert(builtin.to_string());
        executables.push(PathExecutable {
            name: builtin.to_string(),
            is_builtin: true,
            source_dir: None,
        });
    }

    for dir in &dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        let dir_display = dir.to_string_lossy().into_owned();
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !is_executable_file(&meta) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            executables.push(PathExecutable {
                name,
                is_builtin: false,
                source_dir: Some(dir_display.clone()),
            });
        }
    }

    executables.sort_by(|a, b| a.name.cmp(&b.name));
    let arc = Arc::new(executables);

    let cache = PATH_CACHE.get_or_init(|| Mutex::new(new_lru_cache(PATH_CACHE_CAPACITY)));
    if let Ok(mut guard) = cache.lock() {
        guard.put(
            path_key,
            PathCacheEntry {
                cached_at: Instant::now(),
                executables: Arc::clone(&arc),
            },
        );
    }

    arc
}

fn builtin_executables() -> Arc<Vec<PathExecutable>> {
    let mut executables: Vec<PathExecutable> = POSIX_BUILTINS
        .iter()
        .map(|&name| PathExecutable {
            name: name.to_string(),
            is_builtin: true,
            source_dir: None,
        })
        .collect();
    executables.sort_by(|a, b| a.name.cmp(&b.name));
    Arc::new(executables)
}

pub fn scan_path_executables(path_env: Option<&OsStr>) -> Arc<Vec<PathExecutable>> {
    let path_key = path_env.map(OsStr::to_os_string);
    let now = Instant::now();
    let cache = PATH_CACHE.get_or_init(|| Mutex::new(new_lru_cache(PATH_CACHE_CAPACITY)));
    let cached = cache.lock().ok().and_then(|mut guard| {
        guard
            .get(&path_key)
            .map(|slot| (Arc::clone(&slot.executables), now.duration_since(slot.cached_at) < PATH_CACHE_TTL))
    });

    if let Some((execs, true)) = cached {
        return execs;
    }

    let stale = cached.map(|(execs, _)| execs);
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let in_flight = PATH_IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
        let should_spawn = in_flight
            .lock()
            .ok()
            .is_some_and(|mut set| set.insert(path_key.clone()));
        if should_spawn {
            let is_cold = stale.is_none();
            let guard = InFlightGuard {
                set: &PATH_IN_FLIGHT,
                key: Some(path_key.clone()),
            };
            let key_for_task = path_key.clone();
            handle.spawn_blocking(move || {
                let _guard = guard;
                let _ = scan_path_executables_blocking(key_for_task);
                if is_cold {
                    CACHE_REFRESHED.store(true, Ordering::Release);
                }
            });
        }
        return stale.unwrap_or_else(builtin_executables);
    }

    scan_path_executables_blocking(path_key)
}

fn read_dir_blocking(dir: &Path) -> Arc<Vec<DirEntryCached>> {
    let now = Instant::now();
    let mut entries = Vec::new();
    if let Ok(read_dir) = fs::read_dir(dir) {
        for entry in read_dir.flatten().take(MAX_DIR_READ_ENTRIES) {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let is_dir = entry
                .file_type()
                .map(|ft| {
                    if ft.is_symlink() {
                        fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
                    } else {
                        ft.is_dir()
                    }
                })
                .unwrap_or(false);
            entries.push(DirEntryCached { name, is_dir });
        }
    }

    let arc = Arc::new(entries);
    let cache = DIR_CACHE.get_or_init(|| Mutex::new(new_lru_cache(DIR_CACHE_CAPACITY)));
    if let Ok(mut guard) = cache.lock() {
        guard.put(
            dir.to_path_buf(),
            DirCacheEntry {
                cached_at: now,
                entries: Arc::clone(&arc),
            },
        );
    }
    arc
}

fn read_dir_cached(dir: &Path) -> Arc<Vec<DirEntryCached>> {
    let cache = DIR_CACHE.get_or_init(|| Mutex::new(new_lru_cache(DIR_CACHE_CAPACITY)));
    let now = Instant::now();
    let cached = cache.lock().ok().and_then(|mut guard| {
        guard.get(dir).map(|slot| {
            (
                Arc::clone(&slot.entries),
                now.duration_since(slot.cached_at) < DIR_CACHE_TTL,
            )
        })
    });

    if let Some((entries, true)) = cached {
        return entries;
    }

    let stale = cached.map(|(entries, _)| entries);
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let dir_buf = dir.to_path_buf();
        let in_flight = DIR_IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
        let should_spawn = in_flight
            .lock()
            .ok()
            .is_some_and(|mut set| set.insert(dir_buf.clone()));
        if should_spawn {
            let is_cold = stale.is_none();
            let guard = InFlightGuard {
                set: &DIR_IN_FLIGHT,
                key: Some(dir_buf.clone()),
            };
            handle.spawn_blocking(move || {
                let _guard = guard;
                let _ = read_dir_blocking(&dir_buf);
                if is_cold {
                    CACHE_REFRESHED.store(true, Ordering::Release);
                }
            });
        }
        return stale.unwrap_or_else(|| Arc::new(Vec::new()));
    }

    read_dir_blocking(dir)
}

fn split_dir_and_file_prefix(rel: &str) -> (&str, &str) {
    match rel.rfind('/') {
        Some(pos) => (&rel[..=pos], &rel[pos + 1..]),
        None => ("", rel),
    }
}

pub fn complete_fs_path(
    token: &str,
    cwd: Option<&Path>,
    home: Option<&Path>,
    max_results: usize,
) -> Vec<FsPathEntry> {
    if max_results == 0 {
        return Vec::new();
    }

    if token == "~" {
        if home.is_some() {
            return vec![FsPathEntry {
                full_text: "~/".to_string(),
                insert_suffix: "/".to_string(),
                is_dir: true,
            }];
        }
        return Vec::new();
    }

    let (disk_dir, display_dir, file_prefix): (PathBuf, String, &str) =
        if let Some(after_tilde) = token.strip_prefix("~/") {
            let (dir_rel, file_pref) = split_dir_and_file_prefix(after_tilde);
            let tilde_dir = if dir_rel.is_empty() {
                "~".to_string()
            } else {
                format!("~/{dir_rel}")
            };
            let Some(disk) = expand_tilde_with_home(&tilde_dir, home) else {
                return Vec::new();
            };
            (disk, format!("~/{dir_rel}"), file_pref)
        } else if token.starts_with('/') {
            let (dir_part, file_pref) = split_dir_and_file_prefix(token);
            let disk = PathBuf::from(if dir_part.is_empty() { "/" } else { dir_part });
            (disk, dir_part.to_string(), file_pref)
        } else if let Some(after_dot) = token.strip_prefix("./") {
            let Some(cwd_dir) = cwd else {
                return Vec::new();
            };
            let (dir_rel, file_pref) = split_dir_and_file_prefix(after_dot);
            let disk = if dir_rel.is_empty() {
                cwd_dir.to_path_buf()
            } else {
                cwd_dir.join(dir_rel)
            };
            (disk, format!("./{dir_rel}"), file_pref)
        } else {
            let Some(cwd_dir) = cwd else {
                return Vec::new();
            };
            let (dir_rel, file_pref) = split_dir_and_file_prefix(token);
            let disk = if dir_rel.is_empty() {
                cwd_dir.to_path_buf()
            } else {
                cwd_dir.join(dir_rel)
            };
            (disk, dir_rel.to_string(), file_pref)
        };

    let raw_entries = read_dir_cached(&disk_dir);
    let show_hidden = file_prefix.starts_with('.');

    let mut ranked: Vec<(u8, u8, String, String, FsPathEntry)> = Vec::new();

    if token == "." {
        ranked.push((
            0,
            0,
            "./".to_string(),
            "./".to_string(),
            FsPathEntry {
                full_text: "./".to_string(),
                insert_suffix: "/".to_string(),
                is_dir: true,
            },
        ));
    } else if token == ".." {
        ranked.push((
            0,
            0,
            "../".to_string(),
            "../".to_string(),
            FsPathEntry {
                full_text: "../".to_string(),
                insert_suffix: "/".to_string(),
                is_dir: true,
            },
        ));
    }

    for entry in raw_entries.iter() {
        if entry.name.starts_with('.') && !show_hidden {
            continue;
        }
        let (case_tier, suffix_opt) = if file_prefix.is_empty() {
            (0u8, Some(entry.name.as_str()))
        } else if let Some(rem) = entry.name.strip_prefix(file_prefix) {
            (0u8, Some(rem))
        } else if let Some(rem) = strip_prefix_ci(&entry.name, file_prefix) {
            (1u8, Some(rem))
        } else {
            (2u8, None)
        };

        let Some(rem) = suffix_opt else {
            continue;
        };
        let mut full_text = String::with_capacity(display_dir.len() + entry.name.len() + 1);
        full_text.push_str(&display_dir);
        full_text.push_str(&entry.name);
        if entry.is_dir {
            full_text.push('/');
        }
        let mut insert_suffix = String::with_capacity(rem.len() + 1);
        insert_suffix.push_str(rem);
        if entry.is_dir {
            insert_suffix.push('/');
        }
        if insert_suffix.is_empty() {
            continue;
        }
        let dir_tier = u8::from(!entry.is_dir);
        let lower_name = entry.name.to_ascii_lowercase();
        ranked.push((
            case_tier,
            dir_tier,
            lower_name,
            entry.name.clone(),
            FsPathEntry {
                full_text,
                insert_suffix,
                is_dir: entry.is_dir,
            },
        ));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    ranked.truncate(max_results);
    ranked.into_iter().map(|(_, _, _, _, e)| e).collect()
}

pub struct ShellPathProvider;

impl ShellPathProvider {
    fn complete_command_tokens(
        prefix: &str,
        path_env: Option<&OsStr>,
        matches: &mut Vec<Suggestion>,
    ) {
        let has_bang = prefix.starts_with('!');
        let cmd_prefix = prefix.strip_prefix('!').unwrap_or(prefix);
        let executables = scan_path_executables(path_env);

        for exec in executables.iter() {
            if let Some(rem) = exec.name.strip_prefix(cmd_prefix) {
                if rem.is_empty() {
                    continue;
                }
                let full_text = if has_bang {
                    format!("!{}", exec.name)
                } else {
                    exec.name.clone()
                };
                push_unique(
                    matches,
                    Suggestion {
                        full_text,
                        insert_suffix: rem.to_string(),
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }

        if !cmd_prefix.is_empty() {
            for exec in executables.iter() {
                if let Some(rem) = strip_prefix_ci(&exec.name, cmd_prefix) {
                    let full_text = if has_bang {
                        format!("!{}", exec.name)
                    } else {
                        exec.name.clone()
                    };
                    push_unique(
                        matches,
                        Suggestion {
                            full_text,
                            insert_suffix: rem.to_string(),
                            tier: SuggestionTier::SlashOrWorkspace,
                            is_full_line: false,
                        },
                    );
                    if matches.len() >= MAX_MATCHES {
                        return;
                    }
                }
            }
        }
    }

    pub fn popup_candidates(
        input: &str,
        cursor: usize,
        cwd: Option<&Path>,
        home: Option<&Path>,
        path_env: Option<&OsStr>,
        recent_prompts: &[String],
    ) -> Vec<PopupCandidate> {
        let Some(tok) = extract_active_token(input, cursor) else {
            return Vec::new();
        };
        if tok.prefix.is_empty() || !is_shell_command_line(tok.before_cursor) {
            return Vec::new();
        }

        if tok.is_first_token {
            let has_bang = tok.prefix.starts_with('!');
            let cmd_prefix = tok.prefix.strip_prefix('!').unwrap_or(tok.prefix);
            let executables = scan_path_executables(path_env);
            let mut out: Vec<PopupCandidate> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();

            for prompt in recent_prompts {
                let trimmed = prompt.trim();
                if !trimmed.starts_with('!') || trimmed.contains('\n') || trimmed.contains('\r') {
                    continue;
                }
                let matches_prefix = if cmd_prefix.is_empty() {
                    true
                } else {
                    trimmed
                        .strip_prefix('!')
                        .is_some_and(|rest| rest.starts_with(cmd_prefix))
                };
                if matches_prefix && seen.insert(trimmed.to_string()) {
                    out.push(PopupCandidate {
                        command: trimmed.to_string(),
                        arg_hint: "shell",
                        description: "recent".to_string(),
                    });
                    if out.len() >= MAX_POPUP_CANDIDATES {
                        return out;
                    }
                }
            }

            let mut exact_builtins = Vec::new();
            let mut exact_cmds = Vec::new();
            let mut ci_cmds = Vec::new();

            for exec in executables.iter() {
                if let Some(rem) = exec.name.strip_prefix(cmd_prefix) {
                    let _ = rem;
                    let cmd = if has_bang {
                        format!("!{}", exec.name)
                    } else {
                        exec.name.clone()
                    };
                    if exec.is_builtin {
                        exact_builtins.push((cmd, exec));
                    } else {
                        exact_cmds.push((cmd, exec));
                    }
                } else if !cmd_prefix.is_empty() && strip_prefix_ci(&exec.name, cmd_prefix).is_some()
                {
                    let cmd = if has_bang {
                        format!("!{}", exec.name)
                    } else {
                        exec.name.clone()
                    };
                    ci_cmds.push((cmd, exec));
                }
            }

            for (cmd, exec) in exact_builtins
                .into_iter()
                .chain(exact_cmds)
                .chain(ci_cmds)
            {
                if seen.insert(cmd.clone()) {
                    out.push(PopupCandidate {
                        command: cmd,
                        arg_hint: if exec.is_builtin { "shell" } else { "cmd" },
                        description: if exec.is_builtin {
                            "builtin".to_string()
                        } else {
                            exec.source_dir.clone().unwrap_or_default()
                        },
                    });
                    if out.len() >= MAX_POPUP_CANDIDATES {
                        break;
                    }
                }
            }
            out
        } else {
            complete_fs_path(tok.prefix, cwd, home, MAX_POPUP_CANDIDATES)
                .into_iter()
                .map(|entry| PopupCandidate {
                    command: entry.full_text,
                    arg_hint: if entry.is_dir { "dir" } else { "file" },
                    description: String::new(),
                })
                .collect()
        }
    }
}

impl CompletionProvider for ShellPathProvider {
    fn id(&self) -> &'static str {
        "shell_path"
    }

    fn supports(&self, mode: CompletionMode) -> bool {
        matches!(mode, CompletionMode::Shell | CompletionMode::LlmPlusShell)
    }

    fn complete(&self, req: &CompletionRequest<'_>, matches: &mut Vec<Suggestion>) {
        if matches.len() >= MAX_MATCHES {
            return;
        }
        let is_shell = req.mode == CompletionMode::Shell || is_shell_command_line(req.before_cursor);
        if !is_shell || req.prefix.is_empty() {
            return;
        }

        if req.is_first_token {
            Self::complete_command_tokens(req.prefix, req.path_env, matches);
        } else {
            let fs_entries =
                complete_fs_path(req.prefix, req.cwd, req.home, MAX_MATCHES - matches.len());
            for entry in fs_entries {
                push_unique(
                    matches,
                    Suggestion {
                        full_text: entry.full_text,
                        insert_suffix: entry.insert_suffix,
                        tier: SuggestionTier::SlashOrWorkspace,
                        is_full_line: false,
                    },
                );
                if matches.len() >= MAX_MATCHES {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_with_home_handles_bare_subpath_missing_home_and_non_tilde() {
        let home = Path::new("/home/alice");
        assert_eq!(expand_tilde_with_home("~", Some(home)), Some(home.to_path_buf()));
        assert_eq!(
            expand_tilde_with_home("~/", Some(home)),
            Some(home.to_path_buf())
        );
        assert_eq!(
            expand_tilde_with_home("~/projects/grein", Some(home)),
            Some(PathBuf::from("/home/alice/projects/grein"))
        );
        assert_eq!(expand_tilde_with_home("~", None), None);
        assert_eq!(expand_tilde_with_home("~/docs", None), None);
        assert_eq!(
            expand_tilde_with_home("/tmp/image.png", None),
            Some(PathBuf::from("/tmp/image.png"))
        );
    }

    #[test]
    fn new_lru_cache_evicts_least_recently_used_entry() {
        let mut cache = new_lru_cache::<&str, usize>(2);
        cache.put("a", 1);
        cache.put("b", 2);
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.put("c", 3);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
    }
}
