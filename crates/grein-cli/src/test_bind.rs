use std::collections::VecDeque;
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::Duration;

use grein_workspace::{
    ContainerError, ContainerExecSpec, ContainerRunSpec, ContainerRuntimePort,
    ContainerRuntimeStatus, PodInfo, PodSpec,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) struct ScriptedContainerRuntime {
    availability: ContainerRuntimeStatus,
    managed_pods: Mutex<Vec<PodInfo>>,
    sidecar_outcomes: Mutex<VecDeque<Result<Option<String>, ContainerError>>>,
    ensure_pod_calls: Mutex<Vec<String>>,
    removed_pods: Mutex<Vec<String>>,
    remove_started: Mutex<Option<mpsc::Sender<()>>>,
    allow_remove_finish: Mutex<Option<mpsc::Receiver<()>>>,
}

impl ScriptedContainerRuntime {
    pub(crate) fn new() -> Self {
        Self::with_availability(ContainerRuntimeStatus {
            available: true,
            runtime_name: "podman-stub".to_string(),
            version: Some("podman version 5.0.0-stub".to_string()),
            detail: "podman-stub available".to_string(),
        })
    }

    pub(crate) fn with_availability(availability: ContainerRuntimeStatus) -> Self {
        Self {
            availability,
            managed_pods: Mutex::new(Vec::new()),
            sidecar_outcomes: Mutex::new(VecDeque::new()),
            ensure_pod_calls: Mutex::new(Vec::new()),
            removed_pods: Mutex::new(Vec::new()),
            remove_started: Mutex::new(None),
            allow_remove_finish: Mutex::new(None),
        }
    }

    pub(crate) fn with_managed_pods(self, pods: Vec<PodInfo>) -> Self {
        *lock(&self.managed_pods) = pods;
        self
    }

    pub(crate) fn with_sidecar_outcomes(
        self,
        outcomes: impl IntoIterator<Item = Result<Option<String>, ContainerError>>,
    ) -> Self {
        *lock(&self.sidecar_outcomes) = outcomes.into_iter().collect();
        self
    }

    pub(crate) fn with_remove_pod_gate(
        self,
        started_tx: mpsc::Sender<()>,
        release_rx: mpsc::Receiver<()>,
    ) -> Self {
        *lock(&self.remove_started) = Some(started_tx);
        *lock(&self.allow_remove_finish) = Some(release_rx);
        self
    }

    pub(crate) fn removed_pods(&self) -> Vec<String> {
        lock(&self.removed_pods).clone()
    }

    pub(crate) fn ensure_pod_calls(&self) -> Vec<String> {
        lock(&self.ensure_pod_calls).clone()
    }

    pub(crate) fn clear_ensure_pod_calls(&self) {
        lock(&self.ensure_pod_calls).clear();
    }
}

impl ContainerRuntimePort for ScriptedContainerRuntime {
    fn runtime_name(&self) -> &str {
        &self.availability.runtime_name
    }

    fn check_availability(&self) -> ContainerRuntimeStatus {
        self.availability.clone()
    }

    fn ensure_pod(&self, spec: &PodSpec) -> Result<String, ContainerError> {
        lock(&self.ensure_pod_calls).push(spec.name.clone());
        Ok(spec.name.clone())
    }

    fn start_sidecar(&self, spec: &ContainerRunSpec) -> Result<String, ContainerError> {
        let fallback_name = || {
            spec.container_name
                .clone()
                .unwrap_or_else(|| "sidecar-0".to_string())
        };
        match lock(&self.sidecar_outcomes).pop_front() {
            Some(Ok(Some(id))) => Ok(id),
            Some(Ok(None)) | None => Ok(fallback_name()),
            Some(Err(err)) => Err(err),
        }
    }

    fn build_stdio_command(
        &self,
        spec: &ContainerRunSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        Ok(("podman".to_string(), spec.command.clone()))
    }

    fn build_exec_command(
        &self,
        spec: &ContainerExecSpec,
    ) -> Result<(String, Vec<String>), ContainerError> {
        Ok(("podman".to_string(), spec.command.clone()))
    }

    fn remove_pod(&self, pod_name: &str, _force: bool) -> Result<(), ContainerError> {
        lock(&self.removed_pods).push(pod_name.to_string());
        let started_tx = lock(&self.remove_started).take();
        if let Some(tx) = started_tx {
            let _ = tx.send(());
        }
        let release_rx = lock(&self.allow_remove_finish).take();
        if let Some(rx) = release_rx {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        Ok(())
    }

    fn list_managed_pods(&self) -> Result<Vec<PodInfo>, ContainerError> {
        Ok(lock(&self.managed_pods).clone())
    }
}
