use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::port::{
    ContainerCommandOutput, ContainerCommandRunner, ContainerError, ContainerMount,
    ContainerRunSpec, ContainerRuntimePort, PodSpec,
};
use super::PodmanCliRuntime;

type CannedResponse = Result<ContainerCommandOutput, ContainerError>;

struct ScriptedRunner {
    responses: Mutex<VecDeque<CannedResponse>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl ScriptedRunner {
    fn new(responses: Vec<CannedResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl ContainerCommandRunner for ScriptedRunner {
    fn run(
        &self,
        _program: &str,
        args: &[String],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        self.calls.lock().unwrap().push(args.to_vec());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(ContainerCommandOutput {
                    status_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
    }
}

fn ok_out(stdout: &str) -> CannedResponse {
    Ok(ContainerCommandOutput {
        status_code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
    })
}

fn err_out(status_code: i32, stderr: &str) -> CannedResponse {
    Ok(ContainerCommandOutput {
        status_code,
        stdout: String::new(),
        stderr: stderr.to_string(),
    })
}

fn base_run_spec() -> ContainerRunSpec {
    ContainerRunSpec {
        image: "ghcr.io/grein/dev:1".to_string(),
        ..Default::default()
    }
}

#[test]
fn build_run_args_always_emits_no_new_privileges() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    let (_prog, args) = rt
        .build_stdio_command(&base_run_spec())
        .expect("build_stdio_command");
    assert!(args
        .iter()
        .any(|a| a == "--security-opt=no-new-privileges:true"));
}

#[test]
fn extra_args_rejects_log_driver_log_opt_oom_kill_and_env_values() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad in [
        vec!["--oom-kill-disable"],
        vec!["--log-driver", "k8s-file"],
        vec!["--log-driver=k8s-file"],
        vec!["--log-opt", "path=/tmp/pwn"],
        vec!["--env=SECRET=value"],
        vec!["--env", "SECRET=value"],
        vec!["--env", "-API_KEY=secret"],
        vec!["-e", "SECRET=value"],
        vec!["-e", "-API_KEY=secret"],
        vec!["-e=SECRET=value"],
        vec!["-eSECRET=value"],
        vec!["-te", "SECRET=value"],
        vec!["SECRET=value"],
    ] {
        let mut spec = base_run_spec();
        spec.extra_args = bad.iter().map(|s| (*s).to_string()).collect();
        let err = rt
            .build_stdio_command(&spec)
            .expect_err(&format!("expected rejection for extra_args {bad:?}"))
            .to_string();
        assert!(
            !err.contains("SECRET") && !err.contains("secret") && !err.contains("=value"),
            "error message leaked secret for {bad:?}: {err}"
        );
    }

    let mut ok_spec = base_run_spec();
    ok_spec.extra_args = vec!["-e".to_string(), "API_KEY".to_string()];
    assert!(rt.build_stdio_command(&ok_spec).is_ok());
}

#[test]
fn extra_args_hardens_tmpfs_targets_and_options() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad in [
        "/etc/grein:rw,noexec,nosuid,nodev",
        "/etc/grein/mcp.json:rw,noexec",
        "/etc:rw,noexec",
        "/:rw,noexec",
        "/tmp/../etc/grein:rw,noexec",
        "/tmp:rw,exec,nosuid,nodev",
        "/tmp:rw,EXEC",
        "/tmp:rw,suid",
        "/tmp:rw,dev",
        "/tmp:exec=1",
    ] {
        let mut spec = base_run_spec();
        spec.extra_args = vec!["--tmpfs".to_string(), bad.to_string()];
        assert!(
            rt.build_stdio_command(&spec).is_err(),
            "expected tmpfs rejection for {bad:?}"
        );
        let mut inline_spec = base_run_spec();
        inline_spec.extra_args = vec![format!("--tmpfs={bad}")];
        assert!(
            rt.build_stdio_command(&inline_spec).is_err(),
            "expected inline --tmpfs= rejection for {bad:?}"
        );
    }

    for ok_args in [
        vec![
            "--tmpfs".to_string(),
            "/tmp:rw,noexec,nosuid,nodev,size=64m".to_string(),
        ],
        vec!["--tmpfs".to_string(), "/tmp".to_string()],
        vec!["--tmpfs=/tmp:rw,noexec,nosuid,nodev".to_string()],
        vec!["--tmpfs=/tmp".to_string()],
    ] {
        let mut ok_spec = base_run_spec();
        ok_spec.extra_args = ok_args.clone();
        assert!(
            rt.build_stdio_command(&ok_spec).is_ok(),
            "expected tmpfs acceptance for {ok_args:?}"
        );
    }
}

#[test]
fn network_rejects_host_container_and_ns_modes() {
    let runner = ScriptedRunner::new(vec![]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    for bad_net in [
        "host",
        "HOST",
        "container:abc",
        "CONTAINER:abc",
        "ns:/proc/1/ns/net",
        "NS:/proc/1/ns/net",
        "slirp4netns:allow_host_loopback=true",
        "SLIRP4NETNS:ALLOW_HOST_LOOPBACK=true",
        "pasta:--map-gw",
        "pasta:--map-host-loopback=10.0.2.2",
        "pasta:--map-guest-addr=10.0.2.2",
        "bridge:host-gw",
    ] {
        let mut run_spec = base_run_spec();
        run_spec.network = Some(bad_net.to_string());
        assert!(
            rt.build_stdio_command(&run_spec).is_err(),
            "run must reject network {bad_net:?}"
        );
        let pod_spec = PodSpec {
            name: "grein-pod-test-1".to_string(),
            network: bad_net.to_string(),
            ..Default::default()
        };
        assert!(
            rt.ensure_pod(&pod_spec).is_err(),
            "ensure_pod must reject network {bad_net:?}"
        );
    }

    for ok_net in ["none", "pasta:--no-map-gw"] {
        let mut ok_spec = base_run_spec();
        ok_spec.network = Some(ok_net.to_string());
        assert!(
            rt.build_stdio_command(&ok_spec).is_ok(),
            "expected network acceptance for {ok_net:?}"
        );
    }
}

#[test]
fn mount_source_rejects_traversal_and_sensitive_host_paths() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad_src in [
        "/",
        "/etc",
        "/etc/passwd",
        "/private/etc",
        "/private/etc/hosts",
        "/proc",
        "/proc/self/environ",
        "/sys",
        "/dev",
        "/run",
        "/var/run",
        "/private/var/run",
        "/run/podman",
        "/run/user",
        "/run/user/1000/podman",
        "/var/run/docker.sock",
        "/run/podman/podman.sock",
        "/run/user/1000/podman/podman.sock",
        "/tmp/foo/../bar",
    ] {
        let mut spec = base_run_spec();
        spec.mounts = vec![ContainerMount {
            source: PathBuf::from(bad_src),
            target: "/workspace".to_string(),
            read_only: true,
        }];
        assert!(
            rt.build_stdio_command(&spec).is_err(),
            "expected mount source rejection for {bad_src:?}"
        );
    }

    for ok_src in ["/tmp/safe-ws", "/etcetera/project"] {
        let mut spec = base_run_spec();
        spec.mounts = vec![ContainerMount {
            source: PathBuf::from(ok_src),
            target: "/workspace".to_string(),
            read_only: true,
        }];
        assert!(
            rt.build_stdio_command(&spec).is_ok(),
            "expected mount source accepted for {ok_src:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn mount_source_rejects_symlink_targeting_sensitive_host_path() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::TempDir::new().expect("tempdir");
    let link_to_etc = temp.path().join("etc-link");
    symlink("/etc", &link_to_etc).expect("symlink /etc");
    let dangling_link = temp.path().join("dangling-link");
    symlink("/etc/definitely-missing-grein-test", &dangling_link).expect("dangling symlink");

    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad_src in [
        link_to_etc.clone(),
        link_to_etc.join("nonexistent-child"),
        dangling_link,
    ] {
        let mut spec = base_run_spec();
        spec.mounts = vec![ContainerMount {
            source: bad_src.clone(),
            target: "/workspace".to_string(),
            read_only: true,
        }];
        assert!(
            rt.build_stdio_command(&spec).is_err(),
            "expected symlink mount source rejection for {}",
            bad_src.display()
        );
    }
}

#[cfg(unix)]
#[test]
fn mount_source_rejects_symlink_targeting_path_with_colon() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::TempDir::new().expect("tempdir");
    let colon_dir = temp.path().join("dir:with:colon");
    std::fs::create_dir(&colon_dir).expect("create colon_dir");
    let link_to_colon = temp.path().join("colon-link");
    symlink(&colon_dir, &link_to_colon).expect("symlink colon_dir");

    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    let mut spec = base_run_spec();
    spec.mounts = vec![ContainerMount {
        source: link_to_colon,
        target: "/workspace".to_string(),
        read_only: true,
    }];
    assert!(
        rt.build_stdio_command(&spec).is_err(),
        "expected symlink mount source with colon target to be rejected"
    );
}

#[cfg(unix)]
#[test]
fn mount_source_benign_symlink_emits_canonical_target_in_run_args() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::TempDir::new().expect("tempdir");
    let real_dir = temp.path().join("real-workspace");
    std::fs::create_dir(&real_dir).expect("create real-workspace");
    let canonical_target = std::fs::canonicalize(&real_dir).expect("canonicalize real-workspace");
    let link_path = temp.path().join("ws-link");
    symlink(&real_dir, &link_path).expect("symlink real-workspace");

    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    let mut spec = base_run_spec();
    spec.mounts = vec![ContainerMount {
        source: link_path,
        target: "/workspace".to_string(),
        read_only: true,
    }];
    let (_prog, args) = rt
        .build_stdio_command(&spec)
        .expect("expected benign symlink mount to succeed");
    let expected = format!("{}:/workspace:ro", canonical_target.display());
    assert!(
        args.windows(2).any(|w| w[0] == "-v" && w[1] == expected),
        "expected args to contain `-v {expected}`, got {args:?}"
    );
}

#[test]
fn validate_workdir_requires_leading_slash_and_rejects_control_chars() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad_wd in [
        "workspace",
        "./workspace",
        "-w",
        "/ws\tdir",
        "/ws\x1bdir",
        "/ws\0dir",
    ] {
        let mut spec = base_run_spec();
        spec.workdir = Some(bad_wd.to_string());
        assert!(
            rt.build_stdio_command(&spec).is_err(),
            "expected workdir rejection for {bad_wd:?}"
        );
    }

    let mut ok_spec = base_run_spec();
    ok_spec.workdir = Some("/workspace/sub dir".to_string());
    assert!(rt.build_stdio_command(&ok_spec).is_ok());
}

#[test]
fn ensure_pod_rejects_reusing_existing_unmanaged_pod() {
    let unmanaged_spec = PodSpec {
        name: "grein-pod-unmanaged".to_string(),
        network: "none".to_string(),
        ..Default::default()
    };
    let runner = ScriptedRunner::new(vec![
        ok_out(""),
        ok_out(r#"{"Name":"grein-pod-unmanaged","Labels":{"owner":"other"}}"#),
    ]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    assert!(rt.ensure_pod(&unmanaged_spec).is_err());
}

#[test]
fn ensure_pod_rejects_raced_unmanaged_pod() {
    let unmanaged_spec = PodSpec {
        name: "grein-pod-unmanaged".to_string(),
        network: "none".to_string(),
        ..Default::default()
    };
    let runner = ScriptedRunner::new(vec![
        err_out(1, ""),
        err_out(125, "name is already exists"),
        ok_out(r#"[{"Name":"grein-pod-unmanaged","Labels":null}]"#),
    ]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    assert!(rt.ensure_pod(&unmanaged_spec).is_err());
}

#[test]
fn ensure_pod_reuses_existing_managed_pod() {
    let runner = ScriptedRunner::new(vec![
        ok_out(""),
        ok_out(r#"[{"Name":"grein-pod-managed","Labels":{"grein.managed":"true"}}]"#),
    ]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    assert_eq!(
        rt.ensure_pod(&PodSpec {
            name: "grein-pod-managed".to_string(),
            network: "none".to_string(),
            ..Default::default()
        })
        .expect("reuse managed pod"),
        "grein-pod-managed"
    );
}

#[test]
fn ensure_pod_fails_closed_when_pod_exists_exits_unexpectedly_with_empty_stderr() {
    let runner = ScriptedRunner::new(vec![err_out(125, "")]);
    let rt = PodmanCliRuntime::with_runner("podman", runner.clone());
    let err = rt.ensure_pod(&PodSpec {
        name: "grein-pod-check".to_string(),
        network: "none".to_string(),
        ..Default::default()
    });
    assert!(err.is_err());
    assert!(
        !runner
            .calls()
            .iter()
            .any(|args| args.iter().any(|a| a == "create")),
        "must not invoke pod create when pod exists fails unexpectedly"
    );
}

#[test]
fn ensure_pod_fails_closed_when_pod_inspect_fails() {
    let runner = ScriptedRunner::new(vec![ok_out(""), err_out(125, "internal podman failure")]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    assert!(rt
        .ensure_pod(&PodSpec {
            name: "grein-pod-inspect-fail".to_string(),
            network: "none".to_string(),
            ..Default::default()
        })
        .is_err());
}

#[test]
fn remove_pod_rejects_unmanaged_pod_without_invoking_rm() {
    let runner = ScriptedRunner::new(vec![ok_out(
        r#"{"Name":"grein-pod-unmanaged","Labels":{}}"#,
    )]);
    let rt = PodmanCliRuntime::with_runner("podman", runner.clone());
    assert!(rt.remove_pod("grein-pod-unmanaged", true).is_err());
    assert!(
        !runner
            .calls()
            .iter()
            .any(|args| args.iter().any(|a| a == "rm")),
        "must not invoke pod rm on unmanaged pod"
    );
}

#[test]
fn remove_pod_is_idempotent_when_pod_is_missing() {
    let runner = ScriptedRunner::new(vec![err_out(125, "no pod with name or id found")]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    assert!(rt.remove_pod("grein-pod-missing", true).is_ok());
}

#[test]
fn remove_pod_removes_managed_pod_with_force() {
    let runner = ScriptedRunner::new(vec![
        ok_out(r#"{"Name":"grein-pod-managed","Labels":{"grein.managed":"true"}}"#),
        ok_out(""),
    ]);
    let rt = PodmanCliRuntime::with_runner("podman", runner.clone());
    assert!(rt.remove_pod("grein-pod-managed", true).is_ok());
    assert!(runner
        .calls()
        .iter()
        .any(|args| args.as_slice() == ["pod", "rm", "-f", "grein-pod-managed"]));
}

#[test]
fn remove_pod_fails_closed_when_pod_inspect_fails() {
    let runner = ScriptedRunner::new(vec![err_out(125, "storage lock timeout")]);
    let rt = PodmanCliRuntime::with_runner("podman", runner.clone());
    assert!(rt.remove_pod("grein-pod-inspect-fail", true).is_err());
    assert!(
        !runner
            .calls()
            .iter()
            .any(|args| args.iter().any(|a| a == "rm")),
        "must not invoke pod rm when pod inspect fails"
    );
}
