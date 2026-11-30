//! Privacy module

mod blocklist;
pub mod erase;
pub mod export;
pub mod policy;
pub mod recording;
pub mod exclusions;
pub mod safety_gate;
pub mod vault;

#[cfg(test)]
mod default_exclusions_tests;
#[cfg(test)]
mod vault_tests;

pub use blocklist::Blocklist;

/// Serialize configuration writers using the existing config lock, while the
/// publication gate covers only the in-memory commit. A failed save changes
/// neither the effective policy nor its generation. Lock order: config, policy.
pub(crate) fn update_policy_config(
    config: &parking_lot::RwLock<crate::config::Config>,
    policy: &policy::PolicyRuntime,
    update: impl FnOnce(&mut crate::config::Config) -> bool,
    save: impl FnOnce(&crate::config::Config) -> Result<(), String>,
) -> Result<Option<policy::PolicyStamp>, String> {
    let mut current = config.write();
    let mut next = current.clone();
    let changed = update(&mut next);
    save(&next)?;
    Ok(policy.commit(|| {
        *current = next;
        changed
    }))
}
