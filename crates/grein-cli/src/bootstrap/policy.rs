use std::path::Path;

use grein_acp::{SecurityPolicy, SecurityPolicyPatch};
use grein_core::profiles::{ProfileConfig, ProfilePolicyConfig};

use crate::engine::{
    profile_policy_patch as engine_profile_policy_patch, DefaultPolicyResolver, PolicyResolverPort,
};

pub fn build_runtime_policy(mode: &str, cwd: &Path) -> SecurityPolicy {
    DefaultPolicyResolver.build_runtime_policy(mode, cwd)
}

pub fn profile_policy_patch(cfg: &ProfilePolicyConfig) -> SecurityPolicyPatch {
    engine_profile_policy_patch(cfg)
}

pub fn build_profile_runtime_policy(
    global_mode: &str,
    cwd: &Path,
    profile: &ProfileConfig,
) -> SecurityPolicy {
    DefaultPolicyResolver.build_profile_runtime_policy(global_mode, cwd, profile)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BootstrapPolicyResolver;

impl PolicyResolverPort for BootstrapPolicyResolver {
    fn build_runtime_policy(&self, mode: &str, cwd: &Path) -> SecurityPolicy {
        DefaultPolicyResolver.build_runtime_policy(mode, cwd)
    }

    fn build_profile_runtime_policy(
        &self,
        global_mode: &str,
        cwd: &Path,
        profile: &ProfileConfig,
    ) -> SecurityPolicy {
        DefaultPolicyResolver.build_profile_runtime_policy(global_mode, cwd, profile)
    }
}
