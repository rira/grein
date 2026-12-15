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
    assert!(st.is_four_grid_stage_demounted(false));
    assert_eq!(st.visible_pane_count(false), 3);
    assert_eq!(st.compute_split_rects(area).len(), 3);

    st.focus_slot(st.stage_slot_id());
    assert!(!st.is_four_grid_stage_demounted(false));
    assert_eq!(st.visible_pane_count(false), 4);
    let four = st.compute_split_rects(area);
    assert_eq!(four.len(), 4);
    assert_eq!(four[0].rect.width + four[1].rect.width, 100);
    assert_eq!(four[2].rect.width + four[3].rect.width, 100);
    assert_eq!(four[0].rect.height + four[2].rect.height, 40);
    assert_eq!(four[1].rect.height + four[3].rect.height, 40);
}

#[test]
fn four_grid_demounts_stage_for_left_and_right_stage_columns_preserving_slots() {
    let area = Rect::new(0, 0, 120, 40);

    for stage_idx in 0..4usize {
        let mut st = SplitState::with_active_stage("stage");
        st.pinned = vec!["p1".to_string(), "p2".to_string(), "p3".to_string()];
        st.layout = SplitLayout::FourGrid;
        st.stage_slot = stage_idx;
        let first_pin_slot = (0..4usize)
            .find(|&i| i != stage_idx)
            .and_then(SlotId::from_index)
            .unwrap();
        assert!(st.focus_slot(first_pin_slot));

        // 1. Pinned focus + no preview => Stage de-mounted, 3 visible panes, partner pin takes 1/2
        assert!(st.is_four_grid_stage_demounted(false));
        assert_eq!(st.visible_pane_count(false), 3);
        let demounted = st.compute_split_rects(area);
        assert_eq!(demounted.len(), 3);
        assert!(demounted.iter().all(|s| s.is_pinned));
        assert!(demounted.iter().all(|s| s.slot_index != stage_idx));

        let partner_idx = match stage_idx {
            0 => 2,
            2 => 0,
            1 => 3,
            _ => 1,
        };
        let partner = demounted
            .iter()
            .find(|s| s.slot_index == partner_idx)
            .expect("partner pin visible");
        assert_eq!(partner.rect.width, 60);
        assert_eq!(partner.rect.height, 40);
        assert_eq!(
            partner.rect.x,
            if stage_idx == 0 || stage_idx == 2 { 0 } else { 60 }
        );
        for other in demounted.iter().filter(|s| s.slot_index != partner_idx) {
            assert_eq!(other.rect.width, 60);
            assert_eq!(other.rect.height, 20);
            assert_eq!(
                other.rect.x,
                if stage_idx == 0 || stage_idx == 2 { 60 } else { 0 }
            );
        }

        // 2. Stage preview mounts 2x2 temporarily even while pinned slot holds focus
        assert!(!st.is_four_grid_stage_demounted(true));
        assert_eq!(st.visible_pane_count(true), 4);
        let preview_mounted = st.compute_split_rects_with_preview(area, true);
        assert_eq!(preview_mounted.len(), 4);
        assert_eq!(preview_mounted[stage_idx].rect.width, 60);
        assert_eq!(preview_mounted[stage_idx].rect.height, 20);
        assert!(!preview_mounted[stage_idx].is_pinned);

        // 3. Focusing Stage (sync_active_selection or focus_slot) mounts 2x2
        st.sync_active_selection("unpinned");
        assert_eq!(st.focused_pane, st.stage_slot_id());
        assert!(!st.is_four_grid_stage_demounted(false));
        let mounted = st.compute_split_rects(area);
        assert_eq!(mounted.len(), 4);
        assert_eq!(mounted[partner_idx].rect.height, 20);

        // 4. Returning focus to any pinned pane de-mounts Stage again without swapping columns
        st.sync_active_selection("p2");
        assert!(st.is_four_grid_stage_demounted(false));
        let redemounted = st.compute_split_rects(area);
        assert_eq!(redemounted.len(), 3);
        assert_eq!(
            redemounted
                .iter()
                .find(|s| s.slot_index == partner_idx)
                .unwrap()
                .rect
                .height,
            40
        );
    }
}

#[test]
fn four_grid_demounted_cycle_and_directional_nav_skip_hidden_stage() {
    // Stage at Slot1 (TL, index 0): partner is Slot3 (BL -> Full-L), opposite TR=Slot2, BR=Slot4
    let mut left_stg = SplitState::with_active_stage("stage");
    left_stg.pinned = vec!["p1".to_string(), "p2".to_string(), "p3".to_string()];
    left_stg.layout = SplitLayout::FourGrid;
    left_stg.stage_slot = 0;
    assert!(left_stg.focus_slot(SlotId::Slot3));
    left_stg.last_focused_pane = None;

    // Cycle next/prev skips hidden Slot1
    assert_eq!(left_stg.focus_next_pane().as_deref(), Some("p3")); // Slot3 -> Slot4
    assert_eq!(left_stg.focused_pane, SlotId::Slot4);
    assert_eq!(left_stg.focus_next_pane().as_deref(), Some("p1")); // Slot4 -> Slot2 (skips Slot1!)
    assert_eq!(left_stg.focused_pane, SlotId::Slot2);
    assert_eq!(left_stg.focus_next_pane().as_deref(), Some("p2")); // Slot2 -> Slot3
    assert_eq!(left_stg.focused_pane, SlotId::Slot3);
    assert_eq!(left_stg.focus_prev_pane().as_deref(), Some("p1")); // Slot3 -> Slot2 (skips Slot1!)
    assert_eq!(left_stg.focused_pane, SlotId::Slot2);

    // Directional arrows match 1+2 geometry (Full-L = Slot3, TR = Slot2, BR = Slot4)
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Up), None);
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Right), None);
    assert_eq!(left_stg.focus_direction(SplitDirection::Down), Some(SlotId::Slot4));
    assert_eq!(left_stg.focus_direction(SplitDirection::Left), Some(SlotId::Slot3));
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Up), None);
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Down), None);
    assert_eq!(left_stg.focus_direction(SplitDirection::Right), Some(SlotId::Slot4));

    // Stage at Slot2 (TR, index 1): partner is Slot4 (BR -> Full-R), opposite TL=Slot1, BL=Slot3
    let mut right_stg = SplitState::with_active_stage("stage");
    right_stg.pinned = vec!["p1".to_string(), "p2".to_string(), "p3".to_string()];
    right_stg.layout = SplitLayout::FourGrid;
    right_stg.stage_slot = 1;
    assert!(right_stg.focus_slot(SlotId::Slot1));
    right_stg.last_focused_pane = None;

    assert_eq!(right_stg.focus_next_pane().as_deref(), Some("p2")); // Slot1 -> Slot3 (skips Slot2!)
    assert_eq!(right_stg.focused_pane, SlotId::Slot3);
    assert_eq!(right_stg.focus_direction(SplitDirection::Right), Some(SlotId::Slot4));
    assert_eq!(right_stg.neighbor_slot(SplitDirection::Up), None);
    assert_eq!(right_stg.neighbor_slot(SplitDirection::Down), None);
    assert_eq!(right_stg.focus_direction(SplitDirection::Left), Some(SlotId::Slot3));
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
