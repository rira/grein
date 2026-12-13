use std::path::PathBuf;
use std::sync::Arc;

use grein_core::model::{Thread, ThreadId};
use grein_core::port::dto::ProviderQuotaSnapshot;

use super::super::types::{parse_typed_id, storage_err, EngineError};
use super::providers::AcpProviderRuntime;
use super::EngineRuntime;

pub(super) struct QuotaService {
    runtime: Arc<EngineRuntime>,
}

impl QuotaService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn provider_quota(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
        let thread_opt = self.resolve_optional_thread(thread_id)?;
        let Some((provider, cwd)) = self.resolve_provider_and_cwd(thread_opt.as_ref())? else {
            return Ok(None);
        };
        let Some(quota_port) = provider.quota_provider.as_ref() else {
            return Ok(None);
        };
        let executable = provider
            .acp_config(&cwd)
            .map(|c| c.command)
            .or_else(|| {
                provider
                    .executable
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .ok_or_else(|| {
                EngineError::Transport(format!(
                    "agent provider `{}` has no executable configured",
                    provider.id
                ))
            })?;

        quota_port
            .fetch_quota(&provider.id, &provider.display_name, &executable, &cwd)
            .await
            .map(Some)
    }

    fn resolve_optional_thread(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Option<Thread>, EngineError> {
        let Some(raw) = thread_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let tid: ThreadId =
            parse_typed_id(raw).ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {raw}")))?;
        Ok(Some(thread))
    }

    fn resolve_provider_and_cwd(
        &self,
        thread: Option<&Thread>,
    ) -> Result<Option<(Arc<AcpProviderRuntime>, PathBuf)>, EngineError> {
        let provider_opt = match thread {
            Some(t) => self
                .runtime
                .driver_registry
                .resolve_runtime_for_thread(t, self.runtime.prefs.as_ref())?,
            None => self
                .runtime
                .driver_registry
                .effective_available_default_provider(self.runtime.prefs.as_ref()),
        };
        let Some(provider) = provider_opt else {
            return Ok(None);
        };
        let cwd = thread
            .map(|t| self.runtime.resolve_thread_cwd(t))
            .unwrap_or_else(|| self.runtime.cwd.clone());
        Ok(Some((provider, cwd)))
    }
}
