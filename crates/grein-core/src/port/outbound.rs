use std::collections::BTreeMap;
use std::path::Path;

use uuid::Uuid;

use crate::blackboard::BlackboardEntry;
use crate::dag::DagStorage;
use crate::error::{CoreError, Result};
use crate::model::{
    Anchor, AnchorId, ConversationNode, NodeId, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use crate::prefs::{
    ChromeVisibilityPrefs, ImportReport, SettingsFormat, SettingsPatch, SettingsSnapshot,
};
use crate::profiles::{ProfileConfig, ProfileSummary};

/// Outbound persistence port for session DAG nodes, threads, anchors, and blackboard state.
pub trait SessionRepository: DagStorage + Send + Sync {
    fn insert_anchor(&self, anchor_id: &Uuid, anchor: &Anchor) -> Result<()>;
    fn list_anchors(&self) -> Result<Vec<(AnchorId, Anchor)>>;
    fn link_node_anchor(&self, node_id: &Uuid, anchor_id: &Uuid) -> Result<()>;
    fn list_anchors_for_node(&self, node_id: &Uuid) -> Result<Vec<Anchor>>;

    fn list_root_nodes(&self) -> Result<Vec<ConversationNode>>;
    fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>>;

    fn insert_thread(&self, thread: &Thread) -> Result<()>;
    fn create_thread_with_kind(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
        kind: ThreadKind,
        cwd: Option<&str>,
    ) -> Result<ThreadId>;
    fn create_thread_with_parent(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: Option<&str>,
        parent_thread_id: Option<ThreadId>,
    ) -> Result<ThreadId>;
    fn create_thread_with_title(
        &self,
        parent_node_id: NodeId,
        anchor_id: AnchorId,
        title: &str,
    ) -> Result<ThreadId>;
    fn reparent_child_threads(
        &self,
        old_parent_id: &ThreadId,
        new_parent_id: Option<&ThreadId>,
    ) -> Result<usize>;
    fn update_thread_title(&self, thread_id: &ThreadId, title: &str) -> Result<()>;
    fn update_thread_acp_session_id(
        &self,
        thread_id: &ThreadId,
        session_id: Option<&str>,
    ) -> Result<()>;
    fn mark_thread_merged(&self, thread_id: &ThreadId, merged: bool) -> Result<()>;
    fn update_thread_cwd(&self, thread_id: &ThreadId, cwd: Option<&str>) -> Result<()>;
    fn update_thread_custom_name(
        &self,
        thread_id: &ThreadId,
        custom_name: Option<&str>,
    ) -> Result<()>;
    fn update_thread_agent_provider(
        &self,
        thread_id: &ThreadId,
        provider: Option<&str>,
    ) -> Result<()>;
    fn update_thread_profile_id(
        &self,
        _thread_id: &ThreadId,
        _profile_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn set_thread_workspace_root(
        &self,
        _thread_id: ThreadId,
        _workspace_root: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn delete_thread(&self, thread_id: &ThreadId) -> Result<bool>;
    fn replace_thread_root(
        &self,
        old_thread_id: &ThreadId,
        new_root: &ConversationNode,
        replacement_thread: &Thread,
    ) -> Result<()> {
        if self.get_thread(&old_thread_id.0)?.is_none() {
            return Err(CoreError::ThreadNotFound(old_thread_id.to_string()));
        }
        self.insert_node(new_root)?;
        self.delete_thread(old_thread_id)?;
        self.insert_thread(replacement_thread)
    }
    fn get_thread_leaf(&self, thread_id: &ThreadId) -> Result<NodeId>;
    fn get_thread_state(&self, thread_id: &ThreadId) -> Result<ThreadStatus>;

    fn insert_blackboard_entry(&self, entry: &BlackboardEntry) -> Result<()>;
    fn get_blackboard_entry(&self, key: &str) -> Result<Option<BlackboardEntry>>;
    fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>>;
    fn delete_blackboard_entry(&self, key: &str) -> Result<bool>;

    fn migrate_legacy_workspace_for_cwd(&self, _anchor: &Path) -> Result<usize> {
        Ok(0)
    }

    fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        _default_profile_id: &str,
    ) -> Result<usize> {
        Ok(0)
    }
}

/// Outbound persistence port for user preferences and settings import/export.
pub trait PreferenceRepository: Send + Sync {
    fn get(&self, namespace: &str, key: &str) -> Result<Option<String>>;
    fn set(&self, namespace: &str, key: &str, value: &str) -> Result<()>;
    fn delete(&self, namespace: &str, key: &str) -> Result<bool>;
    fn list_namespace(&self, namespace: &str) -> Result<BTreeMap<String, String>>;

    fn keybindings(&self) -> Result<BTreeMap<String, String>>;
    fn set_keybinding(&self, action: &str, binding: &str) -> Result<()>;
    fn remove_keybinding(&self, action: &str) -> Result<bool>;
    fn clear_keybindings(&self) -> Result<usize>;

    fn theme(&self) -> Result<Option<String>>;
    fn set_theme(&self, name: &str) -> Result<()>;
    fn theme_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_theme_pref(&self, key: &str, value: &str) -> Result<()>;
    fn set_theme_color_override(&self, token: &str, value: Option<&str>) -> Result<()>;
    fn clear_theme_prefs(&self) -> Result<usize>;

    fn ui_prefs(&self) -> Result<BTreeMap<String, String>>;
    fn set_ui_pref(&self, key: &str, value: &str) -> Result<()>;
    fn clear_ui_prefs(&self) -> Result<usize>;

    fn chrome_visibility(&self) -> Result<ChromeVisibilityPrefs> {
        Ok(ChromeVisibilityPrefs::default())
    }
    fn set_chrome_visibility(&self, _prefs: &ChromeVisibilityPrefs) -> Result<()> {
        Ok(())
    }
    fn clear_chrome_visibility(&self) -> Result<usize> {
        Ok(0)
    }

    fn keymap_profile(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn set_keymap_profile(&self, _profile: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn bang_interactive_shell(&self) -> Result<bool> {
        Ok(false)
    }
    fn set_bang_interactive_shell(&self, _interactive: bool) -> Result<()> {
        Ok(())
    }

    fn bang_shell_rc(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn set_bang_shell_rc(&self, _rc_path: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn tool_approval_policy(&self) -> Result<String> {
        Ok("safe".to_string())
    }
    fn set_tool_approval_policy(&self, _policy: &str) -> Result<()> {
        Ok(())
    }

    fn list_profiles(&self) -> Result<Vec<ProfileConfig>> {
        Ok(vec![ProfileConfig::builtin_default()])
    }
    fn list_profile_summaries(&self) -> Result<Vec<ProfileSummary>> {
        let default_name = self.default_profile()?;
        Ok(self
            .list_profiles()?
            .into_iter()
            .map(|p| {
                let is_default = p.name == default_name;
                p.summary(is_default)
            })
            .collect())
    }
    fn get_profile(&self, name: &str) -> Result<Option<ProfileConfig>> {
        if name.trim().eq_ignore_ascii_case("default") {
            Ok(Some(ProfileConfig::builtin_default()))
        } else {
            Ok(None)
        }
    }
    fn upsert_profile(&self, _profile: &ProfileConfig) -> Result<()> {
        Ok(())
    }
    fn delete_profile(&self, _name: &str) -> Result<bool> {
        Ok(false)
    }
    fn default_profile(&self) -> Result<String> {
        Ok("default".to_string())
    }
    fn set_default_profile(&self, _name: &str) -> Result<()> {
        Ok(())
    }

    fn export_snapshot(&self, only_sections: Option<&[String]>) -> Result<SettingsSnapshot>;
    fn export_string(
        &self,
        format: SettingsFormat,
        only_sections: Option<&[String]>,
    ) -> Result<String>;
    fn import_patch(
        &self,
        patch: &SettingsPatch,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        only_sections: Option<&[String]>,
        replace_all: bool,
    ) -> Result<ImportReport>;
    fn import_theme_str(
        &self,
        raw: &str,
        format: Option<SettingsFormat>,
        replace_theme: bool,
    ) -> Result<ImportReport>;
}

/// Outbound codec port for encoding and decoding serialized settings formats.
pub trait SettingsCodec: Send + Sync {
    fn format(&self) -> SettingsFormat;
    fn format_name(&self) -> &'static str;
    fn encode(&self, snapshot: &SettingsSnapshot) -> Result<String>;
    fn encode_section(&self, section: &str, entries: &BTreeMap<String, String>) -> Result<String>;
    fn decode(&self, raw: &str) -> Result<SettingsPatch>;
    fn decode_theme(&self, raw: &str) -> Result<SettingsPatch>;
}
