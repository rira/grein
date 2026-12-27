use std::str::FromStr;
use std::sync::Arc;

use grein_tui::terminal::{TerminalEnv, TerminalKind, TerminalRegistry};

use crate::terminal::port::{
    ConfigFsPort, RevertReceipt, SetupPlan, SetupReceipt, TerminalSetupError,
    TerminalSetupProvider, TerminalStatusEntry,
};

pub struct TerminalSetupHost {
    installers: Vec<Box<dyn TerminalSetupProvider>>,
    fs: Arc<dyn ConfigFsPort>,
    registry: Option<TerminalRegistry>,
}

impl TerminalSetupHost {
    pub fn new(installers: Vec<Box<dyn TerminalSetupProvider>>, fs: Arc<dyn ConfigFsPort>) -> Self {
        Self {
            installers,
            fs,
            registry: None,
        }
    }

    pub fn with_registry(mut self, registry: TerminalRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    pub fn active_terminal(&self, env: &TerminalEnv) -> TerminalKind {
        detect_active_terminal_kind(env, self.registry.as_ref(), &self.installers)
    }

    pub fn registered_kinds(&self) -> Vec<TerminalKind> {
        self.installers.iter().map(|p| p.kind()).collect()
    }

    pub fn status(
        &self,
        env: &TerminalEnv,
    ) -> Result<Vec<TerminalStatusEntry>, TerminalSetupError> {
        let active = self.active_terminal(env);
        let mut entries = Vec::with_capacity(self.installers.len());
        for installer in &self.installers {
            let mut entry = installer.detect_status(env, self.fs.as_ref())?;
            entry.active_detected = entry.kind == active;
            entries.push(entry);
        }
        Ok(entries)
    }

    pub fn resolve_target(
        &self,
        target_or_auto: &str,
        env: &TerminalEnv,
    ) -> Result<TerminalKind, TerminalSetupError> {
        let trimmed = target_or_auto.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            return Ok(self.active_terminal(env));
        }
        TerminalKind::from_str(trimmed)
            .map_err(|_| TerminalSetupError::UnknownTerminal(trimmed.to_string()))
    }

    pub fn plan(
        &self,
        target_or_auto: &str,
        env: &TerminalEnv,
    ) -> Result<SetupPlan, TerminalSetupError> {
        let kind = self.resolve_target(target_or_auto, env)?;
        let installer = self.find_installer(kind)?;
        installer.plan_setup(env, self.fs.as_ref())
    }

    pub fn apply(
        &self,
        target_or_auto: &str,
        env: &TerminalEnv,
    ) -> Result<SetupReceipt, TerminalSetupError> {
        let kind = self.resolve_target(target_or_auto, env)?;
        let installer = self.find_installer(kind)?;
        installer.apply_setup(env, self.fs.as_ref())
    }

    pub fn revert(
        &self,
        target_or_auto: &str,
        env: &TerminalEnv,
    ) -> Result<RevertReceipt, TerminalSetupError> {
        let kind = self.resolve_target(target_or_auto, env)?;
        let installer = self.find_installer(kind)?;
        installer.revert_setup(env, self.fs.as_ref())
    }

    fn find_installer(
        &self,
        kind: TerminalKind,
    ) -> Result<&dyn TerminalSetupProvider, TerminalSetupError> {
        self.installers
            .iter()
            .find(|installer| installer.kind() == kind)
            .map(Box::as_ref)
            .ok_or(TerminalSetupError::UnsupportedTerminal(kind))
    }
}

fn detect_active_terminal_kind(
    env: &TerminalEnv,
    registry: Option<&TerminalRegistry>,
    installers: &[Box<dyn TerminalSetupProvider>],
) -> TerminalKind {
    if let Some(raw) = env.grein_terminal_override.as_deref() {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if let Ok(kind) = TerminalKind::from_str(trimmed) {
                return kind;
            }
        }
    }

    if let Some(reg) = registry {
        if let Some(adapter) = reg.resolve(env) {
            if adapter.kind() != TerminalKind::GenericXterm {
                return adapter.kind();
            }
        }
    }

    let mut best: Option<(u8, TerminalKind)> = None;
    for installer in installers {
        if let Some(score) = installer.matches_active(env) {
            match best {
                Some((best_score, _)) if score <= best_score => {}
                _ => best = Some((score, installer.kind())),
            }
        }
    }
    best.map_or(TerminalKind::GenericXterm, |(_, kind)| kind)
}
