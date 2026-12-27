use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

use crate::app::AppAction;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::host::{FeatureHost, FeatureRegistrationError};
use super::keybinds::{
    assert_clean_defaults, core_reserved_chords, detect_scoped_conflicts,
    verify_descriptor_collisions, verify_no_default_collisions,
};
use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, ModalFeatureComponent, NoticeKind,
    StageFeatureComponent,
};

const SIDE_QUESTION_DESC: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::SideQuestions,
    slug: "side-questions",
    name: "Side Questions",
    description: "Read-only side-question overlay modal",
    kind: FeatureKind::Modal,
    commands: &[
        FeatureCommandSpec {
            name: "btw",
            aliases: &[],
            description: "Ask a read-only side question with thread context",
        },
        FeatureCommandSpec {
            name: "ask",
            aliases: &["side"],
            description: "Ask a fresh context-free side question",
        },
    ],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "copy_answer",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["ctrl+y", "alt+c"],
            description: "Copy latest side-question answer",
        },
        FeatureKeybindSpec {
            action_id: "scroll_up",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["ctrl+u", "pageup"],
            description: "Scroll side-question body up",
        },
    ],
};

const SNAPSHOTS_DESC: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::TimeTravelSnapshots,
    slug: "snapshots",
    name: "Snapshots Timeline",
    description: "Workspace checkpoint timeline stage view",
    kind: FeatureKind::StageView,
    commands: &[FeatureCommandSpec {
        name: "snapshots",
        aliases: &["snapshot", "timeline", "rewind"],
        description: "Open workspace snapshots timeline",
    }],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "toggle_diff",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["d"],
            description: "Toggle diff preview for selected snapshot",
        },
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            default_chords: &["q", "esc"],
            description: "Close snapshots timeline",
        },
    ],
};

const RACE_DESC: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::ForkAndRace,
    slug: "race",
    name: "Fork and Race",
    description: "Multi-provider parallel race scorecard",
    kind: FeatureKind::StageView,
    commands: &[FeatureCommandSpec {
        name: "race",
        aliases: &[],
        description: "Open race scorecard",
    }],
    keybinds: &[FeatureKeybindSpec {
        action_id: "toggle_diff",
        scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
        default_chords: &["d"],
        description: "Toggle diff preview for selected racer",
    }],
};

struct StubModal {
    active: bool,
}

impl ModalFeatureComponent for StubModal {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &SIDE_QUESTION_DESC
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn close(&mut self) -> Vec<HostEffect> {
        self.active = false;
        vec![HostEffect::ClearPaneSelection, HostEffect::SyncFocusOut]
    }

    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome {
        if key.code == KeyCode::Esc {
            self.active = false;
            return FeatureEventOutcome::handled(vec![HostEffect::CloseSelf]);
        }
        if key.code == KeyCode::Enter {
            return FeatureEventOutcome::handled(vec![
                HostEffect::QueueAction(AppAction::ListSnapshots {
                    thread_id: host.active_thread_id.to_string(),
                }),
                HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "Dispatched".to_string(),
                    detail: None,
                },
            ]);
        }
        FeatureEventOutcome::unhandled()
    }

    fn on_mouse(&mut self, _mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        FeatureEventOutcome::handled_empty()
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, _host: &HostView<'_>) {
        f.render_widget(Paragraph::new("stub-modal"), area);
    }
}

struct StubStage {
    descriptor: &'static FeatureDescriptor,
    active: bool,
}

impl StageFeatureComponent for StubStage {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        self.descriptor
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn close(&mut self) -> Vec<HostEffect> {
        self.active = false;
        vec![HostEffect::ResetFocusToComposer, HostEffect::SyncFocusOut]
    }

    fn on_key(&mut self, key: KeyEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        if key.code == KeyCode::Char('q') {
            self.active = false;
            return FeatureEventOutcome::with_effect(HostEffect::CloseSelf);
        }
        FeatureEventOutcome::unhandled()
    }

    fn on_mouse(&mut self, mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            FeatureEventOutcome::with_effect(HostEffect::ClearPaneSelection)
        } else {
            FeatureEventOutcome::unhandled()
        }
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, _host: &HostView<'_>) {
        f.render_widget(Paragraph::new("stub-stage"), area);
    }
}

fn sample_host_view<'a>(theme: &'a ThemePalette, keymap: &'a Keymap) -> HostView<'a> {
    HostView {
        active_thread_id: "thread-1",
        active_is_group: false,
        active_is_terminal: false,
        is_split: false,
        stage_focused: true,
        has_active_modal: false,
        has_pane_selection: false,
        has_copyable_selection: false,
        theme,
        keymap,
        half_page_lines: 10,
        full_page_lines: 20,
        last_frame_area: Some(Rect::new(0, 0, 80, 24)),
    }
}

#[test]
fn feature_id_slug_roundtrip_and_aliases() {
    for id in FeatureId::ALL {
        assert_eq!(FeatureId::from_slug(id.slug()), Some(id));
    }

    assert_eq!(
        FeatureId::from_slug("  CONTROL-TOWER "),
        Some(FeatureId::ControlTower)
    );
    assert_eq!(
        FeatureId::from_slug("waterfall"),
        Some(FeatureId::TraceInspector)
    );
    assert_eq!(
        FeatureId::from_slug("Race_Scorecard"),
        Some(FeatureId::ForkAndRace)
    );
    assert_eq!(
        FeatureId::from_slug("rewind"),
        Some(FeatureId::TimeTravelSnapshots)
    );
    assert_eq!(FeatureId::from_slug("btw"), Some(FeatureId::SideQuestions));
    assert_eq!(FeatureId::from_slug("ask"), Some(FeatureId::SideQuestions));
    assert_eq!(FeatureId::from_slug("unknown-feature"), None);
    assert_eq!(FeatureId::from_slug("   "), None);
}

#[test]
fn key_scope_conflicts_with_matrix() {
    let scopes = [
        KeyScope::Global,
        KeyScope::Write,
        KeyScope::Manage,
        KeyScope::FeatureView(FeatureId::SideQuestions),
        KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
    ];

    for a in scopes {
        for b in scopes {
            let expected = match (a, b) {
                (KeyScope::Global, _) | (_, KeyScope::Global) => true,
                (KeyScope::Write, KeyScope::Write) | (KeyScope::Manage, KeyScope::Manage) => true,
                (KeyScope::FeatureView(x), KeyScope::FeatureView(y)) => x == y,
                _ => false,
            };
            assert_eq!(
                a.conflicts_with(b),
                expected,
                "conflict mismatch for {a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn core_default_keybinds_have_zero_collisions() {
    let core = core_reserved_chords();
    assert!(!core.is_empty());
    assert_clean_defaults(&[]);
}

#[test]
fn scoped_collision_verifier_distinguishes_scopes_and_normalizes_chords() {
    let clean = [
        (KeyScope::Write, "tab", "core:write:accept_completion"),
        (KeyScope::Manage, "tab", "core:manage:toggle_worktrees"),
        (
            KeyScope::FeatureView(FeatureId::TimeTravelSnapshots),
            "d",
            "snapshots:toggle_diff",
        ),
        (
            KeyScope::FeatureView(FeatureId::ForkAndRace),
            "d",
            "race:toggle_diff",
        ),
    ];
    assert!(verify_no_default_collisions(&clean).is_ok());

    let global_vs_feature = [
        (KeyScope::Global, "Ctrl+Shift+P", "core:global:palette"),
        (
            KeyScope::FeatureView(FeatureId::SideQuestions),
            "ctrl+shift+p",
            "side_questions:custom",
        ),
    ];
    let conflicts = detect_scoped_conflicts(&global_vs_feature);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].normalized_chord, "ctrl+shift+p");

    let same_view_dup = [
        (
            KeyScope::FeatureView(FeatureId::ForkAndRace),
            "Control+Y",
            "race:first",
        ),
        (
            KeyScope::FeatureView(FeatureId::ForkAndRace),
            "ctrl+y",
            "race:second",
        ),
    ];
    let same_view_conflicts = detect_scoped_conflicts(&same_view_dup);
    assert_eq!(same_view_conflicts.len(), 1);
    assert_eq!(same_view_conflicts[0].normalized_chord, "ctrl+y");
}

#[test]
fn descriptor_collision_check_allows_scoped_feature_keys_and_catches_global_clash() {
    assert_clean_defaults(&[&SIDE_QUESTION_DESC, &SNAPSHOTS_DESC, &RACE_DESC]);

    const CLASH_DESC: FeatureDescriptor = FeatureDescriptor {
        id: FeatureId::ControlTower,
        slug: "tower",
        name: "Control Tower",
        description: "Test clash descriptor",
        kind: FeatureKind::StageView,
        commands: &[],
        keybinds: &[FeatureKeybindSpec {
            action_id: "bad_global_override",
            scope: KeyScope::FeatureView(FeatureId::ControlTower),
            default_chords: &["ctrl+shift+p"],
            description: "Clashes with global command palette",
        }],
    };

    let err = verify_descriptor_collisions(&[&CLASH_DESC]).unwrap_err();
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].normalized_chord, "ctrl+shift+p");
    assert_eq!(err[0].first_scope, KeyScope::Global);
}

#[test]
fn feature_host_registration_lookup_and_routing() {
    let mut host = FeatureHost::new();
    host.register_modal(Box::new(StubModal { active: true }))
        .expect("modal registers");
    host.register_stage(Box::new(StubStage {
        descriptor: &SNAPSHOTS_DESC,
        active: true,
    }))
    .expect("stage registers");

    assert!(matches!(
        host.register_modal(Box::new(StubModal { active: false })),
        Err(FeatureRegistrationError::DuplicateComponent(
            FeatureId::SideQuestions
        ))
    ));

    assert!(matches!(
        host.register_stage(Box::new(StubStage {
            descriptor: &SIDE_QUESTION_DESC,
            active: false,
        })),
        Err(FeatureRegistrationError::KindMismatch {
            id: FeatureId::SideQuestions,
            expected: FeatureKind::StageView,
            actual: FeatureKind::Modal,
        })
    ));

    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.find_by_slug("/side-questions").map(|d| d.id),
        Some(FeatureId::SideQuestions)
    );
    assert_eq!(
        host.find_by_slug("rewind").map(|d| d.id),
        Some(FeatureId::TimeTravelSnapshots)
    );
    assert_eq!(
        host.resolve_command(":ask").map(|(d, c)| (d.id, c.name)),
        Some((FeatureId::SideQuestions, "ask"))
    );
    assert_eq!(
        host.resolve_command("/side").map(|(d, c)| (d.id, c.name)),
        Some((FeatureId::SideQuestions, "ask"))
    );
    assert_eq!(
        host.resolve_command("timeline")
            .map(|(d, c)| (d.id, c.name)),
        Some((FeatureId::TimeTravelSnapshots, "snapshots"))
    );
    assert_eq!(host.command_specs().len(), 3);

    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = sample_host_view(&theme, &keymap);

    assert!(host.has_active_modal());
    assert!(host.has_active_stage());

    let (modal_id, modal_outcome) = host
        .dispatch_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &view)
        .expect("active modal receives key");
    assert_eq!(modal_id, FeatureId::SideQuestions);
    assert!(modal_outcome.handled);
    assert_eq!(modal_outcome.effects.len(), 2);

    let (mouse_id, mouse_outcome) = host
        .dispatch_modal_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 7,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
            &view,
        )
        .expect("active modal receives mouse");
    assert_eq!(mouse_id, FeatureId::SideQuestions);
    assert!(mouse_outcome.handled);

    let (stage_id, stage_mouse) = host
        .dispatch_stage_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 12,
                row: 6,
                modifiers: KeyModifiers::NONE,
            },
            &view,
        )
        .expect("active stage receives mouse");
    assert_eq!(stage_id, FeatureId::TimeTravelSnapshots);
    assert_eq!(stage_mouse.effects, vec![HostEffect::ClearPaneSelection]);

    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            assert_eq!(
                host.render_active_stage(f, area, &view),
                Some(FeatureId::TimeTravelSnapshots)
            );
            assert_eq!(
                host.render_active_modal(f, area, &view),
                Some(FeatureId::SideQuestions)
            );
        })
        .unwrap();

    let close_modal_effects = host.close_active_modal();
    assert_eq!(
        close_modal_effects,
        vec![HostEffect::ClearPaneSelection, HostEffect::SyncFocusOut]
    );
    assert!(!host.has_active_modal());

    let (stage_key_id, stage_outcome) = host
        .dispatch_stage_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE), &view)
        .expect("active stage receives key");
    assert_eq!(stage_key_id, FeatureId::TimeTravelSnapshots);
    assert_eq!(stage_outcome.effects, vec![HostEffect::CloseSelf]);
    assert!(!host.has_active_stage());
}

#[test]
fn feature_host_close_all_collects_effects_from_active_components() {
    let mut host = FeatureHost::new();
    host.register_modal(Box::new(StubModal { active: true }))
        .unwrap();
    host.register_stage(Box::new(StubStage {
        descriptor: &SNAPSHOTS_DESC,
        active: true,
    }))
    .unwrap();

    let effects = host.close_all();
    assert_eq!(
        effects,
        vec![
            HostEffect::ClearPaneSelection,
            HostEffect::SyncFocusOut,
            HostEffect::ResetFocusToComposer,
            HostEffect::SyncFocusOut,
        ]
    );
    assert!(!host.has_active_modal());
    assert!(!host.has_active_stage());
}

#[test]
fn builtin_features_register_with_zero_keybind_collisions() {
    let pilot = FeatureHost::with_pilot_features();
    assert_eq!(pilot.descriptors().len(), 2);

    let host = FeatureHost::with_builtin_features();
    assert_eq!(host.descriptors().len(), 5);
    for id in FeatureId::ALL {
        assert!(
            host.descriptor(id).is_some(),
            "missing descriptor for {id:?}"
        );
    }
    for cmd in [
        "btw",
        "ask",
        "snapshots",
        "checkpoint",
        "race",
        "tower",
        "trace",
    ] {
        assert!(
            host.resolve_command(cmd).is_some(),
            "missing command resolution for '{cmd}'"
        );
    }
    assert!(
        host.verify_keybinds().is_ok(),
        "built-in feature descriptors must have zero scoped keybind collisions: {:?}",
        host.verify_keybinds()
    );
}
