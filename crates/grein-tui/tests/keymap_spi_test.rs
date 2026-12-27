use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_tui::keymap::provider::{LinuxKeymapProvider, MacOsKeymapProvider};
use grein_tui::keymap::{
    available_providers, resolve_provider, BindableAction, KeyChord, Keymap, KeymapPreset,
    KeymapProfileProvider,
};

fn assert_send_sync<T: Send + Sync + ?Sized>() {}

struct MockKeymapProvider {
    preset: KeymapPreset,
    bindings: Vec<(BindableAction, Vec<KeyChord>)>,
}

impl KeymapProfileProvider for MockKeymapProvider {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn display_name(&self) -> &'static str {
        "Mock Custom Profile"
    }

    fn preset_kind(&self) -> KeymapPreset {
        self.preset
    }

    fn default_bindings(&self) -> Vec<(BindableAction, Vec<KeyChord>)> {
        self.bindings.clone()
    }
}

#[test]
fn spi_trait_is_object_safe_and_send_sync() {
    assert_send_sync::<dyn KeymapProfileProvider>();
    let linux: Box<dyn KeymapProfileProvider> = Box::new(LinuxKeymapProvider);
    let macos: Box<dyn KeymapProfileProvider> = Box::new(MacOsKeymapProvider);
    assert_eq!(linux.id(), "linux");
    assert_eq!(macos.id(), "macos");
}

#[test]
fn leaf_providers_expose_expected_metadata_and_defaults() {
    let linux = LinuxKeymapProvider;
    assert_eq!(linux.id(), "linux");
    assert!(!linux.display_name().trim().is_empty());
    assert_eq!(linux.preset_kind(), KeymapPreset::Standard);
    let linux_map: BTreeMap<_, _> = linux.default_bindings().into_iter().collect();
    assert_eq!(
        linux_map.get(&BindableAction::EnterManageMode),
        Some(&vec![KeyChord::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL
        )])
    );
    assert_eq!(linux_map.get(&BindableAction::ToggleZoom), None);
    assert_eq!(
        linux_map.get(&BindableAction::CommandPalette),
        Some(&vec![
            KeyChord::new(
                KeyCode::Char('p'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ),
            KeyChord::new(KeyCode::Char('p'), KeyModifiers::ALT),
        ])
    );

    let macos = MacOsKeymapProvider;
    assert_eq!(macos.id(), "macos");
    assert!(!macos.display_name().trim().is_empty());
    assert_eq!(macos.preset_kind(), KeymapPreset::MacOs);
    let macos_map: BTreeMap<_, _> = macos.default_bindings().into_iter().collect();
    assert_eq!(
        macos_map.get(&BindableAction::EnterManageMode),
        Some(&vec![KeyChord::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL
        )])
    );
}

#[test]
fn available_providers_lists_linux_and_macos() {
    let providers = available_providers();
    assert_eq!(providers.len(), 2);

    let ids: Vec<&str> = providers.iter().map(|p| p.id()).collect();
    assert!(ids.contains(&"linux"));
    assert!(ids.contains(&"macos"));

    let presets: Vec<KeymapPreset> = providers.iter().map(|p| p.preset_kind()).collect();
    assert!(presets.contains(&KeymapPreset::Standard));
    assert!(presets.contains(&KeymapPreset::MacOs));

    for provider in &providers {
        assert!(!provider.display_name().trim().is_empty());
        assert!(!provider.default_bindings().is_empty());
    }
}

#[test]
fn resolve_provider_handles_explicit_auto_none_and_unknown_fallbacks() {
    for spec in ["macos", "MACOS", " mac ", "leader"] {
        let p = resolve_provider(Some(spec));
        assert_eq!(p.id(), "macos", "failed for spec {spec}");
        assert_eq!(p.preset_kind(), KeymapPreset::MacOs);
    }

    for spec in ["linux", "LINUX", " standard ", "default"] {
        let p = resolve_provider(Some(spec));
        assert_eq!(p.id(), "linux", "failed for spec {spec}");
        assert_eq!(p.preset_kind(), KeymapPreset::Standard);
    }

    let expected_os_id = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let expected_os_preset = if cfg!(target_os = "macos") {
        KeymapPreset::MacOs
    } else {
        KeymapPreset::Standard
    };

    for auto_spec in [
        None,
        Some("auto"),
        Some("AUTO"),
        Some(" "),
        Some("unknown-os"),
    ] {
        let p = resolve_provider(auto_spec);
        assert_eq!(p.id(), expected_os_id, "failed for {auto_spec:?}");
        assert_eq!(p.preset_kind(), expected_os_preset);
    }

    assert_eq!(KeymapPreset::platform_default(), expected_os_preset);
}

#[test]
fn keymap_from_provider_accepts_mock_provider_and_overrides_defaults() {
    let mock = MockKeymapProvider {
        preset: KeymapPreset::MacOs,
        bindings: vec![
            (
                BindableAction::EnterManageMode,
                vec![KeyChord::parse("ctrl+space").unwrap()],
            ),
            (
                BindableAction::Help,
                vec![
                    KeyChord::parse("f1").unwrap(),
                    KeyChord::parse("?").unwrap(),
                    KeyChord::parse("f1").unwrap(), // duplicate should be deduped
                ],
            ),
            (
                BindableAction::Quit,
                vec![KeyChord::parse("ctrl+q").unwrap()],
            ),
            (BindableAction::ToggleZoom, vec![]), // explicitly empty => unbound
        ],
    };

    let mut km = Keymap::from_provider(&mock);
    assert_eq!(km.preset, KeymapPreset::MacOs);
    assert!(km.custom_entries().is_empty());
    assert!(km.is_default_chords(BindableAction::EnterManageMode));
    assert!(km.is_default_chords(BindableAction::Help));

    // Mock bindings active
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL)),
        Some(BindableAction::EnterManageMode)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE)),
        Some(BindableAction::Help)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT)),
        Some(BindableAction::Help)
    );
    assert_eq!(
        km.chords_for(BindableAction::Help),
        &[
            KeyChord::parse("f1").unwrap(),
            KeyChord::parse("?").unwrap()
        ]
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
        Some(BindableAction::Quit)
    );

    // Standard defaults omitted by the mock provider are NOT active
    assert_eq!(
        km.match_write_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)),
        None
    );
    assert!(km.chords_for(BindableAction::ToggleZoom).is_empty());

    // Customizing a binding and resetting it restores the provider's default
    km.bind(BindableAction::Help, "f5").unwrap();
    assert!(!km.is_default_chords(BindableAction::Help));
    assert_eq!(
        km.custom_entries(),
        vec![(BindableAction::Help, "F5".to_string())]
    );

    km.unbind(BindableAction::Help);
    assert!(km.is_default_chords(BindableAction::Help));
    assert!(km.custom_entries().is_empty());
    assert_eq!(
        km.chords_for(BindableAction::Help),
        &[
            KeyChord::parse("f1").unwrap(),
            KeyChord::parse("?").unwrap()
        ]
    );
}

#[test]
fn backwards_compatible_constructors_remain_consistent_with_providers() {
    let default_km = Keymap::default();
    let std_km = Keymap::with_preset(KeymapPreset::Standard);
    let linux_km = Keymap::from_provider(&LinuxKeymapProvider);
    assert_eq!(default_km, std_km);
    assert_eq!(std_km, linux_km);
    assert_eq!(default_km.preset, KeymapPreset::Standard);

    let mac_km = Keymap::with_preset(KeymapPreset::MacOs);
    let mac_provider_km = Keymap::from_provider(&MacOsKeymapProvider);
    assert_eq!(mac_km, mac_provider_km);
    assert_eq!(mac_km.preset, KeymapPreset::MacOs);

    let mut prefs = BTreeMap::new();
    prefs.insert("preset".to_string(), "macos".to_string());
    prefs.insert("help".to_string(), "f1".to_string());
    let from_prefs = Keymap::from_prefs(&prefs);
    assert_eq!(from_prefs.preset, KeymapPreset::MacOs);
    assert_eq!(from_prefs.display_for(BindableAction::Help), "F1");
}
