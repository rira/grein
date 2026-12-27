use super::*;
use std::collections::BTreeSet;

#[test]
fn ordered_color_fields_covers_all_theme_color_fields_without_duplicates() {
    let ordered = ordered_color_fields();
    assert_eq!(ordered[0].0, "user_text");
    assert_eq!(ordered[1].0, "inline_code");
    assert_eq!(ordered[2].0, "code_comment");
    let ordered_names: BTreeSet<&str> = ordered.iter().map(|(k, _)| *k).collect();
    let all_names: BTreeSet<&str> = THEME_TOKEN_SPECS.iter().map(|s| s.key).collect();
    assert_eq!(ordered.len(), ordered_names.len());
    assert_eq!(ordered_names, all_names);
}

#[test]
fn matrix_preset_round_trips_and_has_crisp_green_contrast() {
    assert_eq!(ThemePreset::all().len(), 19);
    assert!(ThemePreset::all().contains(&ThemePreset::Matrix));
    assert_eq!(ThemePreset::Matrix.as_str(), "matrix");
    assert_eq!(ThemePreset::Matrix.display_name(), "Matrix");
    assert_eq!(ThemePreset::Matrix.tone(), ThemeTone::Dark);
    assert_eq!(ThemePreset::from_str("matrix"), Some(ThemePreset::Matrix));

    let palette = ThemePalette::from_preset(ThemePreset::Matrix);
    assert_eq!(palette.bg, Color::Rgb(0x04, 0x08, 0x04));
    assert_eq!(palette.panel_bg, Color::Rgb(0x07, 0x11, 0x07));
    assert_eq!(palette.text, Color::Rgb(0x39, 0xff, 0x6a));
    assert_eq!(palette.accent, Color::Rgb(0x00, 0xff, 0x41));
    assert_eq!(palette.inline_code_bg, Color::Reset);

    fn rel_lum(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            panic!("expected rgb color");
        };
        let chan = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * chan(r) + 0.7152 * chan(g) + 0.0722 * chan(b)
    }
    fn contrast(a: Color, b: Color) -> f64 {
        let (hi, lo) = (rel_lum(a).max(rel_lum(b)), rel_lum(a).min(rel_lum(b)));
        (hi + 0.05) / (lo + 0.05)
    }
    assert!(contrast(palette.text, palette.bg) >= 10.0);
    assert!(contrast(palette.text, palette.panel_bg) >= 10.0);
    assert!(contrast(palette.accent, palette.bg) >= 10.0);
}
