use std::fs;
use std::path::PathBuf;

fn find_flake_path() -> PathBuf {
    let mut current = std::env::current_dir().expect("Failed to get current directory");
    loop {
        let candidate = current.join("flake.nix");
        if candidate.exists() {
            return candidate;
        }
        if !current.pop() {
            break;
        }
    }
    PathBuf::from("flake.nix")
}

#[test]
fn test_dev_shells_default_exists_and_contains_required_packages() {
    let flake_path = find_flake_path();
    assert!(
        flake_path.exists(),
        "flake.nix must exist at workspace root (looked at: {})",
        flake_path.display()
    );

    let content =
        fs::read_to_string(&flake_path).expect("flake.nix must be readable as a UTF-8 string");

    // Verify devShells output definition
    assert!(
        content.contains("devShells"),
        "flake.nix must define a `devShells` output attribute"
    );

    assert!(
        content.contains("default =") || content.contains("default="),
        "flake.nix devShells must define a `default` shell attribute"
    );

    assert!(
        content.contains("mkShell"),
        "devShells.default must be constructed using `mkShell`"
    );

    // nixpkgs `buildRustPackage` dynamically links `-lsqlite3`, so devShells.default mirrors
    // packages.default by providing `pkg-config` and `sqlite` alongside the Rust toolchain.
    let dev_shells = content
        .split("devShells =")
        .nth(1)
        .expect("flake.nix must define `devShells =`");
    let required_packages = [
        "pkgs.rustc",
        "pkgs.cargo",
        "pkgs.rustfmt",
        "pkgs.clippy",
        "pkgs.pkg-config",
        "pkgs.sqlite",
    ];

    for pkg in &required_packages {
        assert!(
            dev_shells.contains(pkg),
            "devShells.default must provide `{}` in its dependencies, but it was not found in flake.nix",
            pkg
        );
    }

    assert!(
        !content.contains("with pkgs;"),
        "flake.nix must use explicit pkgs.<attr> instead of `with pkgs;`"
    );
}

#[test]
fn test_dev_shells_target_systems_supported() {
    let flake_path = find_flake_path();
    assert!(flake_path.exists(), "flake.nix must exist");

    let content = fs::read_to_string(&flake_path).expect("flake.nix must be readable");

    // Ensure development shell is not hardcoded to a single platform
    let systems = ["x86_64-linux", "aarch64-linux"];
    for system in &systems {
        assert!(
            content.contains(system),
            "flake.nix must declare support for `{}` across devShells/packages",
            system
        );
    }
}
