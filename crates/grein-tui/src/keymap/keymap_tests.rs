use super::*;

#[test]
fn from_event_rejects_super_hyper_meta_and_preserves_normalize_flags() {
    let shift_up = KeyChord::new(KeyCode::Up, KeyModifiers::SHIFT);
    let plain_tab = KeyChord::new(KeyCode::Tab, KeyModifiers::NONE);
    let backtab = KeyChord::new(KeyCode::BackTab, KeyModifiers::NONE);
    let upper_a = KeyChord::new(KeyCode::Char('A'), KeyModifiers::NONE);

    for extra in [KeyModifiers::SUPER, KeyModifiers::HYPER, KeyModifiers::META] {
        let mod_shift_up = KeyEvent::new(KeyCode::Up, extra | KeyModifiers::SHIFT);
        assert_eq!(KeyChord::from_event(mod_shift_up), None);
        assert!(!shift_up.matches(mod_shift_up));
        assert_ne!(
            KeyChord::new(KeyCode::Up, extra | KeyModifiers::SHIFT),
            shift_up
        );

        let mod_tab = KeyEvent::new(KeyCode::Tab, extra);
        assert_eq!(KeyChord::from_event(mod_tab), None);
        assert!(!plain_tab.matches(mod_tab));
        assert_ne!(KeyChord::new(KeyCode::Tab, extra), plain_tab);

        let mod_shift_tab = KeyEvent::new(KeyCode::Tab, extra | KeyModifiers::SHIFT);
        assert_eq!(KeyChord::from_event(mod_shift_tab), None);
        assert!(!backtab.matches(mod_shift_tab));
        assert_ne!(
            KeyChord::new(KeyCode::Tab, extra | KeyModifiers::SHIFT),
            backtab
        );

        let mod_shift_a = KeyEvent::new(KeyCode::Char('a'), extra | KeyModifiers::SHIFT);
        assert_eq!(KeyChord::from_event(mod_shift_a), None);
        assert!(!upper_a.matches(mod_shift_a));
        assert_ne!(
            KeyChord::new(KeyCode::Char('a'), extra | KeyModifiers::SHIFT),
            upper_a
        );
    }
}

#[test]
fn from_event_preserves_shift_chars_tab_and_altgr() {
    assert_eq!(
        KeyChord::from_event(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::SHIFT)),
        Some(KeyChord {
            code: KeyCode::Char('A'),
            modifiers: KeyModifiers::NONE,
        })
    );
    assert_eq!(
        KeyChord::from_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
        Some(KeyChord {
            code: KeyCode::BackTab,
            modifiers: KeyModifiers::NONE,
        })
    );
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    assert_eq!(
        KeyChord::from_event(KeyEvent::new(KeyCode::Char('@'), altgr)),
        Some(KeyChord {
            code: KeyCode::Char('@'),
            modifiers: altgr,
        })
    );
    assert_eq!(
        KeyChord::from_event(KeyEvent::new(
            KeyCode::Char('{'),
            altgr | KeyModifiers::SHIFT
        )),
        Some(KeyChord {
            code: KeyCode::Char('{'),
            modifiers: altgr | KeyModifiers::SHIFT,
        })
    );
}

#[test]
fn from_prefs_with_default_reads_preset_first_and_ignores_invalid() {
    let mut map = BTreeMap::new();
    map.insert("preset".to_string(), "macos".to_string());
    map.insert("help".to_string(), "f1".to_string());
    let km = Keymap::from_prefs(&map);
    assert_eq!(km.preset, KeymapPreset::MacOs);
    assert_eq!(km.display_for(BindableAction::Help), "F1");
    assert!(km
        .custom_entries()
        .iter()
        .all(|(a, _)| *a == BindableAction::Help));

    let slice = [("preset".to_string(), "invalid_val".to_string())];
    assert_eq!(
        Keymap::from_prefs_with_default(&slice[..], KeymapPreset::MacOs).preset,
        KeymapPreset::MacOs
    );
    assert_eq!(
        Keymap::from_prefs_with_default(&slice[..], KeymapPreset::Standard).preset,
        KeymapPreset::Standard
    );
}

#[test]
fn toggle_cards_defaults_to_ctrl_o() {
    let km = Keymap::default();
    assert_eq!(
        BindableAction::ToggleCards.default_chords(),
        vec![KeyChord::new(KeyCode::Char('o'), KeyModifiers::CONTROL)]
    );
    assert_eq!(km.display_for(BindableAction::ToggleCards), "Ctrl+O");
    assert_eq!(km.canonical_for(BindableAction::ToggleCards), "ctrl+o");
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
        Some(BindableAction::ToggleCards)
    );
}

#[test]
fn shifted_punctuation_matches_unmodified_punctuation_binding() {
    let question = KeyChord::parse("?").unwrap();
    assert!(question.matches(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT)));
    assert!(question.matches(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)));

    let bang = KeyChord::parse("!").unwrap();
    assert!(bang.matches(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::SHIFT)));

    let mut km = Keymap::default();
    km.bind(BindableAction::Help, "?").unwrap();
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT)),
        Some(BindableAction::Help)
    );
}

#[test]
fn palette_and_quick_switch_multi_chord_defaults_bind_and_unbind_cleanly() {
    let mut km = Keymap::default();

    let expected_palette = vec![
        KeyChord::new(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        KeyChord::new(KeyCode::Char('p'), KeyModifiers::ALT),
    ];
    let expected_quick_switch = vec![
        KeyChord::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        KeyChord::new(KeyCode::Char('o'), KeyModifiers::ALT),
    ];

    assert_eq!(
        BindableAction::CommandPalette.default_chords(),
        expected_palette
    );
    assert_eq!(
        BindableAction::QuickSwitch.default_chords(),
        expected_quick_switch
    );
    assert_eq!(
        km.chords_for(BindableAction::CommandPalette),
        expected_palette.as_slice()
    );
    assert_eq!(
        km.chords_for(BindableAction::QuickSwitch),
        expected_quick_switch.as_slice()
    );

    assert_eq!(
        km.match_write_key(KeyEvent::new(
            KeyCode::Char('P'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )),
        Some(BindableAction::CommandPalette)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT)),
        Some(BindableAction::CommandPalette)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(
            KeyCode::Char('O'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )),
        Some(BindableAction::QuickSwitch)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::ALT)),
        Some(BindableAction::QuickSwitch)
    );

    km.bind(BindableAction::CommandPalette, "ctrl+p").unwrap();
    km.bind(BindableAction::QuickSwitch, "ctrl+k").unwrap();
    assert_eq!(
        km.chords_for(BindableAction::CommandPalette),
        &[KeyChord::new(KeyCode::Char('p'), KeyModifiers::CONTROL)]
    );
    assert_eq!(
        km.chords_for(BindableAction::QuickSwitch),
        &[KeyChord::new(KeyCode::Char('k'), KeyModifiers::CONTROL)]
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT)),
        None
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::ALT)),
        None
    );

    km.unbind(BindableAction::CommandPalette);
    km.unbind(BindableAction::QuickSwitch);
    assert_eq!(
        km.chords_for(BindableAction::CommandPalette),
        expected_palette.as_slice()
    );
    assert_eq!(
        km.chords_for(BindableAction::QuickSwitch),
        expected_quick_switch.as_slice()
    );
}
