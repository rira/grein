use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::engine_port::{
    AgentConfigOption, AgentSlashCommand, PlanEntry, PtyScreenSnapshot, QueuedTurnSummary,
    SubagentSnapshot, ThreadMeta,
};
use crate::transcript::{ThreadTranscript, TranscriptViewport};

use super::threads::is_generic_agent_placeholder;

pub type ThreadAgentMetaTuple = (Option<String>, Option<String>, Option<String>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeAction {
    ActivateAnchor(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnchorItem {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadItem {
    pub id: String,
    pub title: String,
    pub custom_name: Option<String>,
    pub anchors: Vec<AnchorItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadDisplayParts {
    pub custom_name: Option<String>,
    pub auto_label: String,
}

impl ThreadDisplayParts {
    pub fn combined(&self, is_terminal: bool) -> String {
        match self.custom_name.as_deref() {
            Some(name) if is_terminal || !is_generic_agent_placeholder(&self.auto_label) => {
                format!("[{name}] {}", self.auto_label)
            }
            Some(name) => format!("[{name}]"),
            None => self.auto_label.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveToolActivity {
    pub tool_call_id: Option<String>,
    pub tool_name: String,
    pub summary: Option<String>,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStore {
    pub active_thread_id: String,
    pub active_transcript_md: String,
    pub threads: Vec<ThreadItem>,
    pub thread_index: HashMap<String, usize>,
    pub tree: crate::ui::tree::TreeState,
    pub thread_transcripts: BTreeMap<String, String>,
    pub thread_blocks: BTreeMap<String, ThreadTranscript>,
    pub thread_blocks_synced_md: BTreeMap<String, String>,
    pub thread_statuses: BTreeMap<String, String>,
    pub cancelling_threads: HashMap<String, String>,
    pub streaming_assistant_threads: BTreeSet<String>,
    pub thread_thoughts: BTreeMap<String, String>,
    pub thread_viewports: BTreeMap<String, TranscriptViewport>,
    pub thread_drafts: BTreeMap<String, String>,
    pub thread_pending_attachments: HashMap<String, Vec<grein_core::ImageAttachment>>,
    pub thread_meta: HashMap<String, ThreadMeta>,
    pub authoritative_meta_ids: HashSet<String>,
    pub thread_subagents: HashMap<String, Vec<SubagentSnapshot>>,
    pub thread_agent_meta: HashMap<String, ThreadAgentMetaTuple>,
    pub thread_context_usage: HashMap<String, grein_core::port::dto::ContextUsage>,
    pub thread_billed_tokens: HashMap<String, u64>,
    pub thread_config_options: HashMap<String, Vec<AgentConfigOption>>,
    pub thread_commands: HashMap<String, Vec<AgentSlashCommand>>,
    pub thread_active_tool: HashMap<String, Option<String>>,
    pub thread_plans: HashMap<String, Vec<PlanEntry>>,
    pub thread_plan_collapsed: HashMap<String, bool>,
    pub thread_active_tools: HashMap<String, Vec<ActiveToolActivity>>,
    pub thread_turn_started_ms: HashMap<String, u64>,
    pub thread_last_acp_activity_ms: HashMap<String, u64>,
    pub thread_queued_turns: HashMap<String, Vec<QueuedTurnSummary>>,
    pub thread_queue_paused: HashSet<String>,
    pub next_local_queue_seq: u64,
    pub pty_screens: HashMap<String, PtyScreenSnapshot>,
    pub pty_exit_codes: HashMap<String, Option<i32>>,
    pub last_pty_sizes: HashMap<String, (u16, u16)>,
    pub collapsed_threads: BTreeSet<String>,
    pub tree_has_children: BTreeSet<String>,
    pub tree_hidden_counts: BTreeMap<String, usize>,
    pub last_visited_child: HashMap<String, String>,
}

impl Default for ThreadStore {
    fn default() -> Self {
        Self {
            active_thread_id: "trunk".to_string(),
            active_transcript_md: String::new(),
            threads: Vec::new(),
            thread_index: HashMap::new(),
            tree: crate::ui::tree::TreeState::default(),
            thread_transcripts: BTreeMap::new(),
            thread_blocks: BTreeMap::new(),
            thread_blocks_synced_md: BTreeMap::new(),
            thread_statuses: BTreeMap::new(),
            cancelling_threads: HashMap::new(),
            streaming_assistant_threads: BTreeSet::new(),
            thread_thoughts: BTreeMap::new(),
            thread_viewports: BTreeMap::new(),
            thread_drafts: BTreeMap::new(),
            thread_pending_attachments: HashMap::new(),
            thread_meta: HashMap::new(),
            authoritative_meta_ids: HashSet::new(),
            thread_subagents: HashMap::new(),
            thread_agent_meta: HashMap::new(),
            thread_context_usage: HashMap::new(),
            thread_billed_tokens: HashMap::new(),
            thread_config_options: HashMap::new(),
            thread_commands: HashMap::new(),
            thread_active_tool: HashMap::new(),
            thread_plans: HashMap::new(),
            thread_plan_collapsed: HashMap::new(),
            thread_active_tools: HashMap::new(),
            thread_turn_started_ms: HashMap::new(),
            thread_last_acp_activity_ms: HashMap::new(),
            thread_queued_turns: HashMap::new(),
            thread_queue_paused: HashSet::new(),
            next_local_queue_seq: 0,
            pty_screens: HashMap::new(),
            pty_exit_codes: HashMap::new(),
            last_pty_sizes: HashMap::new(),
            collapsed_threads: BTreeSet::new(),
            tree_has_children: BTreeSet::new(),
            tree_hidden_counts: BTreeMap::new(),
            last_visited_child: HashMap::new(),
        }
    }
}

impl ThreadStore {
    pub fn rebuild_thread_index(&mut self) {
        self.thread_index.clear();
        self.thread_index.reserve(self.threads.len());
        for (idx, item) in self.threads.iter().enumerate() {
            self.thread_index.insert(item.id.clone(), idx);
        }
    }

    fn thread_index_of(&self, id: &str) -> Option<usize> {
        if let Some(&idx) = self.thread_index.get(id) {
            if self.threads.get(idx).is_some_and(|t| t.id == id) {
                return Some(idx);
            }
        }
        self.threads.iter().position(|t| t.id == id)
    }

    pub fn thread_by_id(&self, id: &str) -> Option<&ThreadItem> {
        self.thread_index_of(id)
            .and_then(|idx| self.threads.get(idx))
    }

    pub fn thread_by_id_mut(&mut self, id: &str) -> Option<&mut ThreadItem> {
        let idx = self.thread_index_of(id)?;
        self.threads.get_mut(idx)
    }

    pub fn contains_thread(&self, id: &str) -> bool {
        self.thread_index_of(id).is_some()
    }

    pub fn push_thread(&mut self, item: ThreadItem) {
        let idx = self.threads.len();
        self.thread_index.insert(item.id.clone(), idx);
        self.threads.push(item);
    }

    pub fn replace_threads(&mut self, items: Vec<ThreadItem>) {
        self.threads = items;
        self.authoritative_meta_ids.clear();
        self.rebuild_thread_index();
    }

    pub fn remove_thread(&mut self, thread_id: &str) {
        self.threads.retain(|t| t.id != thread_id);
        self.rebuild_thread_index();
        self.authoritative_meta_ids.remove(thread_id);
        self.thread_transcripts.remove(thread_id);
        self.thread_blocks.remove(thread_id);
        self.thread_blocks_synced_md.remove(thread_id);
        self.thread_statuses.remove(thread_id);
        self.cancelling_threads.remove(thread_id);
        self.streaming_assistant_threads.remove(thread_id);
        self.thread_thoughts.remove(thread_id);
        self.thread_viewports.remove(thread_id);
        self.thread_drafts.remove(thread_id);
        self.thread_pending_attachments.remove(thread_id);
        self.thread_meta.remove(thread_id);
        self.thread_subagents.remove(thread_id);
        self.thread_agent_meta.remove(thread_id);
        self.thread_context_usage.remove(thread_id);
        self.thread_billed_tokens.remove(thread_id);
        self.thread_config_options.remove(thread_id);
        self.thread_commands.remove(thread_id);
        self.thread_active_tool.remove(thread_id);
        self.thread_plans.remove(thread_id);
        self.thread_plan_collapsed.remove(thread_id);
        self.thread_active_tools.remove(thread_id);
        self.thread_turn_started_ms.remove(thread_id);
        self.thread_last_acp_activity_ms.remove(thread_id);
        self.thread_queued_turns.remove(thread_id);
        self.thread_queue_paused.remove(thread_id);
        self.pty_screens.remove(thread_id);
        self.pty_exit_codes.remove(thread_id);
        self.last_pty_sizes.remove(thread_id);
        self.collapsed_threads.remove(thread_id);
        self.tree_has_children.remove(thread_id);
        self.tree_hidden_counts.remove(thread_id);
        self.last_visited_child.remove(thread_id);
        self.last_visited_child.retain(|_, v| v != thread_id);
    }

    pub fn clear_thread_runtime(&mut self, thread_id: &str) {
        self.thread_statuses.remove(thread_id);
        self.cancelling_threads.remove(thread_id);
        self.streaming_assistant_threads.remove(thread_id);
        self.thread_thoughts.remove(thread_id);
        self.thread_active_tool.remove(thread_id);
        self.thread_active_tools.remove(thread_id);
        self.thread_plans.remove(thread_id);
        self.thread_turn_started_ms.remove(thread_id);
        self.thread_last_acp_activity_ms.remove(thread_id);
        self.pty_screens.remove(thread_id);
        self.pty_exit_codes.remove(thread_id);
        self.last_pty_sizes.remove(thread_id);
    }

    pub fn touch_acp_activity_at(&mut self, thread_id: &str, now_ms: u64) {
        if thread_id.is_empty() {
            return;
        }
        let entry = self
            .thread_last_acp_activity_ms
            .entry(thread_id.to_string())
            .or_insert(0);
        if now_ms >= *entry {
            *entry = now_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, title: &str) -> ThreadItem {
        ThreadItem {
            id: id.to_string(),
            title: title.to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }
    }

    #[test]
    fn thread_index_tracks_push_replace_and_remove() {
        let mut store = ThreadStore::default();
        store.push_thread(item("t1", "One"));
        store.push_thread(item("t2", "Two"));
        assert_eq!(store.thread_index.get("t1"), Some(&0));
        assert_eq!(store.thread_index.get("t2"), Some(&1));
        assert!(store.contains_thread("t1"));
        assert!(!store.contains_thread("missing"));
        assert_eq!(
            store.thread_by_id("t2").map(|t| t.title.as_str()),
            Some("Two")
        );

        store.thread_by_id_mut("t1").unwrap().title = "One Updated".to_string();
        assert_eq!(
            store.thread_by_id("t1").map(|t| t.title.as_str()),
            Some("One Updated")
        );

        store.remove_thread("t1");
        assert!(!store.contains_thread("t1"));
        assert_eq!(store.thread_index.get("t1"), None);
        assert_eq!(store.thread_index.get("t2"), Some(&0));
        assert_eq!(
            store.thread_by_id("t2").map(|t| t.title.as_str()),
            Some("Two")
        );

        store.replace_threads(vec![item("a", "A"), item("b", "B"), item("c", "C")]);
        assert!(!store.contains_thread("t2"));
        assert_eq!(store.thread_index.len(), 3);
        assert_eq!(store.thread_index.get("c"), Some(&2));
        assert_eq!(store.thread_by_id("c").map(|t| t.title.as_str()), Some("C"));
    }

    #[test]
    fn stale_thread_index_falls_back_to_linear_scan_without_panicking() {
        let mut store = ThreadStore::default();
        store.push_thread(item("t1", "One"));
        store.push_thread(item("t2", "Two"));
        store.push_thread(item("t3", "Three"));

        store.threads.remove(0);
        store.threads.push(item("t4", "Four"));
        store.thread_index.insert("ghost".to_string(), 99);

        assert!(!store.contains_thread("t1"));
        assert!(!store.contains_thread("ghost"));
        assert!(store.contains_thread("t2"));
        assert!(store.contains_thread("t4"));
        assert_eq!(
            store.thread_by_id("t3").map(|t| t.title.as_str()),
            Some("Three")
        );
        store.thread_by_id_mut("t4").unwrap().title = "Four Edited".to_string();
        assert_eq!(
            store.thread_by_id("t4").map(|t| t.title.as_str()),
            Some("Four Edited")
        );

        store.rebuild_thread_index();
        assert_eq!(store.thread_index.len(), 3);
        assert_eq!(store.thread_index.get("ghost"), None);
        assert_eq!(store.thread_index.get("t2"), Some(&0));
        assert_eq!(store.thread_index.get("t4"), Some(&2));
    }
}
