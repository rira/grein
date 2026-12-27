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
            if stage_idx == 0 || stage_idx == 2 {
                0
            } else {
                60
            }
        );
        for other in demounted.iter().filter(|s| s.slot_index != partner_idx) {
            assert_eq!(other.rect.width, 60);
            assert_eq!(other.rect.height, 20);
            assert_eq!(
                other.rect.x,
                if stage_idx == 0 || stage_idx == 2 {
                    60
                } else {
                    0
                }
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
    assert_eq!(
        left_stg.focus_direction(SplitDirection::Down),
        Some(SlotId::Slot4)
    );
    assert_eq!(
        left_stg.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot3)
    );
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Up), None);
    assert_eq!(left_stg.neighbor_slot(SplitDirection::Down), None);
    assert_eq!(
        left_stg.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot4)
    );

    // Stage at Slot2 (TR, index 1): partner is Slot4 (BR -> Full-R), opposite TL=Slot1, BL=Slot3
    let mut right_stg = SplitState::with_active_stage("stage");
    right_stg.pinned = vec!["p1".to_string(), "p2".to_string(), "p3".to_string()];
    right_stg.layout = SplitLayout::FourGrid;
    right_stg.stage_slot = 1;
    assert!(right_stg.focus_slot(SlotId::Slot1));
    right_stg.last_focused_pane = None;

    assert_eq!(right_stg.focus_next_pane().as_deref(), Some("p2")); // Slot1 -> Slot3 (skips Slot2!)
    assert_eq!(right_stg.focused_pane, SlotId::Slot3);
    assert_eq!(
        right_stg.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot4)
    );
    assert_eq!(right_stg.neighbor_slot(SplitDirection::Up), None);
    assert_eq!(right_stg.neighbor_slot(SplitDirection::Down), None);
    assert_eq!(
        right_stg.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot3)
    );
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

#[test]
fn asymmetric_ratios_across_all_split_layouts_follow_column_first_geometry() {
    let area = Rect::new(10, 5, 100, 40);
    let ratios = SplitRatios {
        col_x: 300,
        left_y: 250,
        right_y: 700,
    };

    assert_eq!(
        split_rects_for_layout_with_ratios(SplitLayout::Single, area, ratios),
        vec![area]
    );
    assert_eq!(
        split_rects_for_layout_with_ratios(SplitLayout::TwoEqual, area, ratios),
        vec![Rect::new(10, 5, 30, 40), Rect::new(40, 5, 70, 40)]
    );
    assert_eq!(
        split_rects_for_layout_with_ratios(SplitLayout::ThreeLeftOneRightTwo, area, ratios),
        vec![
            Rect::new(10, 5, 30, 40),
            Rect::new(40, 5, 70, 28),
            Rect::new(40, 33, 70, 12),
        ]
    );
    assert_eq!(
        split_rects_for_layout_with_ratios(SplitLayout::ThreeLeftTwoRightOne, area, ratios),
        vec![
            Rect::new(10, 5, 30, 10),
            Rect::new(10, 15, 30, 30),
            Rect::new(40, 5, 70, 40),
        ]
    );
    assert_eq!(
        split_rects_for_layout_with_ratios(SplitLayout::FourGrid, area, ratios),
        vec![
            Rect::new(10, 5, 30, 10),
            Rect::new(40, 5, 70, 28),
            Rect::new(10, 15, 30, 30),
            Rect::new(40, 33, 70, 12),
        ]
    );
}

#[test]
fn minimum_pane_floors_and_narrow_viewport_fallback() {
    let area = Rect::new(0, 0, 50, 20);
    let low = SplitRatios {
        col_x: 100,
        left_y: 100,
        right_y: 900,
    };
    let rects_low = split_rects_for_layout_with_ratios(SplitLayout::FourGrid, area, low);
    assert_eq!(rects_low[0].width, MIN_SPLIT_PANE_WIDTH);
    assert_eq!(rects_low[1].width, 50 - MIN_SPLIT_PANE_WIDTH);
    assert_eq!(rects_low[0].height, MIN_SPLIT_PANE_HEIGHT);
    assert_eq!(rects_low[2].height, 20 - MIN_SPLIT_PANE_HEIGHT);
    assert_eq!(rects_low[1].height, 20 - MIN_SPLIT_PANE_HEIGHT);
    assert_eq!(rects_low[3].height, MIN_SPLIT_PANE_HEIGHT);

    let high = SplitRatios {
        col_x: 900,
        left_y: 900,
        right_y: 100,
    };
    let rects_high = split_rects_for_layout_with_ratios(SplitLayout::FourGrid, area, high);
    assert_eq!(rects_high[1].width, MIN_SPLIT_PANE_WIDTH);
    assert_eq!(rects_high[2].height, MIN_SPLIT_PANE_HEIGHT);
    assert_eq!(rects_high[1].height, MIN_SPLIT_PANE_HEIGHT);

    let narrow = Rect::new(0, 0, 20, 8);
    let rects_narrow = split_rects_for_layout_with_ratios(SplitLayout::FourGrid, narrow, low);
    assert!(rects_narrow[0].width >= 1 && rects_narrow[1].width >= 1);
    assert_eq!(rects_narrow[0].width + rects_narrow[1].width, 20);
    assert!(rects_narrow[0].height >= 1 && rects_narrow[2].height >= 1);
    assert_eq!(rects_narrow[0].height + rects_narrow[2].height, 8);
    assert!(rects_narrow[1].height >= 1 && rects_narrow[3].height >= 1);
    assert_eq!(rects_narrow[1].height + rects_narrow[3].height, 8);

    let tiny = Rect::new(0, 0, 2, 2);
    let rects_tiny = split_rects_for_layout_with_ratios(SplitLayout::FourGrid, tiny, low);
    assert!(rects_tiny.iter().all(|r| r.width == 1 && r.height == 1));

    assert!(split_dividers_for_layout(SplitLayout::FourGrid, Rect::ZERO, low).is_empty());
}

#[test]
fn four_grid_demounting_preserves_custom_ratios() {
    let area = Rect::new(0, 0, 100, 40);
    let mut st = SplitState::with_active_stage("stage");
    st.pinned = vec!["p1".to_string(), "p2".to_string(), "p3".to_string()];
    st.layout = SplitLayout::FourGrid;
    st.stage_slot = 0;
    st.ratios = SplitRatios {
        col_x: 350,
        left_y: 250,
        right_y: 700,
    };
    assert!(st.focus_slot(SlotId::Slot3));
    assert!(st.is_four_grid_stage_demounted(false));

    let demounted = st.compute_split_rects(area);
    assert_eq!(demounted.len(), 3);
    assert_eq!(demounted[0].rect, Rect::new(35, 0, 65, 28));
    assert_eq!(demounted[1].rect, Rect::new(0, 0, 35, 40));
    assert_eq!(demounted[2].rect, Rect::new(35, 28, 65, 12));
    assert_eq!(
        st.ratios,
        SplitRatios {
            col_x: 350,
            left_y: 250,
            right_y: 700,
        }
    );

    assert!(st.focus_slot(SlotId::Slot1));
    assert!(!st.is_four_grid_stage_demounted(false));
    let mounted = st.compute_split_rects(area);
    assert_eq!(mounted.len(), 4);
    assert_eq!(mounted[0].rect, Rect::new(0, 0, 35, 10));
    assert_eq!(mounted[1].rect, Rect::new(35, 0, 65, 28));
    assert_eq!(mounted[2].rect, Rect::new(0, 10, 35, 30));
    assert_eq!(mounted[3].rect, Rect::new(35, 28, 65, 12));
}

#[test]
fn split_dividers_seams_and_cross_section_priority() {
    let area = Rect::new(10, 5, 100, 40);

    assert!(
        split_dividers_for_layout(SplitLayout::Single, area, SplitRatios::default()).is_empty()
    );

    let two = split_dividers_for_layout(
        SplitLayout::TwoEqual,
        area,
        SplitRatios {
            col_x: 400,
            ..SplitRatios::default()
        },
    );
    assert_eq!(
        two,
        vec![SplitDividerHit {
            kind: SplitDividerKind::Vertical,
            rect: Rect::new(49, 5, 2, 40),
        }]
    );

    let one_two = split_dividers_for_layout(
        SplitLayout::ThreeLeftOneRightTwo,
        area,
        SplitRatios {
            col_x: 400,
            left_y: 500,
            right_y: 300,
        },
    );
    assert_eq!(
        one_two,
        vec![
            SplitDividerHit {
                kind: SplitDividerKind::Vertical,
                rect: Rect::new(49, 5, 2, 40),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalRight,
                rect: Rect::new(50, 16, 60, 2),
            },
        ]
    );

    let two_one = split_dividers_for_layout(
        SplitLayout::ThreeLeftTwoRightOne,
        area,
        SplitRatios {
            col_x: 400,
            left_y: 750,
            right_y: 500,
        },
    );
    assert_eq!(
        two_one,
        vec![
            SplitDividerHit {
                kind: SplitDividerKind::Vertical,
                rect: Rect::new(49, 5, 2, 40),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalLeft,
                rect: Rect::new(10, 34, 40, 2),
            },
        ]
    );

    let aligned = split_dividers_for_layout(
        SplitLayout::FourGrid,
        area,
        SplitRatios {
            col_x: 400,
            left_y: 500,
            right_y: 500,
        },
    );
    assert_eq!(
        aligned,
        vec![
            SplitDividerHit {
                kind: SplitDividerKind::CrossSection,
                rect: Rect::new(49, 24, 2, 2),
            },
            SplitDividerHit {
                kind: SplitDividerKind::Vertical,
                rect: Rect::new(49, 5, 2, 40),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalLeft,
                rect: Rect::new(10, 24, 40, 2),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalRight,
                rect: Rect::new(50, 24, 60, 2),
            },
        ]
    );

    let st = SplitState {
        dividers: aligned,
        ..Default::default()
    };
    assert_eq!(
        st.divider_hit_test(Position::new(49, 24)).map(|h| h.kind),
        Some(SplitDividerKind::CrossSection)
    );
    assert_eq!(
        st.divider_hit_test(Position::new(50, 25)).map(|h| h.kind),
        Some(SplitDividerKind::CrossSection)
    );
    assert_eq!(
        st.divider_hit_test(Position::new(49, 10)).map(|h| h.kind),
        Some(SplitDividerKind::Vertical)
    );
    assert_eq!(
        st.divider_hit_test(Position::new(20, 24)).map(|h| h.kind),
        Some(SplitDividerKind::HorizontalLeft)
    );
    assert_eq!(
        st.divider_hit_test(Position::new(70, 25)).map(|h| h.kind),
        Some(SplitDividerKind::HorizontalRight)
    );
    assert_eq!(st.divider_hit_test(Position::new(20, 10)), None);

    let misaligned = split_dividers_for_layout(
        SplitLayout::FourGrid,
        area,
        SplitRatios {
            col_x: 400,
            left_y: 300,
            right_y: 700,
        },
    );
    assert_eq!(
        misaligned,
        vec![
            SplitDividerHit {
                kind: SplitDividerKind::Vertical,
                rect: Rect::new(49, 5, 2, 40),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalLeft,
                rect: Rect::new(10, 16, 40, 2),
            },
            SplitDividerHit {
                kind: SplitDividerKind::HorizontalRight,
                rect: Rect::new(50, 32, 60, 2),
            },
        ]
    );
}

#[test]
fn snap_row_ratio_to_neighbor_uses_exact_two_row_threshold() {
    assert_eq!(snap_row_ratio_to_neighbor(550, 500, 40), 500);
    assert_eq!(snap_row_ratio_to_neighbor(450, 500, 40), 500);
    assert_eq!(snap_row_ratio_to_neighbor(575, 500, 40), 575);
    assert_eq!(snap_row_ratio_to_neighbor(425, 500, 40), 425);
    assert_eq!(snap_row_ratio_to_neighbor(510, 500, 0), 510);
}
