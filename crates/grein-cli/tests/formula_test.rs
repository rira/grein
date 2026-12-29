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

fn extract_package_description(cargo_toml: &str) -> String {
    let mut in_package = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(rest) = line.strip_prefix("description") {
                let rest = rest.trim();
                if let Some(value) = rest.strip_prefix('=') {
                    let value = value.trim();
                    if let Some(inner) = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                        return inner.to_owned();
                    }
                }
            }
        }
    }
    panic!("Expected explicit description = \"...\" under [package]");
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

fn assert_uses_pinned_to_sha(workflow_name: &str, content: &str) {
    for line in content.lines() {
        let trimmed = line.trim();
        let uses_val = trimmed
            .strip_prefix("- uses:")
            .or_else(|| trimmed.strip_prefix("uses:"));
        if let Some(uses_val) = uses_val {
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

fn assert_workflow_hygiene(workflow_name: &str, content: &str) {
    assert!(
        content.contains("shell: \"bash -euo pipefail {0}\""),
        "{workflow_name} must enforce bash -euo pipefail via defaults.run.shell"
    );
    assert_uses_pinned_to_sha(workflow_name, content);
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
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let formula_path = manifest_dir.join("../..").join("Formula/grein.rb");
    assert!(
        !formula_path.exists(),
        "Duplicate in-repo Formula/grein.rb must remain absent: {:?}",
        formula_path
    );

    let dist_cfg = read_repo_file("dist-workspace.toml");
    assert!(
        dist_cfg.contains("packages = [\"grein-cli\"]"),
        "dist-workspace.toml must declare packages = [\"grein-cli\"]"
    );
    assert!(
        dist_cfg.contains("tap = \"rira/homebrew-tap\""),
        "dist-workspace.toml must target tap = \"rira/homebrew-tap\""
    );
    assert!(
        dist_cfg.contains("formula = \"grein\""),
        "dist-workspace.toml must declare formula = \"grein\""
    );
    assert!(
        dist_cfg.contains("installers = [\"homebrew\"]")
            && dist_cfg.contains("publish-jobs = [\"homebrew\"]"),
        "dist-workspace.toml must enable homebrew in installers and publish-jobs"
    );
    for target in [
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "aarch64-unknown-linux-gnu",
        "x86_64-unknown-linux-gnu",
    ] {
        assert!(
            dist_cfg.contains(&format!("\"{target}\"")),
            "dist-workspace.toml must include target {target}"
        );
    }
    assert!(
        dist_cfg.contains("unix-archive = \".tar.gz\""),
        "dist-workspace.toml must configure unix-archive = \".tar.gz\""
    );
    assert!(
        dist_cfg.contains("github-build-setup = \"../build-setup.yml\""),
        "dist-workspace.toml must point github-build-setup to ../build-setup.yml (relative to .github/workflows/)"
    );
    assert!(
        dist_cfg.contains("[dist.github-action-commits]"),
        "dist-workspace.toml must pin actions via [dist.github-action-commits]"
    );

    let cli_cargo = read_repo_file("crates/grein-cli/Cargo.toml");
    let cli_desc = extract_package_description(&cli_cargo);
    assert!(
        !cli_desc.is_empty(),
        "crates/grein-cli/Cargo.toml description must not be empty"
    );
    assert!(
        cli_desc.chars().count() <= 80,
        "crates/grein-cli/Cargo.toml description exceeds 80-character Homebrew limit ({} chars): {}",
        cli_desc.chars().count(),
        cli_desc
    );

    let root_cargo_path = manifest_dir.join("../..").join("Cargo.toml");
    let root_cargo = fs::read_to_string(&root_cargo_path)
        .unwrap_or_else(|e| panic!("Failed to read {:?}: {}", root_cargo_path, e));
    assert!(
        root_cargo.contains("[profile.dist]"),
        "root Cargo.toml must define [profile.dist]"
    );

    let release_yml = read_repo_file(".github/workflows/release.yml");
    assert!(
        release_yml.contains("autogenerated by dist"),
        "release.yml must be generated by cargo-dist"
    );
    assert_uses_pinned_to_sha("release.yml", &release_yml);
    assert!(
        release_yml.contains("HOMEBREW_TAP_TOKEN"),
        "release.yml must reference HOMEBREW_TAP_TOKEN"
    );
    assert!(
        !release_yml.contains("vhs-action"),
        "release.yml must not reference vhs-action (demo recording lives in demo.yml)"
    );

    let demo_yml = read_repo_file(".github/workflows/demo.yml");
    assert_workflow_hygiene("demo.yml", &demo_yml);
    assert!(
        demo_yml.contains("release:")
            && demo_yml.contains("published")
            && demo_yml.contains("workflow_dispatch"),
        "demo.yml must trigger on release (published) and workflow_dispatch"
    );

    let build_setup = read_repo_file(".github/build-setup.yml");
    assert!(
        build_setup.contains("runner.os == 'macOS'")
            && build_setup.contains("MACOSX_DEPLOYMENT_TARGET=13.0"),
        ".github/build-setup.yml must set MACOSX_DEPLOYMENT_TARGET=13.0 on macOS"
    );
}
