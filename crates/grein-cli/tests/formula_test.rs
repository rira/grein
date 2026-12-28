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
    assert_eq!(
        content.matches("Swatinem/rust-cache@").count(),
        2,
        "ci.yml must use Swatinem/rust-cache in both fmt-and-clippy and test jobs"
    );
    assert_eq!(
        content.matches("cache-on-failure: true").count(),
        2,
        "ci.yml must enable cache-on-failure on both rust-cache steps"
    );
    assert!(
        content.contains("shared-key: \"ci-fmt-and-clippy\"")
            && content.contains("shared-key: \"ci-test\""),
        "ci.yml must use distinct shared-key values for fmt-and-clippy and test"
    );
    let linux_step_start = content
        .find("Run workspace test suite (Linux)")
        .expect("ci.yml must have Run workspace test suite (Linux) step");
    let macos_step_start = content
        .find("Run workspace test suite (macOS)")
        .expect("ci.yml must have Run workspace test suite (macOS) step");
    let nix_job_start = content.find("\n  nix:").unwrap_or(content.len());
    let linux_step = &content[linux_step_start..macos_step_start];
    let macos_step = &content[macos_step_start..nix_job_start];
    assert!(
        linux_step.contains("if: runner.os != 'macOS'")
            && !linux_step.contains("RUST_TEST_THREADS"),
        "ci.yml must preserve default parallelism on Linux, got:\n{linux_step}"
    );
    assert!(
        macos_step.contains("if: runner.os == 'macOS'")
            && macos_step.contains("RUST_TEST_THREADS: \"2\""),
        "ci.yml must set RUST_TEST_THREADS: \"2\" on macOS, got:\n{macos_step}"
    );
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
        mac_test_step.contains("matrix.target == 'aarch64-apple-darwin'")
            && mac_test_step.contains("RUST_TEST_THREADS: \"2\"")
            && mac_test_step.contains("cargo test --workspace --locked"),
        "macOS test step must execute full workspace test suite on aarch64-apple-darwin with RUST_TEST_THREADS=2, got:\n{mac_test_step}"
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
        smoke_step.contains("if: matrix.cross != true"),
        "Smoke-test native binary version must run on all non-cross native targets, got:\n{smoke_step}"
    );

    assert!(
        content.contains("codesign --force --sign - \"$BIN_PATH\"")
            && content.contains("codesign --verify --strict \"$BIN_PATH\"")
            && content.contains("lipo -archs \"$BIN_PATH\"")
            && content.contains("otool -l \"$BIN_PATH\""),
        "release.yml must ad-hoc codesign, verify signature, check arch, and check minos on macOS binaries after strip -x"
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
        content.matches("Swatinem/rust-cache@").count(),
        1,
        "release.yml must use Swatinem/rust-cache in the build job"
    );
    let cache_start = content
        .find("Cache Rust build artifacts")
        .expect("release.yml must have Cache Rust build artifacts step");
    let cache_end = content[cache_start..]
        .find("Run Linux workspace test suite")
        .map(|o| cache_start + o)
        .unwrap_or(content.len());
    let cache_step = &content[cache_start..cache_end];
    assert!(
        cache_step.contains("Swatinem/rust-cache@")
            && cache_step.contains(
                "shared-key: \"release-${{ matrix.target }}-${{ matrix.deployment_target || 'default' }}\""
            )
            && cache_step.contains("cache-on-failure: true"),
        "release.yml rust-cache must include deployment_target in shared-key and enable cache-on-failure, got:\n{cache_step}"
    );
    assert_eq!(
        content.matches("runner: macos-").count(),
        2,
        "release.yml must split macOS builds into two parallel macOS runner jobs"
    );
    assert_eq!(
        content.matches("runner: macos-15\n").count(),
        2,
        "release.yml must run both macOS targets on macos-15"
    );
    assert!(
        !content.contains("extra_target"),
        "release.yml must not bundle aarch64-apple-darwin via extra_target"
    );
    let matrix_entry = |target: &str| {
        let needle = format!("- target: {target}");
        let start = content
            .find(&needle)
            .unwrap_or_else(|| panic!("release.yml must define {target} matrix entry"));
        let rest = &content[start + needle.len()..];
        let next_entry = rest.find("\n          - target:");
        let steps_start = rest.find("\n    steps:");
        let end = match (next_entry, steps_start) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => rest.len(),
        };
        &content[start..start + needle.len() + end]
    };
    let x86_macos_entry = matrix_entry("x86_64-apple-darwin");
    let arm_macos_entry = matrix_entry("aarch64-apple-darwin");
    assert!(
        x86_macos_entry.contains("runner: macos-15\n")
            && x86_macos_entry.contains("deployment_target: \"13.0\"")
            && x86_macos_entry.contains("cross: true"),
        "x86_64-apple-darwin matrix entry must cross-compile on macos-15 with deployment_target 13.0, got:\n{x86_macos_entry}"
    );
    assert!(
        arm_macos_entry.contains("runner: macos-15\n")
            && arm_macos_entry.contains("deployment_target: \"13.0\"")
            && !arm_macos_entry.contains("cross: true"),
        "aarch64-apple-darwin matrix entry must build natively on macos-15 with deployment_target 13.0, got:\n{arm_macos_entry}"
    );
    assert!(
        content.contains("name: dist-${{ matrix.target }}"),
        "release.yml must upload each target artifact under dist-${{{{ matrix.target }}}}"
    );
}
