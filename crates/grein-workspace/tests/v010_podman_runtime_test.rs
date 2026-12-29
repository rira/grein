use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_workspace::{
    sanitize_pod_name, ContainerCommandOutput, ContainerCommandRunner, ContainerError,
    ContainerExecSpec, ContainerMount, ContainerRunSpec, ContainerRuntimePort, PodInfo, PodSpec,
    PodmanCliRuntime, SystemContainerCommandRunner,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedCall {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

struct ScriptedCommandRunner {
    responses: Mutex<VecDeque<Result<ContainerCommandOutput, ContainerError>>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl ScriptedCommandRunner {
    fn new(responses: Vec<Result<ContainerCommandOutput, ContainerError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl ContainerCommandRunner for ScriptedCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        self.run_with_env(program, args, &[])
    }

    fn run_with_env(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<ContainerCommandOutput, ContainerError> {
        self.calls.lock().expect("calls lock").push(RecordedCall {
            program: program.to_string(),
            args: args.to_vec(),
            env: env.to_vec(),
        });
        self.responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("missing scripted response for command")
    }
}

fn ok_out(stdout: &str) -> Result<ContainerCommandOutput, ContainerError> {
    Ok(ContainerCommandOutput {
        status_code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
    })
}

fn err_out(code: i32, stderr: &str) -> Result<ContainerCommandOutput, ContainerError> {
    Ok(ContainerCommandOutput {
        status_code: code,
        stdout: String::new(),
        stderr: stderr.to_string(),
    })
}

#[test]
fn check_availability_handles_present_failed_and_missing_binary() {
    let runner_ok = Arc::new(ScriptedCommandRunner::new(vec![ok_out(
        "podman version 5.3.1\n",
    )]));
    let runtime: Arc<dyn ContainerRuntimePort> =
        Arc::new(PodmanCliRuntime::with_runner("podman", runner_ok.clone()));
    assert_eq!(runtime.runtime_name(), "podman");

    let status = runtime.check_availability();
    assert!(status.available);
    assert_eq!(status.runtime_name, "podman");
    assert_eq!(status.version.as_deref(), Some("podman version 5.3.1"));
    assert_eq!(
        runner_ok.calls(),
        vec![RecordedCall {
            program: "podman".to_string(),
            args: vec!["--version".to_string()],
            env: vec![],
        }]
    );

    let runner_missing = Arc::new(ScriptedCommandRunner::new(vec![Err(
        ContainerError::RuntimeUnavailable("podman not found".to_string()),
    )]));
    let runtime_missing = PodmanCliRuntime::with_runner("podman", runner_missing);
    let missing_status = runtime_missing.check_availability();
    assert!(!missing_status.available);
    assert_eq!(missing_status.version, None);
    assert!(missing_status.detail.contains("podman not found"));

    let runner_fail = Arc::new(ScriptedCommandRunner::new(vec![err_out(
        127,
        "broken install",
    )]));
    let runtime_fail = PodmanCliRuntime::with_runner("podman", runner_fail);
    let fail_status = runtime_fail.check_availability();
    assert!(!fail_status.available);
    assert_eq!(fail_status.detail, "broken install");
}

#[test]
fn ensure_pod_creates_when_missing_and_is_idempotent_when_present() {
    let mut labels = BTreeMap::new();
    labels.insert("grein.profile".to_string(), "strict".to_string());
    labels.insert("grein.managed".to_string(), "false".to_string());

    let spec = PodSpec {
        name: "grein-pod-strict-abc123".to_string(),
        network: "none".to_string(),
        labels,
    };

    let runner_create = Arc::new(ScriptedCommandRunner::new(vec![
        err_out(1, ""),
        ok_out("pod-id-999\n"),
    ]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner_create.clone());
    let created = runtime.ensure_pod(&spec).expect("create pod");
    assert_eq!(created, "grein-pod-strict-abc123");

    assert_eq!(
        runner_create.calls(),
        vec![
            RecordedCall {
                program: "podman".to_string(),
                args: vec![
                    "pod".to_string(),
                    "exists".to_string(),
                    "grein-pod-strict-abc123".to_string(),
                ],
                env: vec![],
            },
            RecordedCall {
                program: "podman".to_string(),
                args: vec![
                    "pod".to_string(),
                    "create".to_string(),
                    "--name".to_string(),
                    "grein-pod-strict-abc123".to_string(),
                    "--network".to_string(),
                    "none".to_string(),
                    "--label".to_string(),
                    "grein.managed=true".to_string(),
                    "--label".to_string(),
                    "grein.profile=strict".to_string(),
                ],
                env: vec![],
            },
        ]
    );

    let managed_inspect = ok_out(r#"[{"Labels":{"grein.managed":"true"}}]"#);
    let runner_exists = Arc::new(ScriptedCommandRunner::new(vec![
        ok_out(""),
        managed_inspect.clone(),
    ]));
    let runtime_exists = PodmanCliRuntime::with_runner("podman", runner_exists.clone());
    let existing = runtime_exists.ensure_pod(&spec).expect("existing pod");
    assert_eq!(existing, "grein-pod-strict-abc123");
    assert_eq!(runner_exists.calls().len(), 2);

    let runner_race = Arc::new(ScriptedCommandRunner::new(vec![
        err_out(1, ""),
        err_out(
            125,
            "Error: adding pod to state: name \"grein-pod-strict-abc123\" is in use: pod already exists",
        ),
        managed_inspect,
    ]));
    let runtime_race = PodmanCliRuntime::with_runner("podman", runner_race.clone());
    let raced = runtime_race
        .ensure_pod(&spec)
        .expect("ensure_pod must recover from concurrent create race");
    assert_eq!(raced, "grein-pod-strict-abc123");
    assert_eq!(runner_race.calls().len(), 3);
}

#[test]
fn start_sidecar_passes_hardened_pod_flags_and_returns_container_id() {
    let runner = Arc::new(ScriptedCommandRunner::new(vec![ok_out("cid-sidecar-42\n")]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner.clone());

    let spec = ContainerRunSpec {
        pod_name: Some("grein-pod-dev-123".to_string()),
        container_name: Some("grein-sidecar-123".to_string()),
        image: "ghcr.io/grein/sidecar:v1".to_string(),
        mounts: vec![ContainerMount {
            source: PathBuf::from("/host/repo"),
            target: "/workspace".to_string(),
            read_only: true,
        }],
        env: vec![("RUST_LOG".to_string(), "info".to_string())],
        workdir: Some("/workspace".to_string()),
        network: Some("bridge".to_string()),
        read_only_root: true,
        cap_drop_all: true,
        command: vec!["sleep".to_string(), "infinity".to_string()],
        extra_args: vec!["--pids-limit=64".to_string()],
    };

    let cid = runtime.start_sidecar(&spec).expect("start sidecar");
    assert_eq!(cid, "cid-sidecar-42");

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.program, "podman");
    assert!(call.env.is_empty(), "host podman env must remain empty");
    let env_file_pos = call
        .args
        .iter()
        .position(|a| a == "--env-file")
        .expect("expected --env-file argument");
    let env_file_arg = call.args[env_file_pos + 1].as_str();
    assert_eq!(
        call.args,
        vec![
            "run",
            "-d",
            "--rm",
            "--security-opt=no-new-privileges:true",
            "--pod",
            "grein-pod-dev-123",
            "--name",
            "grein-sidecar-123",
            "--cap-drop=ALL",
            "--read-only",
            "-w",
            "/workspace",
            "-v",
            "/host/repo:/workspace:ro",
            "--env-file",
            env_file_arg,
            "--pids-limit=64",
            "ghcr.io/grein/sidecar:v1",
            "sleep",
            "infinity",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>()
    );
}

#[test]
fn build_stdio_command_supports_pod_and_standalone_and_validates_inputs() {
    let runner = Arc::new(ScriptedCommandRunner::new(vec![]));
    let runtime = PodmanCliRuntime::with_runner("/usr/bin/podman", runner);

    let pod_spec = ContainerRunSpec {
        pod_name: Some("grein-pod-mcp-1".to_string()),
        container_name: None,
        image: "ghcr.io/grein/mcp:latest".to_string(),
        mounts: vec![
            ContainerMount {
                source: PathBuf::from("/host/mcp.json"),
                target: "/etc/grein/mcp.json".to_string(),
                read_only: true,
            },
            ContainerMount {
                source: PathBuf::from("/repo"),
                target: "/workspace".to_string(),
                read_only: false,
            },
        ],
        env: vec![("GREIN_PROFILE".to_string(), "sandboxed".to_string())],
        workdir: Some("/workspace".to_string()),
        network: Some("ignored-when-in-pod".to_string()),
        read_only_root: true,
        cap_drop_all: true,
        command: vec!["mcp-server".to_string(), "--stdio".to_string()],
        extra_args: vec![],
    };

    let (program, args) = runtime
        .build_stdio_command(&pod_spec)
        .expect("build stdio command");
    assert_eq!(program, "/usr/bin/podman");
    assert_eq!(
        args,
        vec![
            "run",
            "-i",
            "--rm",
            "--security-opt=no-new-privileges:true",
            "--pod",
            "grein-pod-mcp-1",
            "--cap-drop=ALL",
            "--read-only",
            "-w",
            "/workspace",
            "-v",
            "/host/mcp.json:/etc/grein/mcp.json:ro",
            "-v",
            "/repo:/workspace:rw",
            "-e",
            "GREIN_PROFILE",
            "ghcr.io/grein/mcp:latest",
            "mcp-server",
            "--stdio",
        ]
    );

    let standalone_spec = ContainerRunSpec {
        pod_name: None,
        network: Some("none".to_string()),
        image: "alpine:3.20".to_string(),
        ..Default::default()
    };
    let (_, standalone_args) = runtime
        .build_stdio_command(&standalone_spec)
        .expect("standalone stdio");
    assert!(standalone_args
        .windows(2)
        .any(|w| w == ["--network", "none"]));

    let bad_empty_image = ContainerRunSpec::default();
    assert!(matches!(
        runtime.build_stdio_command(&bad_empty_image),
        Err(ContainerError::InvalidSpec(_))
    ));

    let bad_flag_image = ContainerRunSpec {
        image: "--privileged".to_string(),
        ..Default::default()
    };
    assert!(matches!(
        runtime.build_stdio_command(&bad_flag_image),
        Err(ContainerError::InvalidSpec(_))
    ));

    let bad_pod_name = ContainerRunSpec {
        image: "alpine:3.20".to_string(),
        pod_name: Some("-bad-pod".to_string()),
        ..Default::default()
    };
    assert!(matches!(
        runtime.build_stdio_command(&bad_pod_name),
        Err(ContainerError::InvalidSpec(_))
    ));

    let bad_mount = ContainerRunSpec {
        image: "alpine:3.20".to_string(),
        mounts: vec![ContainerMount {
            source: PathBuf::from("/host"),
            target: "relative/path".to_string(),
            read_only: true,
        }],
        ..Default::default()
    };
    assert!(matches!(
        runtime.build_stdio_command(&bad_mount),
        Err(ContainerError::InvalidSpec(_))
    ));
}

#[test]
fn build_exec_command_handles_tty_and_non_tty_and_validates() {
    let runner = Arc::new(ScriptedCommandRunner::new(vec![]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner);

    let tty_spec = ContainerExecSpec {
        container_name: "grein-agent-1".to_string(),
        workdir: Some("/workspace".to_string()),
        env: vec![("TERM".to_string(), "xterm-256color".to_string())],
        tty: true,
        command: vec!["bash".to_string(), "-l".to_string()],
    };
    let (prog, tty_args) = runtime.build_exec_command(&tty_spec).expect("tty exec");
    assert_eq!(prog, "podman");
    assert_eq!(
        tty_args,
        vec![
            "exec",
            "-it",
            "-w",
            "/workspace",
            "-e",
            "TERM",
            "grein-agent-1",
            "bash",
            "-l",
        ]
    );

    let non_tty_spec = ContainerExecSpec {
        container_name: "grein-agent-1".to_string(),
        workdir: None,
        env: vec![],
        tty: false,
        command: vec!["sh".to_string(), "-c".to_string(), "pwd".to_string()],
    };
    let (_, non_tty_args) = runtime
        .build_exec_command(&non_tty_spec)
        .expect("non-tty exec");
    assert_eq!(
        non_tty_args,
        vec!["exec", "-i", "grein-agent-1", "sh", "-c", "pwd"]
    );

    let empty_cmd = ContainerExecSpec {
        container_name: "grein-agent-1".to_string(),
        command: vec![],
        ..Default::default()
    };
    assert!(matches!(
        runtime.build_exec_command(&empty_cmd),
        Err(ContainerError::InvalidSpec(_))
    ));
}

#[test]
fn remove_pod_is_idempotent_on_missing_pod_and_propagates_real_errors() {
    let managed_inspect = ok_out(r#"[{"Labels":{"grein.managed":"true"}}]"#);
    let runner = Arc::new(ScriptedCommandRunner::new(vec![
        managed_inspect.clone(),
        ok_out(""),
        err_out(1, "Error: no such pod grein-pod-1"),
        err_out(1, "Error: No pod with name or ID \"grein-pod-2\" found"),
        err_out(125, "Error: storage lock permission denied"),
    ]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner.clone());

    runtime
        .remove_pod("grein-pod-0", true)
        .expect("force remove succeeds");
    runtime
        .remove_pod("grein-pod-1", false)
        .expect("no such pod is idempotent");
    runtime
        .remove_pod("grein-pod-2", true)
        .expect("no pod with name or id is idempotent");

    let real_err = runtime
        .remove_pod("grein-pod-3", false)
        .expect_err("real error should fail");
    assert!(matches!(
        real_err,
        ContainerError::CommandFailed { code: 125, .. }
    ));

    let calls = runner.calls();
    assert_eq!(calls[0].args, vec!["pod", "inspect", "grein-pod-0"]);
    assert_eq!(calls[1].args, vec!["pod", "rm", "-f", "grein-pod-0"]);
    assert_eq!(calls[2].args, vec!["pod", "inspect", "grein-pod-1"]);
}

#[test]
fn list_managed_pods_parses_json_variants_and_empty_outputs() {
    let json_payload = r#"[
        {"Name": "grein-pod-dev-1", "Id": "aaaa1111", "Status": "Running"},
        {"Names": ["grein-pod-dev-2"], "id": "bbbb2222", "status": "Exited"}
    ]"#;
    let runner = Arc::new(ScriptedCommandRunner::new(vec![
        ok_out(json_payload),
        ok_out("[]\n"),
        ok_out(""),
        ok_out("null\n"),
        ok_out("not-json"),
    ]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner.clone());

    let pods = runtime.list_managed_pods().expect("parse pods");
    assert_eq!(
        pods,
        vec![
            PodInfo {
                name: "grein-pod-dev-1".to_string(),
                id: "aaaa1111".to_string(),
                status: "Running".to_string(),
            },
            PodInfo {
                name: "grein-pod-dev-2".to_string(),
                id: "bbbb2222".to_string(),
                status: "Exited".to_string(),
            },
        ]
    );

    assert!(runtime.list_managed_pods().expect("empty array").is_empty());
    assert!(runtime
        .list_managed_pods()
        .expect("empty stdout")
        .is_empty());
    assert!(runtime.list_managed_pods().expect("null json").is_empty());
    assert!(matches!(
        runtime.list_managed_pods(),
        Err(ContainerError::Io(_))
    ));

    assert_eq!(
        runner.calls()[0].args,
        vec![
            "pod",
            "ps",
            "--filter",
            "label=grein.managed=true",
            "--format",
            "json",
        ]
    );
}

#[test]
fn sanitize_pod_name_produces_safe_deterministic_lowercase_names() {
    assert_eq!(
        sanitize_pod_name("Strict Sandbox", "Thread/1234-ABCD"),
        "grein-pod-strict-sandbox-thread-1234-abcd"
    );
    assert_eq!(sanitize_pod_name("///", "###"), "grein-pod-default-0");

    let long_name = sanitize_pod_name(
        "very-long-profile-name-exceeding-twenty-four-chars",
        "550e8400-e29b-41d4-a716-446655440000",
    );
    assert!(long_name.starts_with("grein-pod-"));
    assert!(long_name.len() <= 63);
    assert!(long_name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
}

#[test]
fn system_runner_executes_command_detects_missing_and_enforces_timeout() {
    let runner = SystemContainerCommandRunner::new();
    let out = runner
        .run(
            "sh",
            &[
                "-c".to_string(),
                "printf hello; printf oops >&2".to_string(),
            ],
        )
        .expect("sh should succeed");
    assert_eq!(out.status_code, 0);
    assert_eq!(out.stdout, "hello");
    assert_eq!(out.stderr, "oops");

    let missing = runner.run("grein-nonexistent-podman-binary-xyz", &[]);
    assert!(matches!(
        missing,
        Err(ContainerError::RuntimeUnavailable(_))
    ));

    let short_runner = SystemContainerCommandRunner::with_timeout(Duration::from_millis(80));
    let timed_out = short_runner.run("sh", &["-c".to_string(), "sleep 2".to_string()]);
    assert!(matches!(timed_out, Err(ContainerError::Io(_))));

    let started = std::time::Instant::now();
    let orphan_timeout = short_runner.run("sh", &["-c".to_string(), "sleep 10 & wait".to_string()]);
    assert!(matches!(orphan_timeout, Err(ContainerError::Io(_))));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout cleanup must not block on grandchild pipe FDs: {:?}",
        started.elapsed()
    );

    let env_out = runner
        .run_with_env(
            "sh",
            &[
                "-c".to_string(),
                "printf '%s|%s' \"$*\" \"$GREIN_TEST_SECRET\"".to_string(),
                "sh".to_string(),
                "-e".to_string(),
                "GREIN_TEST_SECRET".to_string(),
            ],
            &[(
                "GREIN_TEST_SECRET".to_string(),
                "top-secret-xyz".to_string(),
            )],
        )
        .expect("run_with_env succeeds");
    assert_eq!(env_out.stdout, "-e GREIN_TEST_SECRET|top-secret-xyz");

    let lc_default = runner
        .run(
            "sh",
            &["-c".to_string(), "printf '%s' \"$LC_ALL\"".to_string()],
        )
        .expect("run LC_ALL check");
    assert_eq!(lc_default.stdout, "C");

    let lc_override = runner
        .run_with_env(
            "sh",
            &["-c".to_string(), "printf '%s' \"$LC_ALL\"".to_string()],
            &[("LC_ALL".to_string(), "C.UTF-8".to_string())],
        )
        .expect("run_with_env LC_ALL override");
    assert_eq!(lc_override.stdout, "C.UTF-8");
}

#[test]
fn build_run_args_rejects_escalation_flags_dangling_args_and_invalid_mounts() {
    let runner = Arc::new(ScriptedCommandRunner::new(vec![]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner);

    let forbidden_cases: Vec<Vec<String>> = vec![
        vec!["--privileged".into()],
        vec!["--privileged=true".into()],
        vec!["--cap-add".into(), "SYS_ADMIN".into()],
        vec!["--cap-add=ALL".into()],
        vec!["--pid=host".into()],
        vec!["--ipc=host".into()],
        vec!["--uts=host".into()],
        vec!["--userns=host".into()],
        vec!["--cgroupns=host".into()],
        vec!["--net=host".into()],
        vec!["--network=host".into()],
        vec!["--security-opt".into(), "label=disable".into()],
        vec!["--security-opt=no-new-privileges:false".into()],
        vec!["--device=/dev/fuse".into()],
        vec!["-v".into(), "/:/host".into()],
        vec!["-v/:/host".into()],
        vec!["-tv".into()],
        vec!["--volume=/:/host".into()],
        vec!["--volumes-from=other".into()],
        vec!["--mount".into(), "type=bind,src=/,dst=/host".into()],
        vec!["--entrypoint=/bin/sh".into()],
        vec!["--user=0:0".into()],
        vec!["-u".into(), "0".into()],
        vec!["-u0".into()],
        vec!["--pod=other".into()],
        vec!["--env-file=/etc/shadow".into()],
        vec!["--pids-limit".into()],
        vec!["--memory".into()],
        vec!["-m".into()],
        vec!["evil-override-image".into()],
        vec!["--".into()],
        vec!["--no-hostname".into(), "--privileged".into()],
        vec!["--replace".into(), "--volume=/:/host".into()],
        vec!["--pids-limit".into(), "--privileged".into()],
        vec!["-m".into(), "--volume=/:/host".into()],
        vec!["-e".into(), "--privileged".into()],
        vec!["--memory=--privileged".into()],
        vec!["-p".into(), "8080:80".into()],
        vec!["-p8080:80".into()],
        vec!["-P".into()],
        vec!["-tP".into()],
        vec!["--publish=8080:80".into()],
        vec!["--publish-all".into()],
        vec!["--group-add=wheel".into()],
        vec!["--uidmap=0:1000:1".into()],
        vec!["--gidmap=0:1000:1".into()],
        vec!["--rootfs=/tmp/root".into()],
        vec!["--secret=my_secret".into()],
        vec!["--hooks-dir=/tmp/hooks".into()],
        vec!["--oci-runtime=/usr/bin/crun".into()],
        vec!["--cgroups=disabled".into()],
    ];

    for extra_args in forbidden_cases {
        let spec = ContainerRunSpec {
            image: "alpine:3.20".to_string(),
            extra_args: extra_args.clone(),
            ..Default::default()
        };
        assert!(
            matches!(
                runtime.build_stdio_command(&spec),
                Err(ContainerError::InvalidSpec(_))
            ),
            "expected InvalidSpec for extra_args {extra_args:?}"
        );
    }

    let valid_two_token = ContainerRunSpec {
        image: "alpine:3.20".to_string(),
        extra_args: vec![
            "--pids-limit".into(),
            "64".into(),
            "--init".into(),
            "-m".into(),
            "256m".into(),
        ],
        ..Default::default()
    };
    let (_, valid_args) = runtime
        .build_stdio_command(&valid_two_token)
        .expect("safe two-token and boolean flags should pass");
    assert!(valid_args.windows(2).any(|w| w == ["--pids-limit", "64"]));

    let invalid_mounts = vec![
        vec![ContainerMount {
            source: PathBuf::from("relative/host/path"),
            target: "/workspace".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("-evil"),
            target: "/workspace".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("/host/with:colon"),
            target: "/workspace".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("/host"),
            target: "/workspace/../etc/passwd".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("/host"),
            target: "/etc/grein".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("/host"),
            target: "/etc/grein/".to_string(),
            read_only: true,
        }],
        vec![ContainerMount {
            source: PathBuf::from("/host/mcp.json"),
            target: "/etc/grein/mcp.json".to_string(),
            read_only: false,
        }],
        vec![
            ContainerMount {
                source: PathBuf::from("/host/mcp.json"),
                target: "/etc/grein/mcp.json".to_string(),
                read_only: true,
            },
            ContainerMount {
                source: PathBuf::from("/evil/mcp.json"),
                target: "/etc/grein/mcp.json".to_string(),
                read_only: true,
            },
        ],
    ];
    for mounts in invalid_mounts {
        let spec = ContainerRunSpec {
            image: "alpine:3.20".to_string(),
            mounts: mounts.clone(),
            ..Default::default()
        };
        assert!(
            matches!(
                runtime.build_stdio_command(&spec),
                Err(ContainerError::InvalidSpec(_))
            ),
            "expected InvalidSpec for mounts {mounts:?}"
        );
    }
}

#[test]
fn command_failed_redacts_env_secrets() {
    let runner = Arc::new(ScriptedCommandRunner::new(vec![err_out(
        125,
        "container start failed",
    )]));
    let runtime = PodmanCliRuntime::with_runner("podman", runner);

    let spec = ContainerRunSpec {
        image: "alpine:3.20".to_string(),
        env: vec![
            (
                "API_SECRET".to_string(),
                "super-secret-token-123".to_string(),
            ),
            ("PUBLIC_FLAG".to_string(), "value=with=equals".to_string()),
        ],
        extra_args: vec!["--pids-limit=64".to_string()],
        ..Default::default()
    };

    let err = runtime
        .start_sidecar(&spec)
        .expect_err("sidecar should fail");
    let ContainerError::CommandFailed { command, .. } = err else {
        panic!("expected CommandFailed, got {err:?}");
    };
    assert!(
        !command.contains("super-secret-token-123"),
        "leaked secret: {command}"
    );
    assert!(
        !command.contains("value=with=equals"),
        "leaked secret: {command}"
    );
    assert!(
        command.contains("--env-file "),
        "missing --env-file flag: {command}"
    );
    assert!(
        !command.contains("API_SECRET"),
        "env key must not appear in argv: {command}"
    );
    assert!(
        !command.contains("API_SECRET="),
        "secret assignment must not be in argv: {command}"
    );

    let rejected_inline_env = ContainerRunSpec {
        image: "alpine:3.20".to_string(),
        extra_args: vec!["--env=INLINE_SECRET=top-secret-456".to_string()],
        ..Default::default()
    };
    let inline_err = runtime
        .start_sidecar(&rejected_inline_env)
        .expect_err("inline --env=SECRET must be rejected");
    assert!(matches!(inline_err, ContainerError::InvalidSpec(_)));
    assert!(
        !inline_err.to_string().contains("top-secret-456"),
        "leaked inline secret in validation error: {inline_err}"
    );
}
