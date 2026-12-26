use std::sync::Arc;

use crate::app::{NoopPreferencesPort, TuiServices};
use crate::clipboard::{ChainedClipboardDriver, ClipboardPort};
use crate::pager::{DefaultPagerRunner, PagerRunner};
use crate::terminal::TerminalEnv;

impl TuiServices {
    pub fn new(clipboard: Arc<dyn ClipboardPort>, pager: Arc<dyn PagerRunner>) -> Self {
        Self::from_parts(
            clipboard,
            pager,
            crate::link_opener::providers::default_link_opener(),
            Arc::new(NoopPreferencesPort),
            crate::terminal::providers::default_adapter(&TerminalEnv::from_env()),
        )
    }
}

impl Default for TuiServices {
    fn default() -> Self {
        Self::from_parts(
            Arc::new(ChainedClipboardDriver::default()),
            Arc::new(DefaultPagerRunner::new()),
            crate::link_opener::providers::default_link_opener(),
            Arc::new(NoopPreferencesPort),
            crate::terminal::providers::default_adapter(&TerminalEnv::from_env()),
        )
    }
}
