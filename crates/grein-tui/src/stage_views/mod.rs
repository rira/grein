use std::collections::BTreeSet;

use ratatui::layout::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StageViewId {
    ControlTower,
    RaceScorecard,
    Snapshots,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageViewDescriptor {
    pub id: StageViewId,
    pub slug: &'static str,
    pub badge: &'static str,
    pub footer_hint: &'static str,
}

impl StageViewId {
    pub const ALL: [StageViewId; 3] = [Self::ControlTower, Self::RaceScorecard, Self::Snapshots];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::ControlTower => "tower",
            Self::RaceScorecard => "race",
            Self::Snapshots => "snapshots",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tower" | "control_tower" | "control-tower" | "dashboard" | "fleet" => {
                Some(Self::ControlTower)
            }
            "race" | "race_scorecard" | "race-scorecard" | "scorecard" => Some(Self::RaceScorecard),
            "snapshots" | "snapshot" | "checkpoint" | "checkpoints" | "timeline" | "rewind" => {
                Some(Self::Snapshots)
            }
            _ => None,
        }
    }

    pub const fn descriptor(self) -> StageViewDescriptor {
        match self {
            Self::ControlTower => StageViewDescriptor {
                id: self,
                slug: "tower",
                badge: " TOWER · LIVE ",
                footer_hint: "Enter jump · y/a/n approve · t trace · f filter · Esc close",
            },
            Self::RaceScorecard => StageViewDescriptor {
                id: self,
                slug: "race",
                badge: "RACE · SCORECARD",
                footer_hint: "Enter jump · a apply · o adopt · s keep · d diff · t trace · x cancel · Esc close",
            },
            Self::Snapshots => StageViewDescriptor {
                id: self,
                slug: "snapshots",
                badge: "SNAPSHOTS · TIMELINE",
                footer_hint: "f fork · r restore · R +conv · p pin · d diff · s save · Esc close",
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StageViewRegistry {
    disabled: BTreeSet<StageViewId>,
}

impl StageViewRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_disabled_slugs<I, S>(slugs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut registry = Self::new();
        for slug in slugs {
            if let Some(id) = StageViewId::from_slug(slug.as_ref()) {
                registry.disabled.insert(id);
            }
        }
        registry
    }

    pub fn is_enabled(&self, id: StageViewId) -> bool {
        !self.disabled.contains(&id)
    }

    pub fn set_enabled(&mut self, id: StageViewId, enabled: bool) {
        if enabled {
            self.disabled.remove(&id);
        } else {
            self.disabled.insert(id);
        }
    }

    pub fn disabled_slugs(&self) -> Vec<&'static str> {
        self.disabled.iter().map(|id| id.slug()).collect()
    }

    pub fn enabled_views(&self) -> Vec<StageViewDescriptor> {
        StageViewId::ALL
            .into_iter()
            .filter(|id| self.is_enabled(*id))
            .map(StageViewId::descriptor)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StageViewRenderOutput {
    pub inner_rect: Rect,
    pub scroll_y: usize,
    pub max_scroll: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_slug_resolves_aliases_case_insensitively() {
        for raw in [
            "tower",
            " TOWER ",
            "control_tower",
            "Control-Tower",
            "DASHBOARD",
            "fleet",
        ] {
            assert_eq!(StageViewId::from_slug(raw), Some(StageViewId::ControlTower));
        }
        for raw in [
            "race",
            " RACE ",
            "race_scorecard",
            "Race-Scorecard",
            "scorecard",
        ] {
            assert_eq!(
                StageViewId::from_slug(raw),
                Some(StageViewId::RaceScorecard)
            );
        }
        for raw in [
            "snapshots",
            " SNAPSHOT ",
            "checkpoint",
            "Checkpoints",
            "timeline",
            "rewind",
        ] {
            assert_eq!(StageViewId::from_slug(raw), Some(StageViewId::Snapshots));
        }
        assert_eq!(StageViewId::from_slug("unknown"), None);
        assert_eq!(StageViewId::from_slug("   "), None);
    }

    #[test]
    fn registry_defaults_all_views_enabled() {
        let registry = StageViewRegistry::new();
        assert!(registry.is_enabled(StageViewId::ControlTower));
        assert!(registry.is_enabled(StageViewId::RaceScorecard));
        assert!(registry.is_enabled(StageViewId::Snapshots));
        assert!(registry.disabled_slugs().is_empty());

        let views = registry.enabled_views();
        assert_eq!(views.len(), 3);
        assert_eq!(views[0].id, StageViewId::ControlTower);
        assert_eq!(views[0].slug, "tower");
        assert_eq!(views[0].badge, " TOWER · LIVE ");
        assert_eq!(views[1].id, StageViewId::RaceScorecard);
        assert_eq!(views[1].slug, "race");
        assert_eq!(views[1].badge, "RACE · SCORECARD");
        assert_eq!(views[2].id, StageViewId::Snapshots);
        assert_eq!(views[2].slug, "snapshots");
        assert_eq!(views[2].badge, "SNAPSHOTS · TIMELINE");
    }

    #[test]
    fn registry_startup_disabling_and_reenabling() {
        let mut registry = StageViewRegistry::from_disabled_slugs([
            " CONTROL-TOWER ",
            "race",
            "snapshots",
            "ignored",
        ]);
        assert!(!registry.is_enabled(StageViewId::ControlTower));
        assert!(!registry.is_enabled(StageViewId::RaceScorecard));
        assert!(!registry.is_enabled(StageViewId::Snapshots));
        assert_eq!(
            registry.disabled_slugs(),
            vec!["tower", "race", "snapshots"]
        );
        assert!(registry.enabled_views().is_empty());

        registry.set_enabled(StageViewId::ControlTower, true);
        assert!(registry.is_enabled(StageViewId::ControlTower));
        assert_eq!(registry.disabled_slugs(), vec!["race", "snapshots"]);
        assert_eq!(registry.enabled_views().len(), 1);

        registry.set_enabled(StageViewId::RaceScorecard, true);
        registry.set_enabled(StageViewId::Snapshots, true);
        assert!(registry.is_enabled(StageViewId::RaceScorecard));
        assert!(registry.is_enabled(StageViewId::Snapshots));
        assert!(registry.disabled_slugs().is_empty());
        assert_eq!(registry.enabled_views().len(), 3);

        registry.set_enabled(StageViewId::ControlTower, false);
        assert!(!registry.is_enabled(StageViewId::ControlTower));
        assert_eq!(registry.disabled_slugs(), vec!["tower"]);
    }
}
