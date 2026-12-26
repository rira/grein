use std::collections::BTreeMap;
use std::fmt;

use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::Rect;
use ratatui::Frame;

use super::keybinds::{verify_descriptor_collisions, ScopedKeybindConflict};
use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKind,
    HostEffect, HostView, ModalFeatureComponent, StageFeatureComponent,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeatureRegistrationError {
    DuplicateFeature(FeatureId),
    DuplicateComponent(FeatureId),
    KindMismatch {
        id: FeatureId,
        expected: FeatureKind,
        actual: FeatureKind,
    },
}

impl fmt::Display for FeatureRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFeature(id) => write!(f, "feature '{id:?}' is already registered"),
            Self::DuplicateComponent(id) => {
                write!(f, "component for feature '{id:?}' is already registered")
            }
            Self::KindMismatch {
                id,
                expected,
                actual,
            } => write!(
                f,
                "feature '{id:?}' expected kind {expected:?}, got {actual:?}"
            ),
        }
    }
}

impl std::error::Error for FeatureRegistrationError {}

#[derive(Default)]
pub struct FeatureHost {
    descriptors: BTreeMap<FeatureId, &'static FeatureDescriptor>,
    descriptor_order: Vec<FeatureId>,
    modals: BTreeMap<FeatureId, Box<dyn ModalFeatureComponent>>,
    modal_order: Vec<FeatureId>,
    stages: BTreeMap<FeatureId, Box<dyn StageFeatureComponent>>,
    stage_order: Vec<FeatureId>,
}

impl fmt::Debug for FeatureHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FeatureHost")
            .field("descriptors", &self.descriptor_order)
            .field("active_modal", &self.active_modal().map(|(id, _)| id))
            .field("active_stage", &self.active_stage().map(|(id, _)| id))
            .finish()
    }
}

impl FeatureHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pilot_features() -> Self {
        let mut host = Self::new();
        if let Err(err) =
            host.register_modal(Box::new(super::side_question::SideQuestionFeature::new()))
        {
            tracing::error!(error = %err, "failed to register SideQuestionFeature");
        }
        if let Err(err) = host.register_stage(Box::new(super::snapshots::SnapshotsFeature::new())) {
            tracing::error!(error = %err, "failed to register SnapshotsFeature");
        }
        host
    }

    pub fn with_builtin_features() -> Self {
        let mut host = Self::with_pilot_features();
        if let Err(err) = host.register_stage(Box::new(super::race::RaceFeature::new())) {
            tracing::error!(error = %err, "failed to register RaceFeature");
        }
        if let Err(err) =
            host.register_stage(Box::new(super::control_tower::ControlTowerFeature::new()))
        {
            tracing::error!(error = %err, "failed to register ControlTowerFeature");
        }
        if let Err(err) =
            host.register_stage(Box::new(super::trace_inspector::TraceInspectorFeature::new()))
        {
            tracing::error!(error = %err, "failed to register TraceInspectorFeature");
        }
        host
    }

    pub fn register_descriptor(
        &mut self,
        descriptor: &'static FeatureDescriptor,
    ) -> Result<(), FeatureRegistrationError> {
        if self.descriptors.contains_key(&descriptor.id) {
            return Err(FeatureRegistrationError::DuplicateFeature(descriptor.id));
        }
        self.descriptors.insert(descriptor.id, descriptor);
        self.descriptor_order.push(descriptor.id);
        Ok(())
    }

    fn ensure_descriptor_for_component(
        &mut self,
        descriptor: &'static FeatureDescriptor,
        expected_kind: FeatureKind,
    ) -> Result<(), FeatureRegistrationError> {
        if descriptor.kind != expected_kind {
            return Err(FeatureRegistrationError::KindMismatch {
                id: descriptor.id,
                expected: expected_kind,
                actual: descriptor.kind,
            });
        }
        if let Some(existing) = self.descriptors.get(&descriptor.id) {
            if existing.kind != expected_kind {
                return Err(FeatureRegistrationError::KindMismatch {
                    id: descriptor.id,
                    expected: existing.kind,
                    actual: expected_kind,
                });
            }
        } else {
            self.descriptors.insert(descriptor.id, descriptor);
            self.descriptor_order.push(descriptor.id);
        }
        Ok(())
    }

    pub fn register_modal(
        &mut self,
        component: Box<dyn ModalFeatureComponent>,
    ) -> Result<(), FeatureRegistrationError> {
        let descriptor = component.descriptor();
        self.ensure_descriptor_for_component(descriptor, FeatureKind::Modal)?;
        if self.modals.contains_key(&descriptor.id) {
            return Err(FeatureRegistrationError::DuplicateComponent(descriptor.id));
        }
        self.modals.insert(descriptor.id, component);
        self.modal_order.push(descriptor.id);
        Ok(())
    }

    pub fn register_stage(
        &mut self,
        component: Box<dyn StageFeatureComponent>,
    ) -> Result<(), FeatureRegistrationError> {
        let descriptor = component.descriptor();
        self.ensure_descriptor_for_component(descriptor, FeatureKind::StageView)?;
        if self.stages.contains_key(&descriptor.id) {
            return Err(FeatureRegistrationError::DuplicateComponent(descriptor.id));
        }
        self.stages.insert(descriptor.id, component);
        self.stage_order.push(descriptor.id);
        Ok(())
    }

    pub fn descriptors(&self) -> Vec<&'static FeatureDescriptor> {
        self.descriptor_order
            .iter()
            .filter_map(|id| self.descriptors.get(id).copied())
            .collect()
    }

    pub fn descriptor(&self, id: FeatureId) -> Option<&'static FeatureDescriptor> {
        self.descriptors.get(&id).copied()
    }

    pub fn find_by_slug(&self, raw_slug: &str) -> Option<&'static FeatureDescriptor> {
        let trimmed = raw_slug.trim().trim_start_matches(['/', ':']);
        if trimmed.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .descriptor_order
            .iter()
            .filter_map(|id| self.descriptors.get(id).copied())
            .find(|desc| desc.slug.eq_ignore_ascii_case(trimmed))
        {
            return Some(exact);
        }
        let id = FeatureId::from_slug(trimmed)?;
        self.descriptor(id)
    }

    pub fn resolve_command(
        &self,
        raw_cmd: &str,
    ) -> Option<(&'static FeatureDescriptor, &'static FeatureCommandSpec)> {
        for desc in self.descriptors() {
            for cmd in desc.commands {
                if cmd.matches(raw_cmd) {
                    return Some((desc, cmd));
                }
            }
        }
        None
    }

    pub fn command_specs(&self) -> Vec<(&'static FeatureDescriptor, &'static FeatureCommandSpec)> {
        let mut out = Vec::new();
        for desc in self.descriptors() {
            for cmd in desc.commands {
                out.push((desc, cmd));
            }
        }
        out
    }

    pub fn verify_keybinds(&self) -> Result<(), Vec<ScopedKeybindConflict>> {
        verify_descriptor_collisions(&self.descriptors())
    }

    pub fn modal(&self, id: FeatureId) -> Option<&dyn ModalFeatureComponent> {
        self.modals.get(&id).map(Box::as_ref)
    }

    pub fn modal_mut(
        &mut self,
        id: FeatureId,
    ) -> Option<&mut (dyn ModalFeatureComponent + 'static)> {
        self.modals.get_mut(&id).map(Box::as_mut)
    }

    pub fn stage(&self, id: FeatureId) -> Option<&dyn StageFeatureComponent> {
        self.stages.get(&id).map(Box::as_ref)
    }

    pub fn stage_mut(
        &mut self,
        id: FeatureId,
    ) -> Option<&mut (dyn StageFeatureComponent + 'static)> {
        self.stages.get_mut(&id).map(Box::as_mut)
    }

    pub fn active_modal(&self) -> Option<(FeatureId, &dyn ModalFeatureComponent)> {
        self.modal_order.iter().find_map(|id| {
            let component = self.modals.get(id)?;
            component.is_active().then_some((*id, component.as_ref()))
        })
    }

    pub fn active_modal_mut(
        &mut self,
    ) -> Option<(FeatureId, &mut (dyn ModalFeatureComponent + 'static))> {
        let active_id = self
            .modal_order
            .iter()
            .copied()
            .find(|id| self.modals.get(id).is_some_and(|c| c.is_active()))?;
        self.modals
            .get_mut(&active_id)
            .map(|c| (active_id, c.as_mut()))
    }

    pub fn active_stage(&self) -> Option<(FeatureId, &dyn StageFeatureComponent)> {
        self.stage_order.iter().find_map(|id| {
            let component = self.stages.get(id)?;
            component.is_active().then_some((*id, component.as_ref()))
        })
    }

    pub fn active_stage_mut(
        &mut self,
    ) -> Option<(FeatureId, &mut (dyn StageFeatureComponent + 'static))> {
        let active_id = self
            .stage_order
            .iter()
            .copied()
            .find(|id| self.stages.get(id).is_some_and(|c| c.is_active()))?;
        self.stages
            .get_mut(&active_id)
            .map(|c| (active_id, c.as_mut()))
    }

    pub fn has_active_modal(&self) -> bool {
        self.active_modal().is_some()
    }

    pub fn has_active_stage(&self) -> bool {
        self.active_stage().is_some()
    }

    pub fn dispatch_modal_key(
        &mut self,
        key: KeyEvent,
        host: &HostView<'_>,
    ) -> Option<(FeatureId, FeatureEventOutcome)> {
        let (id, modal) = self.active_modal_mut()?;
        Some((id, modal.on_key(key, host)))
    }

    pub fn dispatch_modal_mouse(
        &mut self,
        mouse: MouseEvent,
        host: &HostView<'_>,
    ) -> Option<(FeatureId, FeatureEventOutcome)> {
        let (id, modal) = self.active_modal_mut()?;
        Some((id, modal.on_mouse(mouse, host)))
    }

    pub fn render_active_modal(
        &mut self,
        f: &mut Frame<'_>,
        area: Rect,
        host: &HostView<'_>,
    ) -> Option<FeatureId> {
        let (id, modal) = self.active_modal_mut()?;
        modal.render(f, area, host);
        Some(id)
    }

    pub fn close_active_modal(&mut self) -> Vec<HostEffect> {
        if let Some((_, modal)) = self.active_modal_mut() {
            modal.close()
        } else {
            Vec::new()
        }
    }

    pub fn dispatch_stage_key(
        &mut self,
        key: KeyEvent,
        host: &HostView<'_>,
    ) -> Option<(FeatureId, FeatureEventOutcome)> {
        let (id, stage) = self.active_stage_mut()?;
        Some((id, stage.on_key(key, host)))
    }

    pub fn dispatch_stage_mouse(
        &mut self,
        mouse: MouseEvent,
        host: &HostView<'_>,
    ) -> Option<(FeatureId, FeatureEventOutcome)> {
        let (id, stage) = self.active_stage_mut()?;
        Some((id, stage.on_mouse(mouse, host)))
    }

    pub fn render_active_stage(
        &mut self,
        f: &mut Frame<'_>,
        area: Rect,
        host: &HostView<'_>,
    ) -> Option<FeatureId> {
        let (id, stage) = self.active_stage_mut()?;
        stage.render(f, area, host);
        Some(id)
    }

    pub fn close_active_stage(&mut self) -> Vec<HostEffect> {
        if let Some((_, stage)) = self.active_stage_mut() {
            stage.close()
        } else {
            Vec::new()
        }
    }

    pub fn close_all(&mut self) -> Vec<HostEffect> {
        let mut effects = Vec::new();
        for id in &self.modal_order {
            if let Some(modal) = self.modals.get_mut(id) {
                if modal.is_active() {
                    effects.extend(modal.close());
                }
            }
        }
        for id in &self.stage_order {
            if let Some(stage) = self.stages.get_mut(id) {
                if stage.is_active() {
                    effects.extend(stage.close());
                }
            }
        }
        effects
    }
}

pub type FeatureRegistry = FeatureHost;
