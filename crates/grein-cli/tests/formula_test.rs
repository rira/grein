use std::fs;
use std::path::PathBuf;

fn resolve_repo_file(relative_path: &str) -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest_dir.join(relative_path),
        manifest_dir.join("../..").join(relative_path),
        PathBuf::from(relative_path),
    ];

    candidates
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(relative_path))
}

fn read_repo_file(relative_path: &str) -> String {
    let path = resolve_repo_file(relative_path);
    assert!(
        path.exists(),
        "Expected {} to exist at {:?}",
        relative_path,
        path
    );
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("Failed to read {}: {}", relative_path, e))
}

fn extract_desc(content: &str) -> String {
    content
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("desc \"")
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_owned)
        })
        .expect("Expected a desc \"...\" declaration")
}

#[test]
fn test_duplicate_in_repo_formula_is_absent() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let formula_path = manifest_dir.join("../..").join("Formula/grein.rb");
    assert!(
        !formula_path.exists(),
        "Duplicate in-repo Formula/grein.rb must remain absent (rira/homebrew-tap is single source of truth): {:?}",
        formula_path
    );
}

fn assert_workflow_hygiene(workflow_name: &str, content: &str) {
    assert!(
        content.contains("shell: \"bash -euo pipefail {0}\""),
        "{workflow_name} must enforce bash -euo pipefail via defaults.run.shell"
    );

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(uses_val) = trimmed.strip_prefix("uses:") {
            let action_ref = uses_val.trim().split('#').next().unwrap_or("").trim();
            let (_repo, rev) = action_ref.split_once('@').unwrap_or_else(|| {
                panic!("{workflow_name}: uses reference must be pinned with @SHA: {action_ref}")
            });
            assert!(
                rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()),
                "{workflow_name}: uses reference must be pinned to a 40-char commit SHA: {action_ref}"
            );
        }
    }
}

#[test]
fn test_ci_workflow_hygiene() {
    let content = read_repo_file(".github/workflows/ci.yml");
    assert_workflow_hygiene("ci.yml", &content);
}

#[test]
fn test_release_workflow_hardening_and_tap_formula() {
    let content = read_repo_file(".github/workflows/release.yml");
    assert_workflow_hygiene("release.yml", &content);

    assert!(
        content.contains("Verify tag matches Cargo.toml version"),
        "release.yml must verify tag matches Cargo.toml version"
    );
    assert!(
        content.contains("import tomllib") && content.contains("[workspace.package]"),
        "release.yml tag check must use tomllib with [workspace.package] fallback"
    );

    assert!(
        !content.contains("pkg-config") && !content.contains("libsqlite3-dev"),
        "release.yml must not install redundant pkg-config or libsqlite3-dev"
    );

    assert!(
        content.contains("Run Linux workspace test suite"),
        "release.yml must run Linux workspace test suite before packaging"
    );
    let linux_test_start = content
        .find("Run Linux workspace test suite")
        .expect("release.yml must have Run Linux workspace test suite step");
    let linux_test_end = content[linux_test_start..]
        .find("Run macOS workspace test suite")
        .map(|offset| linux_test_start + offset)
        .unwrap_or(content.len());
    let linux_test_step = &content[linux_test_start..linux_test_end];
    assert!(
        linux_test_step.contains("matrix.target == 'x86_64-unknown-linux-gnu'")
            && linux_test_step.contains("cargo test --workspace --locked"),
        "Linux workspace test suite step must target x86_64-unknown-linux-gnu and run cargo test --workspace --locked, got:\n{linux_test_step}"
    );

    assert!(
        content.contains("Run macOS workspace test suite"),
        "release.yml must run macOS workspace test suite before packaging"
    );
    let mac_test_start = content
        .find("Run macOS workspace test suite")
        .expect("release.yml must have Run macOS workspace test suite step");
    let mac_test_end = content[mac_test_start..]
        .find("Build release binary")
        .map(|offset| mac_test_start + offset)
        .unwrap_or(content.len());
    let mac_test_step = &content[mac_test_start..mac_test_end];
    assert!(
        mac_test_step.contains("matrix.target == 'x86_64-apple-darwin'")
            && mac_test_step.contains("cargo test --workspace --locked"),
        "macOS test step must execute full workspace test suite, got:\n{mac_test_step}"
    );
    assert!(
        content.contains("Smoke-test native binary version"),
        "release.yml must smoke-test native binary --version"
    );
    let smoke_start = content
        .find("Smoke-test native binary version")
        .expect("release.yml must have Smoke-test native binary version step");
    let smoke_end = content[smoke_start..]
        .find("Package release archive and checksum")
        .map(|offset| smoke_start + offset)
        .unwrap_or(content.len());
    let smoke_step = &content[smoke_start..smoke_end];
    assert!(
        !smoke_step.lines().any(|l| l.trim_start().starts_with("if:")),
        "Smoke-test native binary version must run unconditionally on all primary matrix targets, got:\n{smoke_step}"
    );

    assert!(
        content.contains("codesign --force --sign - \"$BIN_PATH\""),
        "release.yml must ad-hoc codesign macOS binaries after strip -x"
    );

    assert!(
        content.contains("Require HOMEBREW_TAP_TOKEN secret"),
        "release.yml must fail when HOMEBREW_TAP_TOKEN is unset"
    );
    assert!(
        !content.contains("Skip tap update"),
        "release.yml must not silently skip tap updates"
    );
    assert_eq!(
        content.matches("name: Resolve release tag").count(),
        4,
        "release.yml must validate TAG consistently across build, demo, release, and update-homebrew-tap"
    );

    assert!(
        content.contains("sed 's/^          //'"),
        "release.yml must strip leading YAML indentation when generating tap/Formula/grein.rb"
    );

    let heredoc_start = content
        .find("tap/Formula/grein.rb <<EOF")
        .expect("Expected tap/Formula/grein.rb heredoc");
    let heredoc_body = &content[heredoc_start..];
    let mut lines = heredoc_body.lines().skip(1);
    let mut formula_lines = Vec::new();
    for line in &mut lines {
        if line.trim() == "EOF" {
            break;
        }
        formula_lines.push(line);
    }
    assert!(
        !formula_lines.is_empty(),
        "Expected non-empty tap/Formula/grein.rb heredoc"
    );
    assert_eq!(
        formula_lines[0].strip_prefix("          "),
        Some("class Grein < Formula"),
        "Generated tap formula class line must begin at column 0 after sed strip"
    );
    for line in &formula_lines {
        if !line.is_empty() {
            assert!(
                line.starts_with("          "),
                "Every non-empty line in tap formula heredoc must have >=10 leading spaces: {:?}",
                line
            );
        }
    }

    let tap_formula = formula_lines.join("\n");
    let tap_desc = extract_desc(&tap_formula);
    assert!(!tap_desc.is_empty(), "Tap formula desc must not be empty");
    assert!(
        tap_desc.chars().count() <= 80,
        "Tap formula desc exceeds 80-character Homebrew limit ({} chars): {}",
        tap_desc.chars().count(),
        tap_desc
    );

    assert!(
        !content.contains("uses_from_macos \"sqlite\""),
        "release.yml tap formula must not declare uses_from_macos \"sqlite\""
    );
    assert!(
        content.contains("ruby -c tap/Formula/grein.rb"),
        "release.yml must syntax-check generated tap/Formula/grein.rb with ruby -c"
    );

    assert_eq!(
        content.matches("runner: macos-").count(),
        1,
        "release.yml must use a single macOS runner to avoid simultaneous runner contention"
    );
    assert_eq!(
        content.matches("runner: macos-15-intel").count(),
        1,
        "release.yml must use a single macos-15-intel runner to avoid simultaneous runner contention"
    );
    assert!(
        content.contains("extra_target: aarch64-apple-darwin"),
        "release.yml must cross-compile aarch64-apple-darwin via extra_target on the macos-15-intel runner"
    );
    assert!(
        content.contains("dist-${{ matrix.extra_target }}"),
        "release.yml must upload the cross-compiled artifact under dist-${{{{ matrix.extra_target }}}}"
    );
    assert!(
        content.contains("Build cross-compiled release binary"),
        "release.yml must define the Build cross-compiled release binary step"
    );
}
