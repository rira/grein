use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::app::{AppState, ThreadItem};
use crate::engine_port::{SubagentSnapshot, SubagentStatus, ThreadMeta};

use super::tree::{ThreadNode, TreeNode, TreeSelectionKey};

pub const ATTENTION_COMPLETED_INLINE_LIMIT: usize = 0;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidebarTreeLayout {
    pub nodes: Vec<TreeNode>,
    pub node_depths: Vec<usize>,
    pub node_prefixes: Vec<String>,
    pub thread_depths: BTreeMap<String, usize>,
    pub thread_prefixes: BTreeMap<String, String>,
    pub has_children: BTreeSet<String>,
    pub hidden_counts: BTreeMap<String, usize>,
}

pub struct SidebarTreeInputs<'a> {
    pub threads: &'a [ThreadItem],
    pub thread_meta: &'a HashMap<String, ThreadMeta>,
    pub collapsed: &'a BTreeSet<String>,
    pub thread_subagents: &'a HashMap<String, Vec<SubagentSnapshot>>,
    pub expanded_subagent_groups: &'a BTreeSet<String>,
    pub active_thread_id: &'a str,
    pub pinned_thread_ids: &'a HashSet<String>,
    pub inspected_subagent: Option<&'a (String, String)>,
}

fn format_child_prefix(ancestor_continuations: &[bool], is_last: bool) -> String {
    let mut prefix = String::new();
    for &has_more in ancestor_continuations {
        prefix.push_str(if has_more { "│  " } else { "   " });
    }
    prefix.push_str(if is_last { "└─ " } else { "├─ " });
    prefix
}

fn build_parent_subagent_nodes(
    parent_id: &str,
    subagents: &[SubagentSnapshot],
    is_attention_focused: bool,
    is_group_expanded: bool,
    inspected_subagent_id: Option<&str>,
) -> Vec<TreeNode> {
    if subagents.is_empty() {
        return Vec::new();
    }

    let mut running: Vec<(usize, &SubagentSnapshot)> = Vec::new();
    let mut finished: Vec<(usize, &SubagentSnapshot)> = Vec::new();
    for (idx, sa) in subagents.iter().enumerate() {
        if sa.status == SubagentStatus::Running {
            running.push((idx, sa));
        } else {
            finished.push((idx, sa));
        }
    }

    running.sort_by_key(|(idx, sa)| (sa.started_at_ms, *idx));
    finished.sort_by(|(idx_a, a), (idx_b, b)| {
        (b.started_at_ms, *idx_b).cmp(&(a.started_at_ms, *idx_a))
    });

    let running_count = running.len();
    let completed_count = finished.len();

    let mut default_visible_ids: HashSet<&str> = HashSet::new();
    if is_attention_focused {
        for (_, sa) in finished.iter().take(ATTENTION_COMPLETED_INLINE_LIMIT) {
            default_visible_ids.insert(sa.id.as_str());
        }
    }
    if let Some(inspected_id) = inspected_subagent_id {
        if finished.iter().any(|(_, sa)| sa.id == inspected_id) {
            default_visible_ids.insert(inspected_id);
        }
    }

    let hidden_count_when_collapsed = completed_count.saturating_sub(default_visible_ids.len());
    let is_older_overflow = is_attention_focused && ATTENTION_COMPLETED_INLINE_LIMIT > 0;

    let mut out = Vec::with_capacity(running_count + completed_count + 1);
    for (_, sa) in running {
        out.push(TreeNode::Subagent {
            parent_thread_id: parent_id.to_string(),
            subagent_id: sa.id.clone(),
            role: sa.role.clone(),
            agent_type: sa.agent_type.clone(),
            model: sa.model.clone(),
            activity: sa.activity.clone(),
            status: sa.status,
            started_at_ms: sa.started_at_ms,
        });
    }

    for (_, sa) in finished {
        if is_group_expanded || default_visible_ids.contains(sa.id.as_str()) {
            out.push(TreeNode::Subagent {
                parent_thread_id: parent_id.to_string(),
                subagent_id: sa.id.clone(),
                role: sa.role.clone(),
                agent_type: sa.agent_type.clone(),
                model: sa.model.clone(),
                activity: sa.activity.clone(),
                status: sa.status,
                started_at_ms: sa.started_at_ms,
            });
        }
    }

    if hidden_count_when_collapsed > 0 {
        out.push(TreeNode::SubagentGroup {
            parent_thread_id: parent_id.to_string(),
            hidden_count: hidden_count_when_collapsed,
            is_older_overflow,
            running_count,
            completed_count,
        });
    }

    out
}

struct SubagentTreeCtx<'a> {
    inputs: SidebarTreeInputs<'a>,
    children: HashMap<&'a str, Vec<usize>>,
    visited: Vec<bool>,
    layout: SidebarTreeLayout,
}

impl<'a> SubagentTreeCtx<'a> {
    fn count_hidden_descendants(&mut self, idx: usize) -> usize {
        let mut count = 0usize;
        let thread_id = self.inputs.threads[idx].id.as_str();
        let Some(child_indices) = self.children.get(thread_id).cloned() else {
            return 0;
        };
        for child_idx in child_indices {
            if !self.visited[child_idx] {
                self.visited[child_idx] = true;
                count += 1;
                let child_id = self.inputs.threads[child_idx].id.as_str();
                count += self
                    .inputs
                    .thread_subagents
                    .get(child_id)
                    .map_or(0, Vec::len);
                count += self.count_hidden_descendants(child_idx);
            }
        }
        count
    }

    fn visit(
        &mut self,
        idx: usize,
        depth: usize,
        prefix: String,
        ancestor_continuations: &[bool],
    ) {
        if self.visited[idx] {
            return;
        }
        self.visited[idx] = true;
        let thread = &self.inputs.threads[idx];
        let thread_id = thread.id.as_str();

        let pending_children: Vec<usize> = self
            .children
            .get(thread_id)
            .map(|kids| kids.iter().copied().filter(|&c| !self.visited[c]).collect())
            .unwrap_or_default();
        let raw_subagents = self
            .inputs
            .thread_subagents
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let has_children = !pending_children.is_empty() || !raw_subagents.is_empty();
        let is_collapsed = has_children && self.inputs.collapsed.contains(thread_id);

        if has_children {
            self.layout.has_children.insert(thread.id.clone());
        }
        self.layout.thread_depths.insert(thread.id.clone(), depth);
        self.layout
            .thread_prefixes
            .insert(thread.id.clone(), prefix.clone());
        self.layout.nodes.push(TreeNode::Thread(ThreadNode {
            id: thread.id.clone(),
            title: thread.title.clone(),
        }));
        self.layout.node_depths.push(depth);
        self.layout.node_prefixes.push(prefix);

        if is_collapsed {
            let hidden = self.count_hidden_descendants(idx) + raw_subagents.len();
            if hidden > 0 {
                self.layout.hidden_counts.insert(thread.id.clone(), hidden);
            }
            return;
        }

        let is_attention_focused = self.inputs.pinned_thread_ids.contains(thread_id)
            || self.inputs.active_thread_id == thread_id
            || self
                .inputs
                .inspected_subagent
                .is_some_and(|(p, _)| p == thread_id);
        let is_group_expanded = self.inputs.expanded_subagent_groups.contains(thread_id);
        let inspected_subagent_id = self
            .inputs
            .inspected_subagent
            .and_then(|(p, s)| (p == thread_id).then_some(s.as_str()));

        let virtual_nodes = build_parent_subagent_nodes(
            thread_id,
            raw_subagents,
            is_attention_focused,
            is_group_expanded,
            inspected_subagent_id,
        );

        let v_len = virtual_nodes.len();
        let r_len = pending_children.len();
        for (pos, sa_node) in virtual_nodes.into_iter().enumerate() {
            let is_last = (pos + 1 == v_len) && (r_len == 0);
            let sa_prefix = format_child_prefix(ancestor_continuations, is_last);
            self.layout.nodes.push(sa_node);
            self.layout.node_depths.push(depth + 1);
            self.layout.node_prefixes.push(sa_prefix);
        }

        for (pos, child_idx) in pending_children.into_iter().enumerate() {
            let is_last = pos + 1 == r_len;
            let child_prefix = format_child_prefix(ancestor_continuations, is_last);
            let mut next_continuations = ancestor_continuations.to_vec();
            next_continuations.push(!is_last);
            self.visit(child_idx, depth + 1, child_prefix, &next_continuations);
        }
    }
}

/// Builds the full sidebar tree layout including attention-driven virtual subagent nodes.
pub fn build_sidebar_tree_layout(inputs: SidebarTreeInputs<'_>) -> SidebarTreeLayout {
    let known_ids: HashSet<&str> = inputs.threads.iter().map(|t| t.id.as_str()).collect();
    let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();

    for (idx, thread) in inputs.threads.iter().enumerate() {
        let parent = inputs
            .thread_meta
            .get(&thread.id)
            .and_then(|m| m.parent_thread_id.as_deref());
        if let Some(pid) = parent {
            if pid != thread.id && known_ids.contains(pid) {
                children.entry(pid).or_default().push(idx);
                continue;
            }
        }
        roots.push(idx);
    }

    let thread_count = inputs.threads.len();
    let mut ctx = SubagentTreeCtx {
        inputs,
        children,
        visited: vec![false; thread_count],
        layout: SidebarTreeLayout::default(),
    };
    for root_idx in roots {
        ctx.visit(root_idx, 0, String::new(), &[]);
    }
    for idx in 0..thread_count {
        if !ctx.visited[idx] {
            ctx.visit(idx, 0, String::new(), &[]);
        }
    }
    ctx.layout
}

/// Builds the sidebar tree layout directly from `AppState`.
pub fn build_sidebar_tree_layout_from_app(state: &AppState) -> SidebarTreeLayout {
    let pinned_ids: HashSet<String> = state.split.pinned.iter().cloned().collect();
    build_sidebar_tree_layout(SidebarTreeInputs {
        threads: &state.thread_store.threads,
        thread_meta: &state.thread_store.thread_meta,
        collapsed: &state.thread_store.collapsed_threads,
        thread_subagents: &state.thread_store.thread_subagents,
        expanded_subagent_groups: &state.interaction.expanded_subagent_groups,
        active_thread_id: &state.thread_store.active_thread_id,
        pinned_thread_ids: &pinned_ids,
        inspected_subagent: state.interaction.inspected_subagent.as_ref(),
    })
}

/// Restores tree selection by stable identity (`TreeSelectionKey`), falling back gracefully
/// from a removed/collapsed subagent to its `SubagentGroup` or parent `Thread`.
pub fn restore_tree_selection_index(
    nodes: &[TreeNode],
    prev_key: Option<&TreeSelectionKey>,
    prev_selected: Option<usize>,
) -> Option<usize> {
    if nodes.is_empty() {
        return None;
    }
    let find_thread = |tid: &str| {
        nodes
            .iter()
            .position(|n| matches!(n, TreeNode::Thread(t) if t.id == tid))
    };
    let find_group = |pid: &str| {
        nodes.iter().position(|n| {
            matches!(n, TreeNode::SubagentGroup { parent_thread_id, .. } if parent_thread_id == pid)
        })
    };

    let by_key = prev_key.and_then(|key| match key {
        TreeSelectionKey::Thread(id) => find_thread(id),
        TreeSelectionKey::Subagent {
            parent_thread_id,
            subagent_id,
        } => nodes
            .iter()
            .position(|n| {
                matches!(
                    n,
                    TreeNode::Subagent {
                        parent_thread_id: p,
                        subagent_id: s,
                        ..
                    } if p == parent_thread_id && s == subagent_id
                )
            })
            .or_else(|| find_group(parent_thread_id))
            .or_else(|| find_thread(parent_thread_id)),
        TreeSelectionKey::SubagentGroup { parent_thread_id } => {
            find_group(parent_thread_id).or_else(|| find_thread(parent_thread_id))
        }
    });

    by_key.or_else(|| prev_selected.map(|i| i.min(nodes.len() - 1)))
}
