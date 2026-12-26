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
    assert!(args.iter().any(|a| a == "--security-opt=no-new-privileges:true"));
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
        vec!["-e", "SECRET=value"],
        vec!["-eSECRET=value"],
        vec!["-te", "SECRET=value"],
    ] {
        let mut spec = base_run_spec();
        spec.extra_args = bad.iter().map(|s| (*s).to_string()).collect();
        assert!(
            rt.build_stdio_command(&spec).is_err(),
            "expected rejection for extra_args {bad:?}"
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
    }

    let mut ok_spec = base_run_spec();
    ok_spec.extra_args = vec![
        "--tmpfs".to_string(),
        "/tmp:rw,noexec,nosuid,nodev,size=64m".to_string(),
    ];
    assert!(rt.build_stdio_command(&ok_spec).is_ok());
}

#[test]
fn network_rejects_host_container_and_ns_modes() {
    let runner = ScriptedRunner::new(vec![]);
    let rt = PodmanCliRuntime::with_runner("podman", runner);
    for bad_net in ["host", "HOST", "container:abc", "ns:/proc/1/ns/net"] {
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

    let mut ok_spec = base_run_spec();
    ok_spec.network = Some("none".to_string());
    assert!(rt.build_stdio_command(&ok_spec).is_ok());
}

#[test]
fn mount_source_rejects_traversal_and_sensitive_host_paths() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad_src in [
        "/",
        "/etc",
        "/etc/passwd",
        "/proc",
        "/proc/self/environ",
        "/sys",
        "/dev",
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

#[test]
fn validate_workdir_requires_leading_slash_and_rejects_control_chars() {
    let rt = PodmanCliRuntime::with_runner("podman", ScriptedRunner::new(vec![]));
    for bad_wd in ["workspace", "./workspace", "-w", "/ws\tdir", "/ws\x1bdir", "/ws\0dir"] {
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
fn ensure_pod_and_remove_pod_enforce_managed_label() {
    let unmanaged_spec = PodSpec {
        name: "grein-pod-unmanaged".to_string(),
        network: "none".to_string(),
        ..Default::default()
    };

    let reuse_unmanaged_runner = ScriptedRunner::new(vec![
        ok_out(""),
        ok_out(r#"{"Name":"grein-pod-unmanaged","Labels":{"owner":"other"}}"#),
    ]);
    let rt = PodmanCliRuntime::with_runner("podman", reuse_unmanaged_runner);
    assert!(rt.ensure_pod(&unmanaged_spec).is_err());

    let race_unmanaged_runner = ScriptedRunner::new(vec![
        err_out(1, ""),
        err_out(125, "name is already exists"),
        ok_out(r#"[{"Name":"grein-pod-unmanaged","Labels":null}]"#),
    ]);
    let rt_race = PodmanCliRuntime::with_runner("podman", race_unmanaged_runner);
    assert!(rt_race.ensure_pod(&unmanaged_spec).is_err());

    let reuse_managed_runner = ScriptedRunner::new(vec![
        ok_out(""),
        ok_out(r#"[{"Name":"grein-pod-managed","Labels":{"grein.managed":"true"}}]"#),
    ]);
    let rt_ok = PodmanCliRuntime::with_runner("podman", reuse_managed_runner);
    assert_eq!(
        rt_ok
            .ensure_pod(&PodSpec {
                name: "grein-pod-managed".to_string(),
                network: "none".to_string(),
                ..Default::default()
            })
            .expect("reuse managed pod"),
        "grein-pod-managed"
    );

    let rm_unmanaged_runner = ScriptedRunner::new(vec![ok_out(
        r#"{"Name":"grein-pod-unmanaged","Labels":{}}"#,
    )]);
    let rt_rm_bad = PodmanCliRuntime::with_runner("podman", rm_unmanaged_runner.clone());
    assert!(rt_rm_bad.remove_pod("grein-pod-unmanaged", true).is_err());
    assert!(
        !rm_unmanaged_runner
            .calls()
            .iter()
            .any(|args| args.iter().any(|a| a == "rm")),
        "must not invoke pod rm on unmanaged pod"
    );

    let rm_missing_runner =
        ScriptedRunner::new(vec![err_out(125, "no pod with name or id found")]);
    let rt_rm_missing = PodmanCliRuntime::with_runner("podman", rm_missing_runner);
    assert!(rt_rm_missing.remove_pod("grein-pod-missing", true).is_ok());

    let rm_managed_runner = ScriptedRunner::new(vec![
        ok_out(r#"{"Name":"grein-pod-managed","Labels":{"grein.managed":"true"}}"#),
        ok_out(""),
    ]);
    let rt_rm_ok = PodmanCliRuntime::with_runner("podman", rm_managed_runner.clone());
    assert!(rt_rm_ok.remove_pod("grein-pod-managed", true).is_ok());
    assert!(rm_managed_runner
        .calls()
        .iter()
        .any(|args| args.as_slice() == ["pod", "rm", "-f", "grein-pod-managed"]));
}
