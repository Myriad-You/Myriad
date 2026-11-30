//! Docker engine and compose interaction.

pub mod app_workers;
pub mod client;
pub mod compose;
pub mod guard;
pub mod network_allowlist;
pub(crate) mod rig_worker;
pub mod self_update_helper;

pub use app_workers::{DeclaredWorkers, WorkerSupport};
pub use client::DockerClient;
pub use compose::ComposeRunner;
pub use network_allowlist::NetworkAllowlist;

pub(crate) const ROLLBACK_IMAGE_TAG: &str = "myriad-rollback";
