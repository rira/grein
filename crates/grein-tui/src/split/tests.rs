use super::*;

#[test]
fn layout_geometry_covers_all_five_split_modes() {
    let area = Rect::new(0, 0, 100, 40);

    let mut st = SplitState::with_active_stage("s0");
    let single = st.compute_split_rects(area);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].rect, area);
    assert!(!single[0].is_pinned);
    assert!(single[0].is_focused);
    assert_eq!(single[0].thread_id.as_deref(), Some("s0"));

    st.pin_next_available("p1").unwrap();
    assert_eq!(st.layout, SplitLayout::TwoEqual);
    let two = st.compute_split_rects(area);
    assert_eq!(two.len(), 2);
    assert_eq!(two[0].rect.width + two[1].rect.width, 100);
    assert_eq!(two[0].rect.height, 40);
    assert_eq!(two[1].rect.height, 40);
    assert!(two[0].is_pinned);
    assert!(!two[1].is_pinned);

    st.pin_next_available("p2").unwrap();
    assert_eq!(st.layout, SplitLayout::ThreeLeftOneRightTwo);
    let three = st.compute_split_rects(area);
    assert_eq!(three.len(), 3);
    assert_eq!(three[0].rect.height, 40);
    assert_eq!(three[1].rect.height + three[2].rect.height, 40);

    st.pin_next_available("p3").unwrap();
    assert_eq!(st.layout, SplitLayout::FourGrid);
    let four = st.compute_split_rects(area);
    assert_eq!(four.len(), 4);
    assert_eq!(four[0].rect.width + four[1].rect.width, 100);
    assert_eq!(four[2].rect.width + four[3].rect.width, 100);
    assert_eq!(four[0].rect.height + four[2].rect.height, 40);
    assert_eq!(four[1].rect.height + four[3].rect.height, 40);
}

#[test]
fn sync_active_selection_never_duplicates_pinned_into_stage() {
    let mut st = SplitState::with_active_stage("s0");
    st.pin_next_available("p1").unwrap();
    st.sync_active_selection("s1");
    assert_eq!(st.active_stage.as_deref(), Some("s1"));
    assert_eq!(st.focused_pane, st.stage_slot_id());

    st.sync_active_selection("p1");
    assert_eq!(st.active_stage.as_deref(), Some("s1"));
    assert_eq!(st.focused_pane, SlotId::Slot1);
}

#[test]
fn unpin_collapse_preserves_stage_from_four_down_to_single() {
    let mut st = SplitState::with_active_stage("stage");
    st.pin_next_available("p1").unwrap();
    st.pin_next_available("p2").unwrap();
    st.pin_next_available("p3").unwrap();
    assert_eq!(st.pane_count(), 4);

    assert!(st.unpin("p2"));
    assert_eq!(st.pane_count(), 3);
    assert_eq!(st.active_stage.as_deref(), Some("stage"));

    assert!(st.unpin("p1"));
    assert_eq!(st.pane_count(), 2);
    assert_eq!(st.layout, SplitLayout::TwoEqual);
    assert_eq!(st.active_stage.as_deref(), Some("stage"));

    assert!(st.unpin("p3"));
    assert_eq!(st.pane_count(), 1);
    assert_eq!(st.layout, SplitLayout::Single);
    assert!(!st.is_split());
    assert_eq!(st.active_stage.as_deref(), Some("stage"));
}

#[test]
fn remove_thread_cleans_up_pinned_and_stage_without_reintroducing_deleted() {
    let mut st = SplitState::with_active_stage("s0");
    st.pin_next_available("p1").unwrap();
    st.remove_thread("s0");
    assert_eq!(st.active_stage, None);
    assert_eq!(st.pinned, vec!["p1".to_string()]);

    st.remove_thread("p1");
    assert!(st.pinned.is_empty());
    assert_eq!(st.active_stage, None);
    assert_eq!(st.layout, SplitLayout::Single);
}
