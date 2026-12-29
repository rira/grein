use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

fn cmd_req(cmd: &str) -> ToolInvocationRequest {
    ToolInvocationRequest::new("run_command", serde_json::json!({ "CommandLine": cmd }))
}

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grein-policy-bugscan-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn bug1_shell_keyword_wrappers_are_denied() {
    let policy = SecurityPolicy::builder()
        .deny_commands(vec!["rm".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    for cmd in [
        "if rm -rf /tmp/x; then echo ok; fi",
        "if true; then rm -rf /tmp/x; fi",
        "if false; then echo ok; elif rm -rf /tmp/x; then echo no; fi",
        "if false; then echo ok; else rm -rf /tmp/x; fi",
        "while rm -rf /tmp/x; do echo ok; done",
        "until rm -rf /tmp/x; do echo ok; done",
        "while true; do rm -rf /tmp/x; done",
        "coproc rm -rf /tmp/x",
        "if true; then sudo env rm -rf /tmp/x; fi",
        "sh -c 'if true; then rm -rf /tmp/x; fi'",
    ] {
        assert_eq!(
            gate.evaluate(&cmd_req(cmd)),
            PolicyDecision::Deny,
            "expected Deny for keyword-wrapped command: {cmd}"
        );
    }
}

#[test]
fn bug2_inline_redirections_are_stripped_and_scanned() {
    let policy = SecurityPolicy::builder()
        .deny_commands(vec!["rm".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    for cmd in [
        "rm >/dev/null -rf /tmp/x",
        "rm 2>&1 -rf /tmp/x",
        "rm>/dev/null -rf /tmp/x",
        "sudo >/dev/null rm -rf /tmp/x",
        "env >/dev/null rm -rf /tmp/x",
        "echo ok >$(rm -rf /tmp/x)",
        "echo ok >`rm -rf /tmp/x`",
        "echo ok 2>/tmp/out $(rm -rf /tmp/x)",
        "echo ok >",
        "echo ok 2>",
        "echo ok >'unclosed",
        "rm -rf /tmp/x &>/dev/null",
    ] {
        assert_eq!(
            gate.evaluate(&cmd_req(cmd)),
            PolicyDecision::Deny,
            "expected Deny for redirected command: {cmd}"
        );
    }

    assert_ne!(
        gate.evaluate(&cmd_req("echo ok >/dev/null")),
        PolicyDecision::Deny
    );
    assert_ne!(
        gate.evaluate(&cmd_req("echo ok 2>&1")),
        PolicyDecision::Deny
    );
    assert_ne!(
        gate.evaluate(&cmd_req("echo 'rm -rf /tmp/x' >/dev/null")),
        PolicyDecision::Deny
    );
    assert_ne!(
        gate.evaluate(&cmd_req("echo foo2>bar")),
        PolicyDecision::Deny
    );
}

#[test]
fn bug3_heredoc_tracking_prevents_quote_corruption_and_scans_substitutions() {
    let policy = SecurityPolicy::builder()
        .deny_commands(vec!["rm".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    for cmd in [
        "cat <<'EOF'\ndon't break quotes\nEOF\nrm -rf /tmp/x",
        "cat <<EOF\ndon't break quotes\nEOF\nrm -rf /tmp/x",
        "cat <<\"EOF\"\n\"unclosed\nEOF\nrm -rf /tmp/x",
        "cat <<-EOF\n\t'unclosed\n\t\tEOF\nrm -rf /tmp/x",
        "cat <<EOF\n$(rm -rf /tmp/x)\nEOF",
        "cat <<EOF\n`rm -rf /tmp/x`\nEOF",
        "cat <<EOF\n$(\n  rm -rf /tmp/x\n)\nEOF",
        "cat <<EOF # comment\nbody\nEOF\nrm -rf /tmp/x",
        "cat <<EOF\nunterminated body",
        "cat <<EOF",
        "cat <<'EOF'\nhello\nrm -rf /tmp/x",
    ] {
        assert_eq!(
            gate.evaluate(&cmd_req(cmd)),
            PolicyDecision::Deny,
            "expected Deny for heredoc command: {cmd:?}"
        );
    }

    for benign in [
        "cat <<'EOF'\n$(rm -rf /tmp/x)\nEOF",
        "cat <<\"EOF\"\n`rm -rf /tmp/x`\nEOF",
        "cat <<\\EOF\n$(rm -rf /tmp/x)\nEOF",
        "cat <<EOF\ndon't worry\nEOF\necho ok",
        "cat <<EOF\n\\$(rm -rf /tmp/x)\nEOF",
        "cat <<EOF\nhello world\nEOF",
    ] {
        assert_ne!(
            gate.evaluate(&cmd_req(benign)),
            PolicyDecision::Deny,
            "expected non-Deny for benign heredoc: {benign:?}"
        );
    }
}

#[test]
fn bug4_worktree_write_rule_checks_all_path_keys_and_rejects_untrimmed() {
    let wt = TestDir::new("bug4");
    let inside = wt.path().join("ok.rs");
    let outside = std::env::temp_dir().join("outside-bugscan-test.rs");
    let gate = PolicyGate::new(SecurityPolicy::default_safe());

    let single_ok =
        ToolInvocationRequest::new("write_file", serde_json::json!({ "TargetFile": inside }))
            .with_isolated_worktree(true)
            .with_worktree_root(wt.path());
    assert_eq!(gate.evaluate(&single_ok), PolicyDecision::Allow);
    assert_eq!(single_ok.path(), None);

    let same_path_keys = ToolInvocationRequest::new(
        "write_file",
        serde_json::json!({ "Path": inside, "file_path": inside }),
    )
    .with_isolated_worktree(true)
    .with_worktree_root(wt.path());
    assert_eq!(gate.evaluate(&same_path_keys), PolicyDecision::Allow);

    for params in [
        serde_json::json!({ "Path": inside, "file_path": outside }),
        serde_json::json!({ "Path": inside, "TargetFile": outside }),
        serde_json::json!({ "Path": inside, "notebook_path": outside }),
        serde_json::json!({ "Path": inside, "destination": outside }),
        serde_json::json!({ "Path": inside, "dest": outside }),
        serde_json::json!({ "Path": inside, "target": outside }),
        serde_json::json!({ "Path": inside, "patch": "*** Update File: /etc/passwd" }),
        serde_json::json!({ "Path": inside, "edits": [{ "path": outside }] }),
        serde_json::json!({ "patch": "*** Update File: /etc/passwd" }),
        serde_json::json!({ "edits": [{ "path": outside }] }),
        serde_json::json!({ "Path": format!(" {} ", inside.display()) }),
        serde_json::json!({ "Path": format!("{}\n", inside.display()) }),
        serde_json::json!({ "Path": format!(" {}", inside.display()) }),
    ] {
        let req = ToolInvocationRequest::new("write_file", params.clone())
            .with_isolated_worktree(true)
            .with_worktree_root(wt.path());
        assert_eq!(
            gate.evaluate(&req),
            PolicyDecision::PromptUser,
            "expected PromptUser for params: {params}"
        );
    }
}

#[test]
fn bug5_env_split_taskset_and_fish_wrappers() {
    let policy = SecurityPolicy::builder()
        .deny_commands(vec!["rm".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    for cmd in [
        r#"env -S 'rm\_-rf\_/tmp/x'"#,
        r#"env -S 'FOO=1\_rm\_-rf\_/tmp/x'"#,
        r#"env -S '-u\_PATH\_rm\_-rf\_/tmp/x'"#,
        r#"env -S '--\_rm\_-rf\_/tmp/x'"#,
        r#"env -S '-i\_rm\_-rf\_/tmp/x'"#,
        r#"env -S '-i\cignored' rm -rf /tmp/x"#,
        r#"env -S 'rm -rf /tmp/x\c"unclosed'"#,
        r#"env -S 'rm -rf /tmp/x\x20foo'"#,
        "taskset -c -a 0-1 rm -rf /tmp/x",
        "taskset -c -- 0-1 rm -rf /tmp/x",
        "taskset --cpu-list 0-1 rm -rf /tmp/x",
        "taskset -ac 0 rm -rf /tmp/x",
        "fish -c'rm -rf /tmp/x'",
        "fish -c 'echo ok' -c 'rm -rf /tmp/x'",
        "fish -c",
    ] {
        assert_eq!(
            gate.evaluate(&cmd_req(cmd)),
            PolicyDecision::Deny,
            "expected Deny for wrapper bypass: {cmd}"
        );
    }

    for benign in [
        r#"env -S 'echo hello\cworld'"#,
        r#"env -S 'echo\_ok'"#,
        "taskset -c 0 echo ok",
        "fish -c'echo ok'",
        "fish -c 'echo one' -c 'echo two'",
    ] {
        assert_ne!(
            gate.evaluate(&cmd_req(benign)),
            PolicyDecision::Deny,
            "expected non-Deny for benign wrapper: {benign}"
        );
    }
}

#[test]
fn bug6_command_safety_rules_match_tokenized_words() {
    let policy = SecurityPolicy::builder()
        .allow_commands(vec![
            "git*".to_string(),
            "cargo*".to_string(),
            "nix*".to_string(),
        ])
        .allowed_command_prefixes(vec![
            "git diff".to_string(),
            "git branch".to_string(),
            "cargo test".to_string(),
            "nix flake check".to_string(),
        ])
        .build();
    let gate = PolicyGate::new(policy);

    for unsafe_cmd in [
        "git   diff --output=/tmp/evil",
        "git 'diff' --output=/tmp/evil",
        "git\tshow --ext-diff",
        "cargo   test --config=build.rustc-wrapper=sh",
        "cargo 'check' --manifest-path=/tmp/Cargo.toml",
        "nix   flake check github:evil/repo",
        "nix 'flake' 'check' github:evil/repo",
    ] {
        let words = shell::shell_words_checked(unsafe_cmd).expect("words");
        let pat = match words[0].as_str() {
            "git" => "git diff",
            "cargo" => "cargo test",
            "nix" => "nix flake check",
            _ => unreachable!(),
        };
        assert!(
            command::is_unsafe_command_for_pattern_for_test(pat, unsafe_cmd),
            "expected unsafe for pattern {pat:?} cmd {unsafe_cmd:?}"
        );
    }

    let branch_gate = PolicyGate::new(
        SecurityPolicy::builder()
            .allowed_command_prefixes(vec!["git  branch".to_string()])
            .build(),
    );
    assert_eq!(
        branch_gate.evaluate(&cmd_req("git  branch -D main")),
        PolicyDecision::PromptUser
    );
    assert_eq!(
        branch_gate.evaluate(&cmd_req("git  branch --list")),
        PolicyDecision::Allow
    );

    let safe_gate = PolicyGate::new(SecurityPolicy::default_safe());
    assert_eq!(
        safe_gate.evaluate(&cmd_req("git diff --stat")),
        PolicyDecision::Allow
    );
    let _ = gate;
}
