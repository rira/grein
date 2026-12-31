use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::CoreError;
use crate::port::outbound::SettingsCodec;

use super::helpers::detect_format;
use super::{
    JsonSettingsCodec, SectionPatch, SettingsFormat, SettingsPatch, SettingsSnapshot,
    TomlSettingsCodec,
};

const CANONICAL_SETTINGS_TOML: &str = r##"
# grein configuration
version = 1

[theme]
name = "gruvbox-dark"
accent = "#fabd2f"

[ui]
tool_approval_policy = "safe"
mouse_capture = true
max_tabs = 8
scale = 1.25

[chrome]
compact_hints = false
show_git_branch = true

[workspace_worktree_roots]
"/Users/alice/dev/repo" = "/tmp/worktrees"
"##;

const CANONICAL_WRAPPED_SETTINGS_JSON: &str = r##"{
  "version": 1,
  "preferences": {
    "theme": {
      "name": "nord",
      "accent": "#88c0d0",
      "bg": null
    },
    "ui": {
      "tool_approval_policy": "ask",
      "mouse_capture": false,
      "max_tabs": 12
    },
    "chrome": null
  }
}"##;

const CANONICAL_FLAT_SETTINGS_JSON: &str = r#"{
  "version": 2,
  "theme": {
    "name": "catppuccin"
  },
  "ui": null
}"#;

mod toml_settings_codec {
    use super::*;

    #[test]
    fn decodes_canonical_multi_section_toml_scalars_and_quoted_keys() {
        let patch = TomlSettingsCodec
            .decode(CANONICAL_SETTINGS_TOML)
            .expect("decode canonical TOML");

        assert_eq!(patch.version, 1);
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("gruvbox-dark".into())),
                ("accent".into(), Some("#fabd2f".into())),
            ])))
        );
        assert_eq!(
            patch.preferences.get("ui"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("tool_approval_policy".into(), Some("safe".into())),
                ("mouse_capture".into(), Some("true".into())),
                ("max_tabs".into(), Some("8".into())),
                ("scale".into(), Some("1.25".into())),
            ])))
        );
        assert_eq!(
            patch.preferences.get("chrome"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("compact_hints".into(), Some("false".into())),
                ("show_git_branch".into(), Some("true".into())),
            ])))
        );
        assert_eq!(
            patch.preferences.get("workspace_worktree_roots"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "/Users/alice/dev/repo".into(),
                Some("/tmp/worktrees".into()),
            )])))
        );
    }

    #[test]
    fn flattens_nested_subtables_within_a_section() {
        let raw = r#"
[keybinding.leader]
quit = "q"
help = "?"
"#;

        let patch = TomlSettingsCodec
            .decode(raw)
            .expect("decode nested subtable");

        assert_eq!(
            patch.preferences.get("keybinding"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("leader.quit".into(), Some("q".into())),
                ("leader.help".into(), Some("?".into())),
            ])))
        );
    }

    #[test]
    fn decodes_key_level_section_level_inline_and_empty_section_resets() {
        let raw = r#"
version = 1
chrome = null

[theme]
accent = null # trailing comment
bg = null
name = "default"

[ui]
nested = { a = null, b = "kept" }

[keybinding]
"#;

        let patch = TomlSettingsCodec
            .decode(raw)
            .expect("decode null reset forms");

        assert_eq!(
            patch.preferences.get("chrome"),
            Some(&SectionPatch::ResetToDefault)
        );
        assert_eq!(
            patch.preferences.get("keybinding"),
            Some(&SectionPatch::ResetToDefault)
        );
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("accent".into(), None),
                ("bg".into(), None),
                ("name".into(), Some("default".into())),
            ])))
        );
        assert_eq!(
            patch.preferences.get("ui"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("nested.a".into(), None),
                ("nested.b".into(), Some("kept".into())),
            ])))
        );
    }

    #[test]
    fn does_not_rewrite_null_text_inside_strings_multiline_strings_or_comments() {
        let raw = r#"
[theme]
basic = "a = null"
literal = 'b = null'
multi_basic = """
k = null
"""
multi_literal = '''
m = null
'''
# commented = null
"#;

        let patch = TomlSettingsCodec
            .decode(raw)
            .expect("preserve literal null strings");

        let SectionPatch::Entries(entries) = patch.preferences.get("theme").expect("theme section")
        else {
            panic!("expected Entries");
        };
        assert_eq!(entries.get("basic"), Some(&Some("a = null".into())));
        assert_eq!(entries.get("literal"), Some(&Some("b = null".into())));
        assert_eq!(entries.get("multi_basic"), Some(&Some("k = null\n".into())));
        assert_eq!(
            entries.get("multi_literal"),
            Some(&Some("m = null\n".into()))
        );
    }

    #[test]
    fn preserves_raw_signed_and_scientific_numbers_without_mangling_radix_literals() {
        let raw = r#"
version = 1

[ui]
plus_int = +42
sci_pos = 1e6
sci_neg = -2.5E-3
underscored_sci = 1_000e2
hex_val = 0x10
oct_val = 0o10
bin_val = 0b10
"#;

        let patch = TomlSettingsCodec
            .decode(raw)
            .expect("decode raw number forms");

        let SectionPatch::Entries(entries) = patch.preferences.get("ui").expect("ui section")
        else {
            panic!("expected Entries");
        };
        assert_eq!(entries.get("plus_int"), Some(&Some("+42".into())));
        assert_eq!(entries.get("sci_pos"), Some(&Some("1e6".into())));
        assert_eq!(entries.get("sci_neg"), Some(&Some("-2.5E-3".into())));
        assert_eq!(entries.get("underscored_sci"), Some(&Some("1000e2".into())));
        assert_eq!(entries.get("hex_val"), Some(&Some("16".into())));
        assert_eq!(entries.get("oct_val"), Some(&Some("8".into())));
        assert_eq!(entries.get("bin_val"), Some(&Some("2".into())));
    }

    #[test]
    fn strips_utf8_bom_and_defaults_version_to_one() {
        let raw = "\u{feff}[theme]\nname = \"nord\"\n";

        let patch = TomlSettingsCodec.decode(raw).expect("decode BOM TOML");

        assert_eq!(patch.version, 1);
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "name".into(),
                Some("nord".into()),
            )])))
        );
    }

    #[test]
    fn encodes_and_roundtrips_escaped_keys_values_and_control_chars() {
        let snapshot = SettingsSnapshot {
            version: 1,
            preferences: BTreeMap::from([
                (
                    "theme".into(),
                    BTreeMap::from([
                        (
                            "name".into(),
                            "line1\nline2\t\"quoted\"\\slash\u{0007}".into(),
                        ),
                        ("key with space".into(), "val".into()),
                    ]),
                ),
                ("empty_ignored".into(), BTreeMap::new()),
            ]),
        };

        let encoded = TomlSettingsCodec
            .encode(&snapshot)
            .expect("encode snapshot");

        assert!(encoded.starts_with("# grein configuration\nversion = 1\n"));
        assert!(!encoded.contains("[empty_ignored]"));
        assert!(encoded.contains("\\u0007"));
        assert!(encoded.contains("\"key with space\""));

        let decoded = TomlSettingsCodec.decode(&encoded).expect("decode encoded");
        assert_eq!(decoded.version, 1);
        assert_eq!(
            decoded.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                (
                    "name".into(),
                    Some("line1\nline2\t\"quoted\"\\slash\u{0007}".into()),
                ),
                ("key with space".into(), Some("val".into())),
            ])))
        );
    }

    #[test]
    fn encodes_single_section_trimming_section_name() {
        let entries = BTreeMap::from([("name".into(), "nord".into())]);
        let rendered = TomlSettingsCodec
            .encode_section(" theme ", &entries)
            .expect("encode section");
        assert_eq!(rendered, "[theme]\nname = \"nord\"\n");
    }

    #[test]
    fn encode_section_rejects_blank_section_name() {
        let entries = BTreeMap::from([("name".into(), "nord".into())]);
        let err = TomlSettingsCodec
            .encode_section("   ", &entries)
            .expect_err("blank section must fail");
        assert!(matches!(err, CoreError::Validation(_)));
    }

    #[test]
    fn rejects_top_level_scalar_outside_section() {
        let err = TomlSettingsCodec
            .decode("stray = \"top-level\"\n")
            .expect_err("top-level scalar must fail");
        assert!(matches!(err, CoreError::Validation(_)));
    }

    #[test]
    fn rejects_invalid_version_types_and_negative_values() {
        for bad in ["version = -1\n", "version = \"1\"\n", "version = 1.5\n"] {
            let err = TomlSettingsCodec
                .decode(bad)
                .expect_err(&format!("invalid version must fail: {bad}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_empty_keys_empty_sections_and_nested_empty_tables() {
        for bad in [
            "[theme]\n\"\" = \"empty-key\"\n",
            "[\"\"]\na = \"b\"\n",
            "[ui.empty]\n",
        ] {
            let err = TomlSettingsCodec
                .decode(bad)
                .expect_err(&format!("empty key/table must fail: {bad}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_unsupported_toml_array_and_datetime_values() {
        for bad in ["[ui]\narr = [1, 2]\n", "[ui]\nts = 2026-01-01T00:00:00Z\n"] {
            let err = TomlSettingsCodec
                .decode(bad)
                .expect_err(&format!("unsupported TOML value must fail: {bad}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_malformed_toml_syntax() {
        let err = TomlSettingsCodec
            .decode("[unclosed\n")
            .expect_err("malformed TOML must fail");
        assert!(matches!(err, CoreError::Validation(_)));
    }
}

mod toml_theme_codec {
    use super::*;

    #[test]
    fn extracts_only_theme_section_from_full_settings_toml() {
        let patch = TomlSettingsCodec
            .decode_theme(CANONICAL_SETTINGS_TOML)
            .expect("decode theme from full TOML");

        assert_eq!(patch.preferences.len(), 1);
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("gruvbox-dark".into())),
                ("accent".into(), Some("#fabd2f".into())),
            ])))
        );
    }

    #[test]
    fn decodes_bare_root_theme_keys_into_theme_section() {
        let raw = r##"
version = 1
name = "gruvbox"
accent = "#fabd2f"
bg = null
"##;

        let patch = TomlSettingsCodec
            .decode_theme(raw)
            .expect("decode bare theme TOML");

        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("gruvbox".into())),
                ("accent".into(), Some("#fabd2f".into())),
                ("bg".into(), None),
            ])))
        );
    }

    #[test]
    fn decodes_empty_theme_section_and_theme_null_as_reset_to_default() {
        let from_empty = TomlSettingsCodec
            .decode_theme("[theme]\n")
            .expect("decode empty [theme]");
        let from_null = TomlSettingsCodec
            .decode_theme("theme = null\n")
            .expect("decode theme = null");

        assert_eq!(
            from_empty.preferences.get("theme"),
            Some(&SectionPatch::ResetToDefault)
        );
        assert_eq!(
            from_null.preferences.get("theme"),
            Some(&SectionPatch::ResetToDefault)
        );
    }

    #[test]
    fn rejects_invalid_theme_toml_payloads() {
        for bad in [
            "[ui]\nmouse_capture = true\n",
            "version = 1\n",
            "stray = \"x\"\n[theme]\nname = \"nord\"\n",
        ] {
            let err = TomlSettingsCodec
                .decode_theme(bad)
                .expect_err(&format!("expected theme TOML error for:\n{bad}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }
}

mod json_settings_and_theme_codec {
    use super::*;

    #[test]
    fn decodes_canonical_wrapped_settings_json() {
        let patch = JsonSettingsCodec
            .decode(CANONICAL_WRAPPED_SETTINGS_JSON)
            .expect("decode wrapped JSON");

        assert_eq!(patch.version, 1);
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("nord".into())),
                ("accent".into(), Some("#88c0d0".into())),
                ("bg".into(), None),
            ])))
        );
        assert_eq!(
            patch.preferences.get("ui"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("tool_approval_policy".into(), Some("ask".into())),
                ("mouse_capture".into(), Some("false".into())),
                ("max_tabs".into(), Some("12".into())),
            ])))
        );
        assert_eq!(
            patch.preferences.get("chrome"),
            Some(&SectionPatch::ResetToDefault)
        );
    }

    #[test]
    fn decodes_canonical_flat_section_map_json() {
        let patch = JsonSettingsCodec
            .decode(CANONICAL_FLAT_SETTINGS_JSON)
            .expect("decode flat JSON");

        assert_eq!(patch.version, 2);
        assert_eq!(
            patch.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "name".into(),
                Some("catppuccin".into()),
            )])))
        );
        assert_eq!(
            patch.preferences.get("ui"),
            Some(&SectionPatch::ResetToDefault)
        );
    }

    #[test]
    fn encodes_multi_section_snapshot_json_and_roundtrips() {
        let snapshot = SettingsSnapshot {
            version: 1,
            preferences: BTreeMap::from([
                (
                    "theme".into(),
                    BTreeMap::from([("name".into(), "nord".into())]),
                ),
                (
                    "ui".into(),
                    BTreeMap::from([("mouse_capture".into(), "true".into())]),
                ),
            ]),
        };

        let encoded = JsonSettingsCodec
            .encode(&snapshot)
            .expect("encode multi-section JSON");

        assert!(encoded.ends_with('\n'));
        let val: Value = serde_json::from_str(&encoded).expect("valid JSON");
        assert_eq!(val["version"], 1);
        assert_eq!(val["preferences"]["theme"]["name"], "nord");
        assert_eq!(val["preferences"]["ui"]["mouse_capture"], "true");

        let roundtrip = JsonSettingsCodec.decode(&encoded).expect("roundtrip JSON");
        assert_eq!(roundtrip.version, 1);
        assert_eq!(
            roundtrip.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "name".into(),
                Some("nord".into()),
            )])))
        );
        assert_eq!(
            roundtrip.preferences.get("ui"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "mouse_capture".into(),
                Some("true".into()),
            )])))
        );
    }

    #[test]
    fn encodes_single_section_with_exact_wire_fields_and_roundtrips() {
        let entries = BTreeMap::from([("name".into(), "nord".into())]);
        let encoded = JsonSettingsCodec
            .encode_section("theme", &entries)
            .expect("encode json section");

        assert!(encoded.ends_with('\n'));
        let val: Value = serde_json::from_str(&encoded).expect("valid json");
        assert_eq!(val["version"], 1);
        assert_eq!(val["preferences"]["theme"]["name"], "nord");

        let roundtrip: SettingsPatch = JsonSettingsCodec.decode(&encoded).expect("roundtrip");
        assert_eq!(roundtrip.version, 1);
        assert_eq!(
            roundtrip.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([(
                "name".into(),
                Some("nord".into()),
            )])))
        );
    }

    #[test]
    fn json_encode_section_rejects_blank_section_name() {
        let entries = BTreeMap::from([("name".into(), "nord".into())]);
        let err = JsonSettingsCodec
            .encode_section(" ", &entries)
            .expect_err("blank section must fail");
        assert!(matches!(err, CoreError::Validation(_)));
    }

    #[test]
    fn strips_utf8_bom_when_decoding_json() {
        let raw = format!("\u{feff}{CANONICAL_FLAT_SETTINGS_JSON}");

        let patch = JsonSettingsCodec.decode(&raw).expect("decode BOM JSON");

        assert_eq!(patch.version, 2);
        assert!(patch.preferences.contains_key("theme"));
    }

    #[test]
    fn decodes_theme_from_wrapped_settings_json() {
        let wrapped = JsonSettingsCodec
            .decode_theme(CANONICAL_WRAPPED_SETTINGS_JSON)
            .expect("wrapped theme");

        assert_eq!(wrapped.preferences.len(), 1);
        assert_eq!(
            wrapped.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("nord".into())),
                ("accent".into(), Some("#88c0d0".into())),
                ("bg".into(), None),
            ])))
        );
    }

    #[test]
    fn decodes_theme_reset_from_flat_null_theme_json() {
        let flat_reset = JsonSettingsCodec
            .decode_theme(r#"{"theme": null}"#)
            .expect("flat reset");

        assert_eq!(
            flat_reset.preferences.get("theme"),
            Some(&SectionPatch::ResetToDefault)
        );
    }

    #[test]
    fn decodes_bare_root_theme_keys_from_json() {
        let bare = JsonSettingsCodec
            .decode_theme(r#"{"name": "nord", "bg": null}"#)
            .expect("bare root theme");

        assert_eq!(
            bare.preferences.get("theme"),
            Some(&SectionPatch::Entries(BTreeMap::from([
                ("name".into(), Some("nord".into())),
                ("bg".into(), None),
            ])))
        );
    }

    #[test]
    fn rejects_invalid_json_settings_envelope_and_version() {
        for bad in [
            "[]",
            r#"{"preferences": {}, "extra": {}}"#,
            r#"{"preferences": "not-obj"}"#,
            r#"{"version": -1, "preferences": {}}"#,
            r#"{"version": "1", "preferences": {}}"#,
            "{not valid json",
        ] {
            assert!(
                JsonSettingsCodec.decode(bad).is_err(),
                "expected JSON envelope error for: {bad}"
            );
        }
    }

    #[test]
    fn rejects_invalid_json_sections_keys_and_nested_values() {
        for bad in [
            r#"{"theme": "not-an-object"}"#,
            r#"{"": {"a": "b"}}"#,
            r#"{"theme": {"": "v"}}"#,
            r#"{"theme": {"nested": [1, 2]}}"#,
            r#"{"theme": {"nested": {"a": 1}}}"#,
        ] {
            let err = JsonSettingsCodec
                .decode(bad)
                .expect_err(&format!("expected JSON section/value error for: {bad}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_invalid_json_theme_payloads() {
        for bad_theme in [
            r#"{"version": 1, "preferences": {"ui": {"mouse_capture": true}}}"#,
            r#"{"ui": {"mouse_capture": true}}"#,
            r#"{}"#,
            r#"{"": "v"}"#,
        ] {
            let err = JsonSettingsCodec
                .decode_theme(bad_theme)
                .expect_err(&format!("expected JSON theme error for: {bad_theme}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }
}

mod format_detection {
    use super::*;

    #[test]
    fn auto_detects_json_with_bom_or_whitespace_and_falls_back_to_toml() {
        assert_eq!(
            detect_format("\u{feff}  \n  {\"version\":1}", None),
            SettingsFormat::Json
        );
        assert_eq!(
            detect_format("[theme]\nname = \"nord\"\n", None),
            SettingsFormat::Toml
        );
    }

    #[test]
    fn respects_explicit_format_override() {
        assert_eq!(
            detect_format("[theme]", Some(SettingsFormat::Json)),
            SettingsFormat::Json
        );
        assert_eq!(
            detect_format("{}", Some(SettingsFormat::Toml)),
            SettingsFormat::Toml
        );
    }
}
