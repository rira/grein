use std::io;

use grein_core::port::dto::{ProfileSummary, UserPreferencesSnapshot};
use grein_core::profiles::{ProfileConfig, DEFAULT_PROFILE_NAME};
use grein_tui::engine_port::HydratedThread;

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::GreinEngine;

impl<E: GreinEngine> EngineClientPort<E> {
    pub async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_root_with_profile_impl(title, cwd, profile_id)
            .await
    }

    pub async fn list_profiles(&self) -> io::Result<Vec<ProfileSummary>> {
        self.list_profiles_impl().await
    }

    pub async fn set_default_profile(&self, name: &str) -> io::Result<()> {
        self.set_default_profile_impl(name).await
    }

    pub(super) async fn create_root_with_profile_impl(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let effective_cwd = self.resolve_effective_cwd(cwd);
        let created = match self
            .client
            .create_root_with_profile(title, effective_cwd.as_deref(), profile_id)
            .await
        {
            Ok(created) => created,
            Err(err)
                if is_unsupported_engine_error(&err)
                    && profile_id.map(str::trim).is_none_or(str::is_empty) =>
            {
                match self
                    .client
                    .create_root_thread_in_cwd(title, effective_cwd.as_deref())
                    .await
                {
                    Ok(created) => created,
                    Err(e2) if is_unsupported_engine_error(&e2) => {
                        self.client.create_root_thread(title).await.map_err(to_io)?
                    }
                    Err(e2) => return Err(to_io(e2)),
                }
            }
            Err(err) => return Err(to_io(err)),
        };
        Ok(self.finish_created_root(created).await)
    }

    pub(super) async fn list_profiles_impl(&self) -> io::Result<Vec<ProfileSummary>> {
        let local_profiles = self.prefs.list_profile_summaries().map_err(to_io)?;
        let client_profiles = match self.client.list_profiles().await {
            Ok(list) => Some(list),
            Err(err) if is_unsupported_engine_error(&err) => None,
            Err(err) => return Err(to_io(err)),
        };

        let has_custom_local = local_profiles.len() > 1
            || local_profiles
                .first()
                .is_some_and(|p| p.name != DEFAULT_PROFILE_NAME || !p.is_default || p.mcp_count > 0);
        if has_custom_local {
            return Ok(local_profiles);
        }
        if let Some(list) = client_profiles.filter(|l| !l.is_empty()) {
            return Ok(list);
        }
        if local_profiles.is_empty() {
            Ok(vec![ProfileConfig::builtin_default().summary(true)])
        } else {
            Ok(local_profiles)
        }
    }

    pub(super) async fn set_default_profile_impl(&self, name: &str) -> io::Result<()> {
        let client_res = self.client.set_default_profile(name).await;
        match client_res {
            Ok(()) => {
                if self.prefs.get_profile(name).map_err(to_io)?.is_some()
                    || name.trim().eq_ignore_ascii_case(DEFAULT_PROFILE_NAME)
                {
                    let _ = self.prefs.set_default_profile(name);
                }
                Ok(())
            }
            Err(err) if is_unsupported_engine_error(&err) => {
                self.prefs.set_default_profile(name).map_err(to_io)
            }
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn load_preferences_impl(&self) -> io::Result<UserPreferencesSnapshot> {
        let profiles = self.list_profiles_impl().await?;
        let default_profile = profiles
            .iter()
            .find(|p| p.is_default)
            .map(|p| p.name.clone())
            .or_else(|| self.prefs.default_profile().ok());
        Ok(UserPreferencesSnapshot {
            theme: self.prefs.theme().map_err(to_io)?,
            theme_overrides: self.prefs.theme_prefs().map_err(to_io)?,
            keybindings: self.prefs.keybindings().map_err(to_io)?,
            ui: self.prefs.ui_prefs().map_err(to_io)?,
            tool_approval_policy: self.prefs.tool_approval_policy().map_err(to_io)?,
            default_profile,
            profiles,
        })
    }
}
