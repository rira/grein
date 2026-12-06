use rusqlite::{params, OptionalExtension, TransactionBehavior};

use crate::error::{CoreError, Result};
use crate::paths::non_empty_trimmed;
use crate::profiles::{
    validate_profile_name, ProfileConfig, ProfileSummary, DEFAULT_PROFILE_NAME,
};

use super::helpers::upsert_preference;
use super::store::{UserPrefsStore, UI_NAMESPACE};

pub(super) const DEFAULT_PROFILE_KEY: &str = "default_profile";

impl UserPrefsStore {
    pub fn list_profiles(&self) -> Result<Vec<ProfileConfig>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT name, config_json FROM profiles ORDER BY name ASC")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;

        let mut custom_profiles = Vec::new();
        let mut default_override = None;
        for row in rows {
            let (name, json) = row?;
            let cfg: ProfileConfig = match serde_json::from_str(&json) {
                Ok(cfg) => cfg,
                Err(err) => {
                    if name == DEFAULT_PROFILE_NAME {
                        return Err(err.into());
                    }
                    tracing::warn!(
                        profile = %name,
                        error = %err,
                        "skipping corrupted non-default profile row"
                    );
                    continue;
                }
            };
            if cfg.name == DEFAULT_PROFILE_NAME {
                default_override = Some(cfg);
            } else {
                custom_profiles.push(cfg);
            }
        }

        let mut result = Vec::with_capacity(1 + custom_profiles.len());
        result.push(default_override.unwrap_or_else(ProfileConfig::builtin_default));
        result.extend(custom_profiles);
        Ok(result)
    }

    pub fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>> {
        let default_name = self.default_profile()?;
        let profiles = self.list_profiles()?;
        Ok(profiles
            .into_iter()
            .map(|p| {
                let is_default = p.name == default_name;
                p.summary(is_default)
            })
            .collect())
    }

    pub fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>> {
        let normalized = validate_profile_name(name)?;
        let conn = self.lock()?;
        let raw_json: Option<String> = conn
            .query_row(
                "SELECT config_json FROM profiles WHERE name = ?1",
                params![normalized],
                |row| row.get(0),
            )
            .optional()?;
        match raw_json {
            Some(json) => Ok(Some(serde_json::from_str(&json)?)),
            None if normalized == DEFAULT_PROFILE_NAME => Ok(Some(ProfileConfig::builtin_default())),
            None => Ok(None),
        }
    }

    pub fn upsert_profile(&self, profile: &ProfileConfig) -> Result<()> {
        let mut normalized = profile.clone();
        normalized.normalize()?;
        let config_json = serde_json::to_string(&normalized)?;
        let updated_at = chrono::Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO profiles (name, config_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET
                config_json = excluded.config_json,
                updated_at = excluded.updated_at",
            params![normalized.name, config_json, updated_at],
        )?;
        Ok(())
    }

    pub fn delete_profile(&self, name: &str) -> Result<bool> {
        let normalized = validate_profile_name(name)?;
        if normalized == DEFAULT_PROFILE_NAME {
            return Err(CoreError::SyncError(
                "cannot delete built-in 'default' profile".to_string(),
            ));
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let affected = tx.execute("DELETE FROM profiles WHERE name = ?1", params![normalized])?;
        if affected > 0 {
            let current_default: Option<String> = tx
                .query_row(
                    "SELECT value FROM preferences WHERE namespace = ?1 AND key = ?2",
                    params![UI_NAMESPACE, DEFAULT_PROFILE_KEY],
                    |row| row.get(0),
                )
                .optional()?;
            if current_default
                .as_deref()
                .map(str::trim)
                .is_some_and(|v| v.eq_ignore_ascii_case(&normalized))
            {
                tx.execute(
                    "DELETE FROM preferences WHERE namespace = ?1 AND key = ?2",
                    params![UI_NAMESPACE, DEFAULT_PROFILE_KEY],
                )?;
            }
        }
        tx.commit()?;
        Ok(affected > 0)
    }

    pub fn default_profile(&self) -> Result<String> {
        let raw = self.get(UI_NAMESPACE, DEFAULT_PROFILE_KEY)?;
        Ok(non_empty_trimmed(raw.as_deref())
            .and_then(|s| validate_profile_name(s).ok())
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string()))
    }

    pub fn set_default_profile(&self, name: &str) -> Result<()> {
        let normalized = validate_profile_name(name)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if normalized != DEFAULT_PROFILE_NAME {
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM profiles WHERE name = ?1",
                    params![normalized],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(CoreError::SyncError(format!(
                    "cannot set default profile to unknown profile '{normalized}'"
                )));
            }
        }
        upsert_preference(&tx, UI_NAMESPACE, DEFAULT_PROFILE_KEY, &normalized)?;
        tx.commit()?;
        Ok(())
    }
}
