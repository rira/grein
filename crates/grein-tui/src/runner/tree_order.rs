use crate::app::App;

pub use crate::ui::{
    compute_ordered_thread_entries, compute_ordered_thread_entries_with_folds,
    compute_ordered_thread_indices, FoldedThreadEntry, OrderedThreadEntry,
};

pub fn rebuild_tree_nodes(app: &mut App) {
    let layout = crate::ui::build_sidebar_tree_layout_from_app(app);
    app.thread_store.tree_has_children = layout.has_children;
    app.thread_store.tree_hidden_counts = layout.hidden_counts;

    let prev_selected_key = app
        .thread_store
        .tree
        .selected_index()
        .and_then(|idx| app.thread_store.tree.nodes.get(idx))
        .map(crate::ui::tree::TreeNode::selection_key);
    let prev_selected = app.thread_store.tree.selected_index();
    let prev_scroll = app.thread_store.tree.scroll_offset;
    let prev_active = app.thread_store.tree.active_anchor_id().map(str::to_string);

    app.thread_store.tree = crate::ui::tree::TreeState::new(layout.nodes);
    app.thread_store.tree.set_depths(layout.thread_depths);
    app.thread_store.tree.set_prefixes(layout.thread_prefixes);
    app.thread_store.tree.set_node_depths(layout.node_depths);
    app.thread_store.tree.set_node_prefixes(layout.node_prefixes);
    app.thread_store.tree.set_scroll_offset(prev_scroll);

    if let Some(idx) = crate::ui::restore_tree_selection_index(
        &app.thread_store.tree.nodes,
        prev_selected_key.as_ref(),
        prev_selected,
    ) {
        app.thread_store.tree.select_index(idx);
    }
    if let Some(active_id) = prev_active {
        app.thread_store.tree.set_active_anchor_id(Some(active_id));
    }
}
