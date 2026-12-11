use std::collections::{BTreeMap, BTreeSet};

use crate::app::App;

pub use crate::ui::{
    compute_ordered_thread_entries, compute_ordered_thread_entries_with_folds,
    compute_ordered_thread_indices, FoldedThreadEntry, OrderedThreadEntry,
};

pub fn rebuild_tree_nodes(app: &mut App) {
    let ordered = compute_ordered_thread_entries_with_folds(
        &app.thread_store.threads,
        &app.thread_store.thread_meta,
        &app.thread_store.collapsed_threads,
    );
    let mut nodes = Vec::with_capacity(ordered.len());
    let mut depths = BTreeMap::new();
    let mut prefixes = BTreeMap::new();
    let mut has_children_set = BTreeSet::new();
    let mut hidden_counts = BTreeMap::new();

    for entry in ordered {
        let thread = &app.thread_store.threads[entry.index];
        depths.insert(thread.id.clone(), entry.depth);
        prefixes.insert(thread.id.clone(), entry.prefix);
        if entry.has_children {
            has_children_set.insert(thread.id.clone());
        }
        if entry.hidden_descendants > 0 {
            hidden_counts.insert(thread.id.clone(), entry.hidden_descendants);
        }
        nodes.push(crate::ui::tree::TreeNode::Thread(
            crate::ui::tree::ThreadNode {
                id: thread.id.clone(),
                title: thread.title.clone(),
            },
        ));
    }
    app.thread_store.tree_has_children = has_children_set;
    app.thread_store.tree_hidden_counts = hidden_counts;

    let prev_selected_id = app
        .thread_store.tree
        .selected_index()
        .and_then(|idx| app.thread_store.tree.nodes.get(idx))
        .map(|node| match node {
            crate::ui::tree::TreeNode::Thread(t) => t.id.clone(),
            crate::ui::tree::TreeNode::Anchor(a) => a.thread_id.clone(),
        });
    let prev_selected = app.thread_store.tree.selected_index();
    let prev_scroll = app.thread_store.tree.scroll_offset;
    let prev_active = app.thread_store.tree.active_anchor_id().map(str::to_string);
    let node_count = nodes.len();

    app.thread_store.tree = crate::ui::tree::TreeState::new(nodes);
    app.thread_store.tree.set_depths(depths);
    app.thread_store.tree.set_prefixes(prefixes);
    app.thread_store.tree.set_scroll_offset(prev_scroll);

    if node_count > 0 {
        let restored_idx = prev_selected_id
            .and_then(|id| {
                app.thread_store.tree.nodes.iter().position(|n| {
                    matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == id)
                })
            })
            .or_else(|| prev_selected.map(|i| i.min(node_count - 1)));
        if let Some(idx) = restored_idx {
            app.thread_store.tree.select_index(idx);
        }
    }
    if let Some(active_id) = prev_active {
        app.thread_store.tree.set_active_anchor_id(Some(active_id));
    }
}
