//! Agent discovery probes, process groups, and review workspaces shared by both ACP versions.

pub(super) mod group;
pub(super) mod probe;
#[cfg(target_os = "linux")]
pub(super) mod review;
pub(super) mod types;
