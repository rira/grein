use std::path::{Path, PathBuf};

mod acp;
mod acp_session;
mod acp_sessions;
mod hardening;
mod in_process_hardening;
mod in_process_hardening_extra;
mod pty;
mod rpc;
mod thread_merge;
mod threads;
mod turn_queue;
mod turn_queue_part2;

#[cfg(unix)]
pub(super) fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    crate::test_env::write_executable_script(&path, body);
    path
}
