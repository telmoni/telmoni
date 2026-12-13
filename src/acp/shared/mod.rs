//! Agent discovery probes, process groups, and review workspaces shared by both ACP versions.

pub(super) mod asking;
pub(super) mod group;
#[cfg(target_os = "linux")]
pub(super) mod review;
