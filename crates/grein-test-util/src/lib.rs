use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use tempfile::TempDir;

#[derive(Debug)]
pub enum TestUtilError {
    Io {
        context: String,
        source: std::io::Error,
    },
    TomlSerialize {
        path: PathBuf,
        source: toml::ser::Error,
    },
    JsonSerialize {
        path: PathBuf,
        source: serde_json::Error,
    },
    CommandFailed {
        program: String,
        args: Vec<String>,
        status: Option<i32>,
        stderr: String,
    },
    InvalidRelativePath(PathBuf),
}

impl fmt::Display for TestUtilError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::TomlSerialize { path, source } => {
                write!(
                    f,
                    "failed to serialize TOML for '{}': {source}",
                    path.display()
                )
            }
            Self::JsonSerialize { path, source } => {
                write!(
                    f,
                    "failed to serialize JSON for '{}': {source}",
                    path.display()
                )
            }
            Self::CommandFailed {
                program,
                args,
                status,
                stderr,
            } => {
                let code = status
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string());
                if stderr.is_empty() {
                    write!(
                        f,
                        "command `{program} {}` failed (exit {code})",
                        args.join(" ")
                    )
                } else {
                    write!(
                        f,
                        "command `{program} {}` failed (exit {code}): {stderr}",
                        args.join(" ")
                    )
                }
            }
            Self::InvalidRelativePath(path) => {
                write!(
                    f,
                    "expected a non-empty relative path without parent traversal, got '{}'",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for TestUtilError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::TomlSerialize { source, .. } => Some(source),
            Self::JsonSerialize { source, .. } => Some(source),
            Self::CommandFailed { .. } | Self::InvalidRelativePath(_) => None,
        }
    }
}

fn validate_relative_path(rel: &Path) -> Result<(), TestUtilError> {
    if rel.as_os_str().is_empty() {
        return Err(TestUtilError::InvalidRelativePath(rel.to_path_buf()));
    }
    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TestUtilError::InvalidRelativePath(rel.to_path_buf()));
            }
        }
    }
    if !has_normal {
        return Err(TestUtilError::InvalidRelativePath(rel.to_path_buf()));
    }
    Ok(())
}

#[derive(Debug)]
pub struct TempWorkspace {
    dir: TempDir,
}

impl TempWorkspace {
    pub fn new() -> Result<Self, TestUtilError> {
        let dir = tempfile::tempdir().map_err(|source| TestUtilError::Io {
            context: "failed to create temp workspace".to_string(),
            source,
        })?;
        Ok(Self { dir })
    }

    pub fn with_prefix(prefix: &str) -> Result<Self, TestUtilError> {
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir()
            .map_err(|source| TestUtilError::Io {
                context: format!("failed to create temp workspace with prefix '{prefix}'"),
                source,
            })?;
        Ok(Self { dir })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    #[must_use]
    pub fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.dir.path().join(rel)
    }

    pub fn canonical_path(&self) -> Result<PathBuf, TestUtilError> {
        std::fs::canonicalize(self.path()).map_err(|source| TestUtilError::Io {
            context: format!("failed to canonicalize '{}'", self.path().display()),
            source,
        })
    }

    pub fn create_dir_all(&self, rel: impl AsRef<Path>) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        validate_relative_path(rel)?;
        let full = self.dir.path().join(rel);
        std::fs::create_dir_all(&full).map_err(|source| TestUtilError::Io {
            context: format!("failed to create directory '{}'", full.display()),
            source,
        })?;
        Ok(full)
    }

    pub fn write_file(
        &self,
        rel: impl AsRef<Path>,
        content: impl AsRef<[u8]>,
    ) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        validate_relative_path(rel)?;
        let full = self.dir.path().join(rel);
        if let Some(parent) = full.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| TestUtilError::Io {
                    context: format!("failed to create parent directory '{}'", parent.display()),
                    source,
                })?;
            }
        }
        std::fs::write(&full, content).map_err(|source| TestUtilError::Io {
            context: format!("failed to write file '{}'", full.display()),
            source,
        })?;
        Ok(full)
    }

    pub fn write_toml<T: Serialize>(
        &self,
        rel: impl AsRef<Path>,
        value: &T,
    ) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        let serialized = toml::to_string(value).map_err(|source| TestUtilError::TomlSerialize {
            path: rel.to_path_buf(),
            source,
        })?;
        self.write_file(rel, serialized)
    }

    pub fn write_json<T: Serialize>(
        &self,
        rel: impl AsRef<Path>,
        value: &T,
    ) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        let serialized =
            serde_json::to_string_pretty(value).map_err(|source| TestUtilError::JsonSerialize {
                path: rel.to_path_buf(),
                source,
            })?;
        self.write_file(rel, serialized)
    }

    pub fn write_executable_script(
        &self,
        rel: impl AsRef<Path>,
        content: &str,
    ) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        validate_relative_path(rel)?;
        let full = self.dir.path().join(rel);
        if let Some(parent) = full.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| TestUtilError::Io {
                    context: format!("failed to create parent directory '{}'", parent.display()),
                    source,
                })?;
            }
        }

        #[cfg(unix)]
        {
            use std::io::Write;
            use std::process::Stdio;

            // Write out-of-process so the test process never holds a writable fd across a
            // concurrent fork/exec on another test thread (preventing ETXTBSY flakes on Linux).
            let mut child = Command::new("/bin/sh")
                .args(["-c", "cat > \"$1\" && chmod -- 0755 \"$1\"", "sh"])
                .arg(&full)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|source| TestUtilError::Io {
                    context: format!("failed to spawn /bin/sh to write '{}'", full.display()),
                    source,
                })?;

            let write_result = match child.stdin.take() {
                Some(mut stdin) => {
                    stdin
                        .write_all(content.as_bytes())
                        .map_err(|source| TestUtilError::Io {
                            context: format!(
                                "failed to stream script body for '{}'",
                                full.display()
                            ),
                            source,
                        })
                }
                None => Err(TestUtilError::Io {
                    context: format!("missing piped stdin for '{}'", full.display()),
                    source: std::io::Error::other("child stdin pipe unavailable"),
                }),
            };
            if let Err(err) = write_result {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }

            let output = child
                .wait_with_output()
                .map_err(|source| TestUtilError::Io {
                    context: format!("failed waiting for /bin/sh writing '{}'", full.display()),
                    source,
                })?;
            if !output.status.success() {
                return Err(TestUtilError::CommandFailed {
                    program: "/bin/sh".to_string(),
                    args: vec![full.to_string_lossy().into_owned()],
                    status: output.status.code(),
                    stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
                });
            }
        }

        #[cfg(not(unix))]
        {
            std::fs::write(&full, content).map_err(|source| TestUtilError::Io {
                context: format!("failed to write script '{}'", full.display()),
                source,
            })?;
        }

        Ok(full)
    }
}

#[derive(Debug)]
pub struct TestGitRepo {
    workspace: TempWorkspace,
}

impl TestGitRepo {
    pub fn init() -> Result<Self, TestUtilError> {
        let repo = Self::init_empty()?;
        repo.commit_file("README.md", "initial\n", "Initial commit")?;
        Ok(repo)
    }

    pub fn init_empty() -> Result<Self, TestUtilError> {
        let workspace = TempWorkspace::with_prefix("grein-test-git-")?;
        let repo = Self { workspace };
        repo.run_git(&["init"])?;
        repo.run_git(&["config", "user.name", "Grein Test"])?;
        repo.run_git(&["config", "user.email", "test@grein.dev"])?;
        Ok(repo)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        self.workspace.path()
    }

    pub fn canonical_path(&self) -> Result<PathBuf, TestUtilError> {
        self.workspace.canonical_path()
    }

    pub fn write_file(
        &self,
        rel: impl AsRef<Path>,
        content: impl AsRef<[u8]>,
    ) -> Result<PathBuf, TestUtilError> {
        self.workspace.write_file(rel, content)
    }

    pub fn commit_file(
        &self,
        rel: impl AsRef<Path>,
        content: impl AsRef<[u8]>,
        message: &str,
    ) -> Result<PathBuf, TestUtilError> {
        let rel = rel.as_ref();
        let written = self.workspace.write_file(rel, content)?;
        let rel_str = rel.to_string_lossy().into_owned();
        self.run_git(&["add", "--", &rel_str])?;
        self.run_git(&["commit", "-m", message])?;
        Ok(written)
    }

    pub fn run_git(&self, args: &[&str]) -> Result<String, TestUtilError> {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(self.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR");
        #[cfg(unix)]
        {
            cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null");
        }
        let output = cmd.output().map_err(|source| TestUtilError::Io {
            context: format!("failed to run `git {}`", args.join(" ")),
            source,
        })?;
        if !output.status.success() {
            return Err(TestUtilError::CommandFailed {
                program: "git".to_string(),
                args: args.iter().map(|s| (*s).to_string()).collect(),
                status: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use serde::Serialize;

    use super::*;

    #[derive(Serialize)]
    struct SampleConfig {
        name: &'static str,
        retries: u8,
    }

    mod temp_workspace_behavior {
        use super::*;

        #[test]
        fn writes_nested_file_creating_parent_directories() {
            let ws = TempWorkspace::with_prefix("grein-util-file-").expect("create workspace");

            let text_path = ws
                .write_file("nested/dir/hello.txt", "world")
                .expect("write file");

            assert_eq!(std::fs::read_to_string(&text_path).expect("read"), "world");
        }

        #[test]
        fn writes_serialized_toml_file() {
            let ws = TempWorkspace::new().expect("create workspace");
            let cfg = SampleConfig {
                name: "alpha",
                retries: 3,
            };

            let toml_path = ws.write_toml("cfg/app.toml", &cfg).expect("write toml");

            let toml_val: toml::Value =
                toml::from_str(&std::fs::read_to_string(&toml_path).expect("read toml"))
                    .expect("parse toml");
            assert_eq!(toml_val["name"].as_str(), Some("alpha"));
            assert_eq!(toml_val["retries"].as_integer(), Some(3));
        }

        #[test]
        fn writes_serialized_json_file() {
            let ws = TempWorkspace::new().expect("create workspace");
            let cfg = SampleConfig {
                name: "alpha",
                retries: 3,
            };

            let json_path = ws.write_json("cfg/app.json", &cfg).expect("write json");

            let json_val: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&json_path).expect("read json"))
                    .expect("parse json");
            assert_eq!(json_val["name"], "alpha");
            assert_eq!(json_val["retries"], 3);
        }

        #[test]
        fn removes_workspace_directory_on_drop() {
            let ws = TempWorkspace::with_prefix("grein-util-drop-").expect("create workspace");
            let root_path = ws.path().to_path_buf();
            assert!(root_path.is_dir());

            drop(ws);

            assert!(
                !root_path.exists(),
                "temp workspace must be removed on drop"
            );
        }

        #[test]
        fn write_file_rejects_invalid_relative_paths() {
            let ws = TempWorkspace::new().expect("create workspace");

            for bad in ["", ".", "../escape.txt", "sub/../../escape.txt", "/abs.txt"] {
                let err = ws
                    .write_file(bad, "x")
                    .expect_err("invalid relative path must be rejected");
                assert!(
                    matches!(err, TestUtilError::InvalidRelativePath(_)),
                    "unexpected error for {bad:?}: {err:?}"
                );
            }
        }

        #[test]
        fn create_dir_all_rejects_invalid_relative_paths() {
            let ws = TempWorkspace::new().expect("create workspace");

            for bad in ["", ".", "../escape", "sub/../../escape", "/abs"] {
                let err = ws
                    .create_dir_all(bad)
                    .expect_err("invalid relative dir path must be rejected");
                assert!(
                    matches!(err, TestUtilError::InvalidRelativePath(_)),
                    "unexpected error for {bad:?}: {err:?}"
                );
            }
        }

        #[test]
        fn write_executable_script_rejects_invalid_relative_paths() {
            let ws = TempWorkspace::new().expect("create workspace");

            for bad in ["", ".", "../escape.sh", "bin/../../escape.sh", "/abs.sh"] {
                let err = ws
                    .write_executable_script(bad, "#!/bin/sh\nexit 0\n")
                    .expect_err("invalid relative script path must be rejected");
                assert!(
                    matches!(err, TestUtilError::InvalidRelativePath(_)),
                    "unexpected error for {bad:?}: {err:?}"
                );
            }
        }

        #[cfg(unix)]
        #[test]
        fn writes_executable_script_with_0755_mode_and_runs_it() {
            use std::os::unix::fs::PermissionsExt;

            let ws = TempWorkspace::new().expect("create workspace");

            let script = ws
                .write_executable_script("bin/echo_arg.sh", "#!/bin/sh\nprintf 'val=%s' \"$1\"\n")
                .expect("write script");

            let mode = std::fs::metadata(&script)
                .expect("stat script")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755);

            let output = Command::new(&script)
                .arg("ok")
                .output()
                .expect("execute script");
            assert!(output.status.success());
            assert_eq!(output.stdout, b"val=ok");
        }
    }

    mod test_git_repo_behavior {
        use super::*;

        #[test]
        fn init_creates_initial_commit_with_isolated_test_identity() {
            let repo = TestGitRepo::init().expect("init git repo");

            assert!(repo.path().join(".git").exists());
            assert!(repo.path().join("README.md").is_file());
            let author = repo
                .run_git(&["log", "--format=%an <%ae>", "-n", "1"])
                .expect("git author");
            assert_eq!(author.trim(), "Grein Test <test@grein.dev>");
        }

        #[test]
        fn commit_file_records_nested_file_in_history() {
            let repo = TestGitRepo::init().expect("init git repo");

            let added = repo
                .commit_file("src/main.rs", "fn main() {}\n", "Add main.rs")
                .expect("commit file");

            assert!(added.is_file());
            let log = repo
                .run_git(&["log", "--format=%s", "-n", "2"])
                .expect("git log");
            let subjects: Vec<&str> = log.lines().collect();
            assert_eq!(subjects, vec!["Add main.rs", "Initial commit"]);
        }

        #[test]
        fn removes_git_repo_directory_on_drop() {
            let repo = TestGitRepo::init().expect("init git repo");
            let root_path = repo.path().to_path_buf();
            assert!(root_path.is_dir());

            drop(repo);

            assert!(
                !root_path.exists(),
                "git repo temp dir must be removed on drop"
            );
        }

        #[test]
        fn init_empty_has_no_unwanted_files() {
            let repo = TestGitRepo::init_empty().expect("init empty git repo");

            assert!(repo.path().join(".git").exists());
            assert!(!repo.path().join("README.md").exists());
        }
    }
}
