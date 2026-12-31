use super::{PolicyError, SecurityPolicy};

mod valid_sections_and_keys {
    use super::*;

    #[test]
    fn parses_all_top_level_keys() {
        let raw = r#"
allow_read_tools = true
auto_allow_writes_in_worktrees = true
allow_all = false
allowed_command_prefixes = ["git status", "cargo check"]
allow_commands = ["cargo test"]
deny_commands = ["rm -rf*", "curl *"]
allow_tools = ["read_file", "mcp__docs__*"]
deny_tools = ["mcp__prod_rw__*"]
"#;

        let policy = SecurityPolicy::from_toml_configs(Some(raw), None).expect("parse top-level");

        assert!(policy.allow_read_tools());
        assert!(policy.auto_allow_writes_in_worktrees());
        assert!(!policy.allow_all);
        assert_eq!(
            policy.allowed_command_prefixes(),
            &["git status", "cargo check"]
        );
        assert_eq!(policy.allow_commands(), &["cargo test"]);
        assert_eq!(policy.deny_commands(), &["rm -rf*", "curl *"]);
        assert_eq!(policy.allow_tools(), &["read_file", "mcp__docs__*"]);
        assert_eq!(policy.deny_tools(), &["mcp__prod_rw__*"]);
    }

    #[test]
    fn accepts_auto_allow_read_tools_alias() {
        let raw = r#"
auto_allow_read_tools = true
"#;

        let policy = SecurityPolicy::from_toml_configs(Some(raw), None).expect("parse alias");

        assert!(policy.allow_read_tools());
    }

    #[test]
    fn parses_permissions_worktree_and_policy_sections() {
        let raw = r#"
[permissions]
allow_read_tools = true
allow_tools = ["read_file"]
deny_tools = ["delete_file"]

[worktree]
auto_allow_writes_in_worktrees = true

[policy]
allow_all = true
allowed_command_prefixes = ["git diff"]
allow_commands = ["cargo clippy"]
deny_commands = ["git push --force*"]
"#;

        let policy = SecurityPolicy::from_toml_configs(Some(raw), None).expect("parse sections");

        assert!(policy.allow_read_tools());
        assert!(policy.auto_allow_writes_in_worktrees());
        assert!(policy.allow_all);
        assert_eq!(policy.allow_tools(), &["read_file"]);
        assert_eq!(policy.deny_tools(), &["delete_file"]);
        assert_eq!(policy.allowed_command_prefixes(), &["git diff"]);
        assert_eq!(policy.allow_commands(), &["cargo clippy"]);
        assert_eq!(policy.deny_commands(), &["git push --force*"]);
    }

    #[test]
    fn returns_default_policy_when_both_configs_are_none() {
        let policy = SecurityPolicy::from_toml_configs(None, None).expect("empty configs");

        assert_eq!(policy, SecurityPolicy::default());
    }

    #[test]
    fn preserves_escaped_quotes_backslashes_hashes_commas_and_brackets() {
        let raw = r#"
[permissions]
# Comment outside string
deny_commands = [
    "  echo \"quoted\\\\\"  ",
    "echo foo#bar",
    "grep [a-z],foo",
]
"#;

        let policy = SecurityPolicy::from_toml_configs(Some(raw), None).expect("parse escapes");

        assert_eq!(
            policy.deny_commands(),
            &[r#"echo "quoted\\""#, "echo foo#bar", "grep [a-z],foo",]
        );
    }
}

mod layering_and_normalization {
    use super::*;

    #[test]
    fn local_false_booleans_override_global_true_booleans() {
        let global = r#"
[permissions]
allow_read_tools = true

[worktree]
auto_allow_writes_in_worktrees = true

[policy]
allow_all = true
"#;
        let local = r#"
[permissions]
allow_read_tools = false

[worktree]
auto_allow_writes_in_worktrees = false

[policy]
allow_all = false
"#;

        let policy =
            SecurityPolicy::from_toml_configs(Some(global), Some(local)).expect("parse override");

        assert!(!policy.allow_read_tools());
        assert!(!policy.auto_allow_writes_in_worktrees());
        assert!(!policy.allow_all);
    }

    #[test]
    fn local_omitted_booleans_inherit_global_values() {
        let global = r#"
allow_read_tools = true
auto_allow_writes_in_worktrees = true
"#;
        let local = r#"
[policy]
deny_commands = ["rm -rf*"]
"#;

        let policy =
            SecurityPolicy::from_toml_configs(Some(global), Some(local)).expect("parse inherit");

        assert!(policy.allow_read_tools());
        assert!(policy.auto_allow_writes_in_worktrees());
        assert_eq!(policy.deny_commands(), &["rm -rf*"]);
    }

    #[test]
    fn merges_arrays_across_layers_trimming_whitespace_and_deduplicating() {
        let global = r#"
allow_tools = ["Read", "  Write  ", ""]
deny_tools = ["Bash"]
allow_commands = ["cargo test", "  "]
deny_commands = ["rm -rf*"]
allowed_command_prefixes = ["git status"]
"#;
        let local = r#"
allow_tools = ["read", "Edit"]
deny_tools = ["BASH", "mcp__danger__*"]
allow_commands = ["  cargo test  ", "cargo clippy"]
deny_commands = ["rm -rf*", "curl *"]
allowed_command_prefixes = ["git status", "rg"]
"#;

        let policy =
            SecurityPolicy::from_toml_configs(Some(global), Some(local)).expect("parse merge");

        assert_eq!(policy.allow_tools(), &["Read", "Write", "Edit"]);
        assert_eq!(policy.deny_tools(), &["Bash", "mcp__danger__*"]);
        assert_eq!(policy.allow_commands(), &["cargo test", "cargo clippy"]);
        assert_eq!(policy.deny_commands(), &["rm -rf*", "curl *"]);
        assert_eq!(policy.allowed_command_prefixes(), &["git status", "rg"]);
    }
}

mod invalid_schema_and_type_errors {
    use super::*;

    #[test]
    fn rejects_unknown_top_level_key_and_typos() {
        for raw in [
            r#"unrecognized_key = "ignored""#,
            r#"denny_commands = ["rm -rf*"]"#,
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("unknown top-level key must fail");
            assert!(
                matches!(err, PolicyError::ParseError(ref msg) if msg.contains("Unknown policy configuration key")),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_top_level_section() {
        let raw = r#"
[unrelated]
allow_all = true
"#;

        let err = SecurityPolicy::from_toml_configs(Some(raw), None)
            .expect_err("unknown section must fail");

        assert!(
            matches!(err, PolicyError::ParseError(ref msg) if msg.contains("unrelated")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_nested_tables_inside_allowed_sections() {
        for raw in [
            "[permissions.nested]\nallow_all = true\n",
            "[policy.permissions]\nallow_read_tools = true\n",
            "[worktree.sub]\nauto_allow_writes_in_worktrees = true\n",
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("nested section must fail");
            assert!(
                matches!(err, PolicyError::ParseError(_)),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_key_inside_allowed_section() {
        let raw = r#"
[permissions]
typo_flag = true
"#;

        let err = SecurityPolicy::from_toml_configs(Some(raw), None)
            .expect_err("unknown key in section must fail");

        assert!(
            matches!(err, PolicyError::ParseError(ref msg) if msg.contains("typo_flag")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_non_table_value_for_allowed_section_names() {
        for raw in [
            "permissions = true\n",
            "worktree = [\"a\"]\n",
            "policy = \"safe\"\n",
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("non-table section must fail");
            assert!(
                matches!(err, PolicyError::ParseError(ref msg) if msg.contains("Expected table for section")),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_boolean_values_for_boolean_keys() {
        for raw in [
            r#"allow_read_tools = "true""#,
            r#"auto_allow_read_tools = 1"#,
            r#"auto_allow_writes_in_worktrees = []"#,
            r#"[policy]
allow_all = "yes"
"#,
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("non-boolean value must fail");
            assert!(
                matches!(err, PolicyError::ParseError(ref msg) if msg.contains("Invalid boolean")),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_array_values_for_list_keys() {
        for raw in [
            r#"deny_commands = "rm -rf*""#,
            r#"allow_tools = true"#,
            r#"[policy]
allowed_command_prefixes = { git = true }
"#,
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("non-array list key must fail");
            assert!(
                matches!(err, PolicyError::ParseError(ref msg) if msg.contains("Expected array")),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_string_elements_inside_string_arrays() {
        for raw in [
            r#"deny_commands = ["rm -rf*", 42]"#,
            r#"allowed_command_prefixes = [true]"#,
            r#"[permissions]
allow_tools = [{ name = "Read" }]
"#,
        ] {
            let err = SecurityPolicy::from_toml_configs(Some(raw), None)
                .expect_err("non-string array item must fail");
            assert!(
                matches!(err, PolicyError::ParseError(ref msg) if msg.contains("Malformed string element")),
                "unexpected error for {raw:?}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_toml_syntax() {
        let raw = "[permissions\nallow_read_tools = true\n";

        let err = SecurityPolicy::from_toml_configs(Some(raw), None)
            .expect_err("malformed TOML must fail");

        assert!(matches!(err, PolicyError::ParseError(_)));
    }
}
