use crate::bootstrap::quota::parse_agy_usage_json;
use crate::engine::EngineError;

mod valid_payloads_and_normalization {
    use super::*;

    #[test]
    fn parses_valid_usage_groups_and_buckets() {
        let raw = r#"{
  "status": "SUCCESS",
  "command": {
    "name": "usage",
    "data": {
      "groups": [
        {
          "name": "Claude",
          "description": "Shared Claude quota",
          "buckets": [
            {
              "id": "claude-weekly",
              "name": "Weekly",
              "window": "weekly",
              "remaining_fraction": 0.72,
              "reset_time": "2026-12-20T00:00:00Z",
              "description": "Weekly pool"
            }
          ]
        }
      ]
    }
  }
}"#;

        let snap =
            parse_agy_usage_json("agy", "Antigravity (agy)", raw.as_bytes()).expect("parse quota");

        assert_eq!(snap.provider_id, "agy");
        assert_eq!(snap.provider_display_name, "Antigravity (agy)");
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].name, "Claude");
        assert_eq!(
            snap.groups[0].description.as_deref(),
            Some("Shared Claude quota")
        );
        assert_eq!(snap.groups[0].buckets.len(), 1);
        assert_eq!(snap.groups[0].buckets[0].id, "claude-weekly");
        assert_eq!(snap.groups[0].buckets[0].name, "Weekly");
        assert_eq!(snap.groups[0].buckets[0].window, "weekly");
        assert_eq!(snap.groups[0].buckets[0].remaining_fraction, 0.72);
        assert_eq!(
            snap.groups[0].buckets[0].reset_time.as_deref(),
            Some("2026-12-20T00:00:00Z")
        );
        assert_eq!(
            snap.groups[0].buckets[0].description.as_deref(),
            Some("Weekly pool")
        );
    }

    #[test]
    fn clamps_remaining_fraction_above_one_and_below_zero() {
        let raw = r#"{
  "status": "SUCCESS",
  "command": {
    "name": "usage",
    "data": {
      "groups": [
        {
          "name": "Claude",
          "buckets": [
            {
              "id": "over",
              "name": "Weekly",
              "window": "weekly",
              "remaining_fraction": 1.25
            },
            {
              "id": "under",
              "name": "5h",
              "window": "5h",
              "remaining_fraction": -0.1
            }
          ]
        }
      ]
    }
  }
}"#;

        let snap = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes()).expect("parse quota");

        assert_eq!(snap.groups[0].buckets[0].remaining_fraction, 1.0);
        assert_eq!(snap.groups[0].buckets[1].remaining_fraction, 0.0);
    }

    #[test]
    fn normalizes_omitted_null_and_whitespace_optional_fields_to_none() {
        let raw = r#"{
  "status": "SUCCESS",
  "command": {
    "name": "usage",
    "data": {
      "groups": [
        {
          "name": "Gemini",
          "description": "   ",
          "buckets": [
            {
              "id": "gemini-5h",
              "name": "5h",
              "window": "5h",
              "remaining_fraction": 0.99,
              "reset_time": null,
              "description": ""
            },
            {
              "id": "gemini-daily",
              "name": "Daily",
              "window": "daily",
              "remaining_fraction": 0.5
            }
          ]
        }
      ]
    }
  }
}"#;

        let snap = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes()).expect("parse quota");

        assert_eq!(snap.groups[0].description, None);
        assert_eq!(snap.groups[0].buckets[0].reset_time, None);
        assert_eq!(snap.groups[0].buckets[0].description, None);
        assert_eq!(snap.groups[0].buckets[1].reset_time, None);
        assert_eq!(snap.groups[0].buckets[1].description, None);
    }

    #[test]
    fn accepts_omitted_command_name_and_empty_groups() {
        let raw = r#"{
  "status": "SUCCESS",
  "command": {
    "data": {}
  }
}"#;

        let snap = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes()).expect("parse quota");

        assert!(snap.groups.is_empty());
    }

    #[test]
    fn ignores_unknown_extra_fields_for_forward_compatibility() {
        let raw = r#"{
  "status": "SUCCESS",
  "schema_version": 2,
  "command": {
    "name": "usage",
    "elapsed_ms": 42,
    "data": {
      "plan": "pro",
      "groups": [
        {
          "name": "Claude",
          "tier": "priority",
          "buckets": [
            {
              "id": "claude-5h",
              "name": "5h",
              "window": "5h",
              "remaining_fraction": 0.85,
              "extra_flag": true
            }
          ]
        }
      ]
    }
  }
}"#;

        let snap = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes())
            .expect("unknown wire fields must be ignored");

        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].buckets[0].remaining_fraction, 0.85);
    }
}

mod error_and_invalid_schema_handling {
    use super::*;

    #[test]
    fn rejects_non_success_status_with_error_detail() {
        let raw = r#"{"status":"ERROR","error":"not logged in"}"#;

        let err = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes())
            .expect_err("non-SUCCESS status must fail");

        assert!(
            matches!(err, EngineError::Transport(ref m) if m.contains("status `ERROR`") && m.contains("not logged in")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_missing_command_field() {
        let raw = r#"{"status":"SUCCESS"}"#;

        let err = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes())
            .expect_err("missing command must fail");

        assert!(
            matches!(err, EngineError::Transport(ref m) if m.contains("missing `command`")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_unexpected_command_name() {
        let raw = r#"{"status":"SUCCESS","command":{"name":"status","data":{"groups":[]}}}"#;

        let err = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes())
            .expect_err("unexpected command name must fail");

        assert!(
            matches!(err, EngineError::Transport(ref m) if m.contains("unexpected command `status`")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_missing_required_bucket_fields() {
        for raw in [
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"name":"B","window":"5h","remaining_fraction":0.5}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"id":"b","window":"5h","remaining_fraction":0.5}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"id":"b","name":"B","remaining_fraction":0.5}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"id":"b","name":"B","window":"5h"}]}]}}}"#,
        ] {
            let err = parse_agy_usage_json("agy", "Antigravity", raw.as_bytes())
                .expect_err("bucket missing required field must fail");
            assert!(
                matches!(err, EngineError::Transport(ref m) if m.contains("invalid JSON")),
                "unexpected error for {raw}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_finite_or_overflowing_remaining_fraction() {
        let payload = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"G","buckets":[{"id":"b","name":"B","window":"5h","remaining_fraction":1e400}]}]}}}"#;

        let err = parse_agy_usage_json("agy", "Antigravity", payload)
            .expect_err("overflowing float must fail");

        assert!(matches!(err, EngineError::Transport(_)));
    }

    #[test]
    fn rejects_malformed_json() {
        let err = parse_agy_usage_json("agy", "Antigravity", b"{not valid json")
            .expect_err("malformed json must fail");

        assert!(
            matches!(err, EngineError::Transport(ref m) if m.contains("invalid JSON")),
            "unexpected error: {err:?}"
        );
    }
}
