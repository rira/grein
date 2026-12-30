use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::port::outbound::PreferenceRepository;

use super::UserPrefsStore;

impl UserPrefsStore {
    pub fn worktree_root(&self) -> Result<Option<PathBuf>> {
        PreferenceRepository::worktree_root(self)
    }

    pub fn set_worktree_root(&self, root: Option<&Path>) -> Result<()> {
        PreferenceRepository::set_worktree_root(self, root)
    }

    pub fn repo_worktree_root(&self, primary_repo_root: &Path) -> Result<Option<PathBuf>> {
        PreferenceRepository::repo_worktree_root(self, primary_repo_root)
    }

    pub fn set_repo_worktree_root(
        &self,
        primary_repo_root: &Path,
        root: Option<&Path>,
    ) -> Result<()> {
        PreferenceRepository::set_repo_worktree_root(self, primary_repo_root, root)
    }

    pub fn repo_worktree_roots(&self) -> Result<BTreeMap<String, String>> {
        PreferenceRepository::repo_worktree_roots(self)
    }
}
