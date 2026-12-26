use std::collections::BTreeMap;

use super::*;

#[test]
fn crit08_profile_and_mcp_debug_redact_secret_values() {
    let secret = "super-secret-value-98765";
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".into(), format!("Bearer {secret}"));
    let mut env = BTreeMap::new();
    env.insert("API_TOKEN".into(), secret.into());

    let mcp = McpServerConfig {
        name: "srv".into(),
        transport: McpTransport::Http,
        url: Some("https://example.test".into()),
        headers,
        env: env.clone(),
        ..McpServerConfig::default()
    };
    let profile = ProfileConfig {
        name: "prod".into(),
        mcp_servers: vec![mcp.clone()],
        env,
        ..ProfileConfig::default()
    };

    let mcp_dbg = format!("{mcp:?}");
    assert!(mcp_dbg.contains("Authorization"));
    assert!(mcp_dbg.contains("API_TOKEN"));
    assert!(mcp_dbg.contains("[REDACTED]"));
    assert!(!mcp_dbg.contains(secret));

    let profile_dbg = format!("{profile:?}");
    assert!(profile_dbg.contains("Authorization"));
    assert!(profile_dbg.contains("API_TOKEN"));
    assert!(profile_dbg.contains("[REDACTED]"));
    assert!(!profile_dbg.contains(secret));
}

#[test]
fn nit05_profile_validate_rejects_nul_and_privileged_podman_extra_args() {
    for bad_arg in [
        "--privileged",
        "--privileged=true",
        "--cap-add",
        "--cap-add=SYS_ADMIN",
        "--security-opt=seccomp=unconfined",
        "--device=/dev/kvm",
        "--pid=host",
        "--network=host",
        "--net=host",
        "--ipc=host",
        "--uts=host",
        "--cgroupns=host",
        "--userns=host",
        "--pod",
        "--pod=host",
        "--volume=/:/host",
        "--volumes-from=other",
        "-v",
        "-tv",
        "-iv",
        "-tv/:/host",
        "-v/:/host",
        "--mount=type=bind,source=/,target=/host",
        "--rootfs=/tmp/root",
        "--hooks-dir=/tmp/hooks",
        "--device-cgroup-rule=a *:* rwm",
        "--group-add=keep-groups",
        "--uidmap=0:0:1",
        "--gidmap=0:0:1",
        "--env-file=/etc/shadow",
        "--env-host",
        "--secret=my_secret",
        "--oom-kill-disable",
        "--runtime=/tmp/evil-runtime",
        "--runtime-flag=debug",
        "--init-path=/tmp/evil-init",
        "--cdi-spec-dir=/tmp/cdi",
        "--subuidname=root",
        "--subgidname=root",
        "--hostuser=root",
        "--chrootdirs=/",
        "--user=0",
        "-u",
        "-u0",
        "-u0:0",
        "-uroot",
        "-tu0",
        "-iu0",
        "-Pu0",
        "--pod-id-file=/tmp/p",
        "--pidfile=/tmp/pod.pid",
        "--cidfile=/tmp/pod.cid",
        "--conmon-pidfile=/tmp/conmon.pid",
        "--authfile=/tmp/auth.json",
        "--cgroup-parent=/",
        "--log-opt=path=/tmp/out",
        "--cpus=2\0",
        "--memory=1g\n",
    ] {
        let profile = ProfileConfig {
            name: "sandbox".into(),
            isolation: IsolationConfig {
                backend: IsolationBackend::Podman,
                isolate_host_config: true,
                podman: Some(PodmanProfileConfig {
                    image: "ghcr.io/example/agent:latest".into(),
                    extra_args: vec![bad_arg.into()],
                    ..PodmanProfileConfig::default()
                }),
            },
            ..ProfileConfig::default()
        };
        assert!(
            profile.validate().is_err(),
            "expected validate() error for extra_args containing {bad_arg:?}"
        );
    }

    let valid = ProfileConfig {
        name: "sandbox".into(),
        isolation: IsolationConfig {
            backend: IsolationBackend::Podman,
            isolate_host_config: true,
            podman: Some(PodmanProfileConfig {
                image: "ghcr.io/example/agent:latest".into(),
                extra_args: vec![
                    "--cpus=2".into(),
                    "--memory=2g".into(),
                    "--init".into(),
                    "-eFOO=uv".into(),
                ],
                ..PodmanProfileConfig::default()
            }),
        },
        ..ProfileConfig::default()
    };
    assert!(valid.validate().is_ok());
}
