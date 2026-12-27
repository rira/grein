use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::terminal::port::{ConfigFsPort, OsFamily, TempConfigPath, TerminalSetupError};

#[derive(Debug, Clone, Default)]
pub struct RealConfigFs;

impl RealConfigFs {
    pub fn new() -> Self {
        Self
    }
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn map_io_err(path: &Path, err: io::Error) -> TerminalSetupError {
    TerminalSetupError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    }
}

fn resolve_atomic_write_target(path: &Path) -> Result<PathBuf, TerminalSetupError> {
    const MAX_SYMLINK_HOPS: usize = 40;
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target =
                    std::fs::read_link(&current).map_err(|err| map_io_err(&current, err))?;
                current = if target.is_absolute() {
                    target
                } else {
                    current
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .join(target)
                };
            }
            Ok(_) => return Ok(current),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(err) => return Err(map_io_err(&current, err)),
        }
    }
    Err(TerminalSetupError::Io {
        path: path.to_path_buf(),
        message: "too many levels of symbolic links".to_string(),
    })
}

pub(crate) fn pgrep_args_for_process<'a>(name: &'a str, uid: &'a str) -> [&'a str; 4] {
    ["-u", uid, "-x", name]
}

impl ConfigFsPort for RealConfigFs {
    fn home_dir(&self) -> Option<PathBuf> {
        non_empty_env_path("HOME")
    }

    fn xdg_config_home(&self) -> Option<PathBuf> {
        non_empty_env_path("XDG_CONFIG_HOME")
    }

    fn os_family(&self) -> OsFamily {
        if cfg!(target_os = "macos") {
            OsFamily::MacOs
        } else if cfg!(target_os = "linux") {
            OsFamily::Linux
        } else {
            OsFamily::Other
        }
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_to_string(&self, path: &Path) -> Result<Option<String>, TerminalSetupError> {
        match std::fs::read_to_string(path) {
            Ok(content) => Ok(Some(content)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(map_io_err(path, err)),
        }
    }

    fn read_bytes(&self, path: &Path) -> Result<Option<Vec<u8>>, TerminalSetupError> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(map_io_err(path, err)),
        }
    }

    fn write_atomic(&self, path: &Path, content: &str) -> Result<(), TerminalSetupError> {
        self.write_bytes_atomic(path, content.as_bytes())
    }

    fn write_bytes_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), TerminalSetupError> {
        let target_path = resolve_atomic_write_target(path)?;
        let existing_permissions = match std::fs::metadata(&target_path) {
            Ok(meta) => Some(meta.permissions()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(map_io_err(&target_path, err)),
        };

        let parent = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|err| map_io_err(parent, err))?;

        let file_name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config");
        let mut tmp = tempfile::Builder::new()
            .prefix(&format!(".{file_name}.grein-tmp-"))
            .tempfile_in(parent)
            .map_err(|err| map_io_err(parent, err))?;

        tmp.write_all(bytes)
            .and_then(|_| tmp.flush())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|err| map_io_err(tmp.path(), err))?;
        if let Some(perms) = existing_permissions {
            tmp.as_file()
                .set_permissions(perms)
                .map_err(|err| map_io_err(tmp.path(), err))?;
        }
        tmp.persist(&target_path)
            .map_err(|err| map_io_err(&target_path, err.error))?;
        Ok(())
    }

    fn copy_file(&self, from: &Path, to: &Path) -> Result<(), TerminalSetupError> {
        let bytes = self
            .read_bytes(from)?
            .ok_or_else(|| TerminalSetupError::Io {
                path: from.to_path_buf(),
                message: "source file not found".to_string(),
            })?;
        self.write_bytes_atomic(to, &bytes)
    }

    fn remove_file(&self, path: &Path) -> Result<(), TerminalSetupError> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(map_io_err(path, err)),
        }
    }

    fn is_process_running(&self, name: &str) -> bool {
        #[cfg(unix)]
        {
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            let uid = unsafe { libc::geteuid() }.to_string();
            let args = pgrep_args_for_process(name, &uid);
            Command::new("pgrep")
                .args(args)
                .output()
                .is_ok_and(|out| out.status.success())
        }
        #[cfg(not(unix))]
        {
            let _ = name;
            false
        }
    }

    fn create_temp_path(
        &self,
        label: &str,
        filename: &str,
    ) -> Result<TempConfigPath, TerminalSetupError> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("grein-{label}-"))
            .tempdir()
            .map_err(|err| map_io_err(&std::env::temp_dir(), err))?;
        Ok(TempConfigPath::from_temp_dir(dir, filename))
    }

    fn run_command(&self, program: &str, args: &[&str]) -> Result<String, TerminalSetupError> {
        let output = Command::new(program).args(args).output().map_err(|err| {
            TerminalSetupError::CommandFailed {
                program: program.to_string(),
                message: err.to_string(),
            }
        })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let message = if stderr.is_empty() {
                format!("exited with status {}", output.status)
            } else {
                stderr
            };
            Err(TerminalSetupError::CommandFailed {
                program: program.to_string(),
                message,
            })
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    #[test]
    fn write_bytes_atomic_preserves_existing_permissions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("config.toml");
        std::fs::write(&target, b"old\n").expect("seed");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640))
            .expect("chmod 0640");

        let fs = RealConfigFs::new();
        fs.write_bytes_atomic(&target, b"new\n")
            .expect("atomic write");

        assert_eq!(std::fs::read(&target).expect("read"), b"new\n");
        let mode = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn write_bytes_atomic_preserves_symlink_and_target_permissions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dotfiles = dir.path().join("dotfiles");
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&dotfiles).expect("dotfiles dir");
        std::fs::create_dir_all(&config_dir).expect("config dir");

        let real_target = dotfiles.join("kitty.conf");
        std::fs::write(&real_target, b"font_size 12\n").expect("seed target");
        std::fs::set_permissions(&real_target, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644");

        let link_path = config_dir.join("kitty.conf");
        symlink("../dotfiles/kitty.conf", &link_path).expect("create relative symlink");

        let fs = RealConfigFs::new();
        fs.write_bytes_atomic(&link_path, b"font_size 12\ninclude grein.conf\n")
            .expect("atomic write via symlink");

        assert!(
            std::fs::symlink_metadata(&link_path)
                .expect("link meta")
                .file_type()
                .is_symlink(),
            "symlink must remain a symlink"
        );
        assert_eq!(
            std::fs::read(&real_target).expect("read target"),
            b"font_size 12\ninclude grein.conf\n"
        );
        let mode = std::fs::metadata(&real_target)
            .expect("target meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644);
    }

    #[test]
    fn write_bytes_atomic_handles_dangling_symlink_and_rejects_loop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_target = dir.path().join("nested/target.conf");
        let dangling_link = dir.path().join("dangling.conf");
        symlink(&missing_target, &dangling_link).expect("create dangling symlink");

        let fs = RealConfigFs::new();
        fs.write_bytes_atomic(&dangling_link, b"hello\n")
            .expect("write through dangling symlink");

        assert!(std::fs::symlink_metadata(&dangling_link)
            .expect("link meta")
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read(&missing_target).expect("read created target"),
            b"hello\n"
        );

        let loop_a = dir.path().join("loop_a");
        let loop_b = dir.path().join("loop_b");
        symlink(&loop_b, &loop_a).expect("loop a");
        symlink(&loop_a, &loop_b).expect("loop b");
        let err = fs
            .write_bytes_atomic(&loop_a, b"fail")
            .expect_err("symlink loop must error");
        assert!(matches!(err, TerminalSetupError::Io { .. }));
    }

    #[test]
    fn pgrep_args_use_effective_uid_ignoring_user_env() {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let expected_uid = unsafe { libc::geteuid() }.to_string();
        let args = pgrep_args_for_process("Terminal", &expected_uid);
        assert_eq!(
            args.as_slice(),
            &["-u", expected_uid.as_str(), "-x", "Terminal"]
        );
    }
}
