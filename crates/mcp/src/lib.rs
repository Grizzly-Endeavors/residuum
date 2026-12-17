pub mod client;
pub(crate) mod registry;
pub mod types;

pub use registry::{McpReconcileReport, McpRegistry, McpServerState, McpStatus, SharedMcpRegistry};
pub use types::{McpServerEntry, McpTransport};

#[cfg(test)]
residuum_core::install_test_crypto!();
