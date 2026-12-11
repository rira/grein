use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceEnvironment {
    GitRepository,
    NonGitDirectory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEnvironmentStatus {
    pub git_repo_detected: bool,
    pub git_binary_present: bool,
    pub environment: WorkspaceEnvironment,
}

pub trait ExecutableLocator: Send + Sync {
    fn find_in_path(&self, binary_name: &str, path_env: Option<&OsStr>) -> Option<PathBuf>;
}

struct WhichExecutableLocator;

impl ExecutableLocator for WhichExecutableLocator {
    fn find_in_path(&self, binary_name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        which::which_in(binary_name, path_env, cwd).ok()
    }
}

#[derive(Debug, Clone)]
pub struct EnvironmentDetector {
    git_binary_available: bool,
}

impl Default for EnvironmentDetector {
    fn default() -> Self {
        Self::from_path_env(std::env::var_os("PATH").as_deref())
    }
}

impl EnvironmentDetector {
    pub fn new(git_binary_available: bool) -> Self {
        Self {
            git_binary_available,
        }
    }

    pub fn from_path_env(path_env: Option<&OsStr>) -> Self {
        Self::with_locator(&WhichExecutableLocator, path_env)
    }

    pub fn with_locator(locator: &dyn ExecutableLocator, path_env: Option<&OsStr>) -> Self {
        Self {
            git_binary_available: locator.find_in_path("git", path_env).is_some(),
        }
    }

    pub fn is_git_binary_available(&self) -> bool {
        self.git_binary_available
    }

    pub fn detect<P: AsRef<Path>>(&self, path: P) -> GitEnvironmentStatus {
        let path = path.as_ref();
        let resolved = if path.is_relative() {
            std::fs::canonicalize(path).unwrap_or_else(|_| {
                std::env::current_dir()
                    .map(|cwd| cwd.join(path))
                    .unwrap_or_else(|_| path.to_path_buf())
            })
        } else {
            path.to_path_buf()
        };
        let git_repo_detected = resolved.ancestors().any(|p| p.join(".git").exists());
        let git_binary_present = self.git_binary_available;

        let environment = if git_repo_detected && git_binary_present {
            WorkspaceEnvironment::GitRepository
        } else {
            WorkspaceEnvironment::NonGitDirectory
        };

        GitEnvironmentStatus {
            git_repo_detected,
            git_binary_present,
            environment,
        }
    }
}

pub fn detect_environment<P: AsRef<Path>>(path: P) -> GitEnvironmentStatus {
    EnvironmentDetector::default().detect(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use tempfile::TempDir;

    use super::{EnvironmentDetector, ExecutableLocator, WhichExecutableLocator};

    #[cfg(unix)]
    #[test]
    fn which_locator_requires_executable_permissions_with_custom_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let fake_git = bin_dir.join("git");
        fs::write(&fake_git, "#!/bin/sh\nexit 0\n").expect("write non-executable git");
        let mut perms = fs::metadata(&fake_git).expect("meta").permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&fake_git, perms).expect("chmod 0644");

        let path_env = bin_dir.as_os_str();
        assert!(WhichExecutableLocator
            .find_in_path("git", Some(path_env))
            .is_none());
        assert!(!EnvironmentDetector::from_path_env(Some(path_env)).is_git_binary_available());

        let mut exec_perms = fs::metadata(&fake_git).expect("meta").permissions();
        exec_perms.set_mode(0o755);
        fs::set_permissions(&fake_git, exec_perms).expect("chmod 0755");

        let found = WhichExecutableLocator
            .find_in_path("git", Some(path_env))
            .expect("executable git must be found");
        assert_eq!(found, fake_git);
        assert!(EnvironmentDetector::from_path_env(Some(path_env)).is_git_binary_available());
    }

    #[test]
    fn empty_or_missing_path_does_not_detect_git() {
        assert!(WhichExecutableLocator.find_in_path("git", None).is_none());
        assert!(!EnvironmentDetector::from_path_env(None).is_git_binary_available());
    }
}
