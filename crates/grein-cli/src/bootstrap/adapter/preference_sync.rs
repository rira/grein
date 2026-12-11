use std::io;

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::GreinEngine;

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn save_theme_preference_impl(&self, theme: &str) -> io::Result<()> {
        self.prefs.clear_theme_prefs().map_err(to_io)?;
        self.prefs.set_theme(theme).map_err(to_io)?;
        Ok(())
    }

    pub(super) async fn save_theme_color_override_impl(
        &self,
        token: &str,
        value: Option<&str>,
    ) -> io::Result<()> {
        self.prefs
            .set_theme_color_override(token, value)
            .map_err(to_io)?;
        Ok(())
    }

    pub(super) async fn save_keybinding_preference_impl(
        &self,
        action: &str,
        binding: &str,
    ) -> io::Result<()> {
        self.prefs.set_keybinding(action, binding).map_err(to_io)?;
        Ok(())
    }

    pub(super) async fn remove_keybinding_preference_impl(&self, action: &str) -> io::Result<()> {
        let _ = self.prefs.remove_keybinding(action).map_err(to_io)?;
        Ok(())
    }

    pub(super) async fn save_ui_preference_impl(&self, key: &str, value: &str) -> io::Result<()> {
        self.prefs.set_ui_pref(key, value).map_err(to_io)?;
        if key.trim() == "tool_approval_policy" {
            match self.client.set_tool_approval_policy(value).await {
                Ok(()) => {}
                Err(err) if is_unsupported_engine_error(&err) => {}
                Err(err) => return Err(to_io(err)),
            }
        }
        Ok(())
    }
}
