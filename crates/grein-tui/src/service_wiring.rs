use std::sync::Arc;

use crate::app::{NoopPreferencesPort, TuiServices};
use crate::clipboard::{ChainedClipboardDriver, ClipboardPort};
use crate::pager::{DefaultPagerRunner, PagerRunner};
use crate::terminal::TerminalEnv;

impl TuiServices {
    pub fn new(clipboard: Arc<dyn ClipboardPort>, pager: Arc<dyn PagerRunner>) -> Self {
        Self {
            clipboard,
            pager,
            link_opener: crate::link_opener::providers::default_link_opener(),
            preferences: Arc::new(NoopPreferencesPort),
            terminal: crate::terminal::providers::default_adapter(&TerminalEnv::from_env()),
            sandbox_mode: false,
            attached_to_daemon: false,
            server_version_mismatch: None,
            preference_repo: None,
            has_custom_preferences: false,
        }
    }
}

impl Default for TuiServices {
    fn default() -> Self {
        Self {
            clipboard: Arc::new(ChainedClipboardDriver::default()),
            pager: Arc::new(DefaultPagerRunner::new()),
            link_opener: crate::link_opener::providers::default_link_opener(),
            preferences: Arc::new(NoopPreferencesPort),
            terminal: crate::terminal::providers::default_adapter(&TerminalEnv::from_env()),
            sandbox_mode: false,
            attached_to_daemon: false,
            server_version_mismatch: None,
            preference_repo: None,
            has_custom_preferences: false,
        }
    }
}
