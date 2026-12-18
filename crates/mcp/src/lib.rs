pub mod client;
pub mod oauth;
pub(crate) mod registry;
pub mod types;

pub use oauth::{McpOAuthService, McpOAuthStatus, validate_oauth_redirect_uri};
pub use registry::{McpReconcileReport, McpRegistry, McpServerState, McpStatus, SharedMcpRegistry};
pub use types::{McpOAuthConfig, McpServerEntry, McpTransport};

#[cfg(test)]
residuum_core::install_test_crypto!();
