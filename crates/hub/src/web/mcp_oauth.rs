use axum::extract::{Path, State};
use axum::http::{StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use residuum_mcp::{McpOAuthService, McpServerEntry, McpStatus, SharedMcpRegistry};
use residuum_net::browser_landing::{self, Fallback};
use serde::Serialize;
use ts_rs::TS;

#[derive(Clone)]
pub(crate) struct McpOAuthApiState {
    pub agent_name: String,
    pub workspace_dir: std::path::PathBuf,
    pub oauth: McpOAuthService,
    pub registry: Option<SharedMcpRegistry>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct McpOAuthServerStatus {
    pub name: String,
    pub runtime: String,
    pub authorized: bool,
    pub pending: bool,
    /// The running connection signed in with OAuth. With `authorized` false,
    /// its credentials were rejected and cleared, and it needs signing in.
    pub connected_with_oauth: bool,
    pub error: Option<String>,
    pub callback_url: String,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct McpOAuthStatusResponse {
    pub servers: Vec<McpOAuthServerStatus>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct McpOAuthAuthorizeResponse {
    pub url: String,
    pub redirect_uri: String,
}

pub(crate) fn mcp_oauth_api_router(state: McpOAuthApiState) -> axum::Router {
    axum::Router::new()
        .route("/api/mcp/oauth/status", get(api_mcp_oauth_status))
        .route("/api/mcp/oauth/callback", get(api_mcp_oauth_callback))
        .route(
            "/api/mcp/oauth/{server}/authorize",
            post(api_mcp_oauth_authorize),
        )
        .route("/api/mcp/oauth/{server}/cancel", post(api_mcp_oauth_cancel))
        .route(
            "/api/mcp/oauth/{server}/disconnect",
            post(api_mcp_oauth_disconnect),
        )
        .with_state(state)
}

async fn api_mcp_oauth_status(State(state): State<McpOAuthApiState>, parts: Parts) -> Response {
    let entries = match load_entries(&state).await {
        Ok(entries) => entries,
        Err(error) => return internal_error("load MCP servers", error),
    };
    let snapshots = match &state.registry {
        Some(registry) => registry.read().await.servers(),
        None => Vec::new(),
    };
    let mut servers = Vec::new();
    for entry in entries.values().filter(|entry| entry.supports_oauth()) {
        let (callback_url, mut error) = match callback_url(&state, &parts, entry) {
            Ok(url) => (url, None),
            Err(problem) => (String::new(), Some(problem)),
        };
        let (authorized, pending) = match state.oauth.status(&state.agent_name, entry).await {
            Ok(status) => (status.authorized, status.pending),
            Err(problem) => {
                error = Some(format!("Couldn't read MCP OAuth credentials: {problem}"));
                (false, false)
            }
        };
        let snapshot = snapshots.iter().find(|server| server.name == entry.name);
        let connected_with_oauth = snapshot.is_some_and(|server| server.connected_with_oauth);
        let (mut runtime, snapshot_error) = snapshot.map_or_else(
            || ("stopped".to_string(), None),
            |server| match &server.status {
                McpStatus::Pending => ("pending".to_string(), None),
                McpStatus::Running => ("running".to_string(), None),
                McpStatus::NeedsAuthorization => ("needs_authorization".to_string(), None),
                McpStatus::Failed(error) => ("failed".to_string(), Some(error.clone())),
            },
        );
        if error.is_some() {
            runtime = "failed".to_string();
        } else {
            error = snapshot_error;
        }
        servers.push(McpOAuthServerStatus {
            name: entry.name.clone(),
            runtime,
            authorized,
            pending,
            connected_with_oauth,
            error,
            callback_url,
        });
    }
    json_response(McpOAuthStatusResponse { servers })
}

async fn api_mcp_oauth_authorize(
    State(state): State<McpOAuthApiState>,
    Path(server): Path<String>,
    parts: Parts,
) -> Response {
    let entry = match load_server(&state, &server).await {
        Ok(entry) => entry,
        Err(error) => return api_error(StatusCode::NOT_FOUND, error),
    };
    let redirect_uri = match callback_url(&state, &parts, &entry) {
        Ok(url) => url,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let challenge = match &state.registry {
        Some(registry) => registry.read().await.authorization_challenge(&server),
        None => None,
    };
    match state
        .oauth
        .begin_authorization(&state.agent_name, &entry, &redirect_uri, challenge)
        .await
    {
        Ok(url) => json_response(McpOAuthAuthorizeResponse { url, redirect_uri }),
        Err(error) => {
            tracing::warn!(agent = %state.agent_name, server = %server, error = %error, "couldn't start MCP OAuth authorization");
            api_error(
                StatusCode::BAD_REQUEST,
                format!("Couldn't start OAuth sign-in for {server}: {error}"),
            )
        }
    }
}

async fn api_mcp_oauth_cancel(
    State(state): State<McpOAuthApiState>,
    Path(server): Path<String>,
) -> Response {
    let cancelled = state.oauth.cancel_authorization(&state.agent_name, &server);
    json_response(serde_json::json!({ "cancelled": cancelled }))
}

async fn api_mcp_oauth_disconnect(
    State(state): State<McpOAuthApiState>,
    Path(server): Path<String>,
) -> Response {
    let entry = match load_server(&state, &server).await {
        Ok(entry) => entry,
        Err(error) => return api_error(StatusCode::NOT_FOUND, error),
    };
    if let Err(error) = state
        .oauth
        .clear_credentials(&state.agent_name, &entry)
        .await
    {
        return internal_error("clear MCP OAuth credentials", error);
    }
    if let Some(registry) = &state.registry {
        let mut registry = registry.write().await;
        registry.disconnect(&server).await;
        registry.connect_servers(std::slice::from_ref(&entry)).await;
    }
    json_response(serde_json::json!({ "disconnected": true }))
}

async fn api_mcp_oauth_callback(State(state): State<McpOAuthApiState>, parts: Parts) -> Response {
    let query = parts.uri.query().unwrap_or_default();
    let outcome = match state
        .oauth
        .finish_authorization(&state.agent_name, query)
        .await
    {
        Ok(server) => match load_server(&state, &server).await {
            Ok(entry) => reconnect_outcome(&state, &entry).await,
            Err(error) => {
                tracing::warn!(agent = %state.agent_name, server = %server, error = %error, "MCP OAuth succeeded but the saved server couldn't be reloaded");
                "connect-failed"
            }
        },
        Err(error) => {
            tracing::warn!(agent = %state.agent_name, error = %error, "MCP OAuth callback failed");
            "failed"
        }
    };
    let settings = format!("{}/servers", state.agent_name);
    let target = browser_landing::app_path(
        &format!("/agent/{}", state.agent_name),
        &[("settings", &settings), ("mcp_oauth", outcome)],
    );
    browser_landing::app_redirect(
        &target,
        Fallback {
            title: "MCP sign-in",
            message: "Return to Residuum's Tool Servers settings to see whether the server connected.",
        },
    )
}

async fn reconnect_outcome(state: &McpOAuthApiState, entry: &McpServerEntry) -> &'static str {
    let Some(registry) = &state.registry else {
        return "authorized";
    };
    let mut registry = registry.write().await;
    registry.disconnect(&entry.name).await;
    let report = registry.connect_servers(std::slice::from_ref(entry)).await;
    if !report.failures.is_empty() {
        return "connect-failed";
    }
    match registry
        .servers()
        .into_iter()
        .find(|server| server.name == entry.name)
        .map(|server| server.status)
    {
        Some(McpStatus::Running) => "connected",
        Some(McpStatus::NeedsAuthorization) => "authorization-required",
        _ => "connect-failed",
    }
}

async fn load_entries(
    state: &McpOAuthApiState,
) -> anyhow::Result<std::collections::BTreeMap<String, McpServerEntry>> {
    let path = residuum_config::WorkspaceLayout::new(&state.workspace_dir).mcp_json();
    residuum_core::util::spawn_blocking_in_span(move || {
        residuum_workspace::config::load_mcp_servers_map(&path)
    })
    .await
    .map_err(|error| anyhow::anyhow!("MCP configuration task failed: {error}"))?
}

async fn load_server(state: &McpOAuthApiState, server: &str) -> Result<McpServerEntry, String> {
    let entries = load_entries(state)
        .await
        .map_err(|error| error.to_string())?;
    entries
        .into_values()
        .find(|entry| entry.name == server && entry.supports_oauth())
        .ok_or_else(|| format!("No OAuth-capable HTTP MCP server named '{server}' exists"))
}

fn callback_url(
    state: &McpOAuthApiState,
    parts: &Parts,
    entry: &McpServerEntry,
) -> Result<String, String> {
    if let Some(redirect) = entry
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.redirect_uri.as_deref())
        .filter(|redirect| !redirect.trim().is_empty())
    {
        residuum_mcp::validate_oauth_redirect_uri(redirect)
            .map_err(|error| format!("The configured OAuth callback can't be used: {error}"))?;
        let parsed = url::Url::parse(redirect)
            .map_err(|error| format!("The configured OAuth callback isn't a valid URL: {error}"))?;
        let expected_path = format!("/api/agents/{}/mcp/oauth/callback", state.agent_name);
        if parsed.path() != expected_path {
            return Err(format!(
                "The configured OAuth callback path must be {expected_path}"
            ));
        }
        return Ok(redirect.to_string());
    }
    let origin = request_origin(parts)?;
    Ok(format!(
        "{origin}/api/agents/{}/mcp/oauth/callback",
        state.agent_name
    ))
}

fn request_origin(parts: &Parts) -> Result<String, String> {
    let remote = residuum_net::pairing::remote_context(&parts.extensions);
    if let Some(origin) = remote.as_ref().and_then(|remote| remote.origin()) {
        let url = url::Url::parse(origin)
            .map_err(|error| format!("The remote request origin isn't a valid URL: {error}"))?;
        return Ok(url.origin().ascii_serialization());
    }
    let scheme = if remote.is_some() { "https" } else { "http" };
    let host = parts
        .headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|host| !host.is_empty())
        .ok_or_else(|| "The request has no Host header for the OAuth callback".to_string())?;
    let url = url::Url::parse(&format!("{scheme}://{host}")).map_err(|error| {
        format!("The request Host header isn't a valid callback origin: {error}")
    })?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err("The request Host header isn't a valid callback origin".to_string());
    }
    Ok(url.origin().ascii_serialization())
}

fn json_response(value: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

fn api_error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "error": message.into() })),
    )
        .into_response()
}

fn internal_error(action: &str, error: impl std::fmt::Display) -> Response {
    tracing::error!(error = %error, "MCP OAuth API operation failed");
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Couldn't {action}: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn local_origin_uses_the_request_host_without_forwarded_headers() {
        let (parts, ()) = axum::http::Request::builder()
            .uri("/api/mcp/oauth/status")
            .header(header::HOST, "127.0.0.1:8080")
            .header("x-forwarded-host", "attacker.example")
            .body(())
            .unwrap()
            .into_parts();
        assert_eq!(request_origin(&parts).unwrap(), "http://127.0.0.1:8080");
    }

    #[test]
    fn origin_rejects_a_missing_host() {
        let (parts, ()) = axum::http::Request::builder()
            .uri("/api/mcp/oauth/status")
            .body(())
            .unwrap()
            .into_parts();
        assert!(request_origin(&parts).is_err());
    }

    fn test_state(root: &std::path::Path) -> McpOAuthApiState {
        let workspace = root.join("agent");
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::write(
            workspace.join("config/mcp.json"),
            r#"{
                "mcpServers": {
                    "remote": {
                        "type": "http",
                        "url": "https://mcp.example.com/mcp",
                        "oauth": { "client_id": "client-a" }
                    },
                    "static": {
                        "type": "http",
                        "url": "https://static.example.com/mcp",
                        "headers": { "Authorization": "Bearer token" }
                    }
                }
            }"#,
        )
        .unwrap();
        let hub = root.join("hub");
        McpOAuthApiState {
            agent_name: "agent".to_string(),
            workspace_dir: workspace,
            oauth: McpOAuthService::new(
                hub.clone(),
                residuum_config::agent_keys::AgentKeys::new_shared(hub),
            ),
            registry: None,
        }
    }

    #[tokio::test]
    async fn status_includes_only_oauth_eligible_servers_and_works_while_stopped() {
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let response = mcp_oauth_api_router(test_state(dir.path()))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/mcp/oauth/status")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let servers = status
            .get("servers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(servers.len(), 1);
        let server = servers.first().unwrap();
        assert_eq!(server.get("name").unwrap(), "remote");
        assert_eq!(server.get("runtime").unwrap(), "stopped");
        assert_eq!(server.get("authorized").unwrap(), false);
        assert_eq!(server.get("connected_with_oauth").unwrap(), false);
        assert_eq!(
            server.get("callback_url").unwrap(),
            "http://127.0.0.1:8080/api/agents/agent/mcp/oauth/callback"
        );
    }

    #[tokio::test]
    async fn one_bad_callback_does_not_hide_other_servers_status() {
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let path = state.workspace_dir.join("config/mcp.json");
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            raw.replace(
                "\"static\": {",
                "\"bad\": { \"type\": \"http\", \"url\": \"https://bad.example/mcp\", \"oauth\": { \"redirect_uri\": \"https://elsewhere.example/wrong\" } }, \"static\": {",
            ),
        )
        .unwrap();
        let response = mcp_oauth_api_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/mcp/oauth/status")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let servers = status
            .get("servers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(servers.len(), 2);
        let bad = servers
            .iter()
            .find(|server| server.get("name").unwrap() == "bad")
            .unwrap();
        assert_eq!(bad.get("callback_url").unwrap(), "");
        assert!(
            bad.get("error")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("callback path")
        );
        let remote = servers
            .iter()
            .find(|server| server.get("name").unwrap() == "remote")
            .unwrap();
        assert_eq!(remote.get("error").unwrap(), &serde_json::Value::Null);
        assert_eq!(remote.get("runtime").unwrap(), "stopped");
    }

    #[tokio::test]
    async fn status_rejects_a_configured_callback_that_authorize_would_reject() {
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let path = state.workspace_dir.join("config/mcp.json");
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            raw.replace(
                "\"oauth\": { \"client_id\": \"client-a\" }",
                "\"oauth\": { \"client_id\": \"client-a\", \"redirect_uri\": \"https://hub.example/api/agents/agent/mcp/oauth/callback?leak=1\" }",
            ),
        )
        .unwrap();
        let response = mcp_oauth_api_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/mcp/oauth/status")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let remote = status
            .get("servers")
            .and_then(|servers| servers.as_array())
            .and_then(|servers| servers.first())
            .unwrap();
        assert_eq!(
            remote.get("callback_url").unwrap(),
            "",
            "a callback with a query must not be offered"
        );
        assert!(
            remote
                .get("error")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("query"),
            "the status must explain the same problem authorize would: {remote}"
        );
    }

    #[tokio::test]
    async fn sign_out_reconnects_the_server_into_authorization_required() {
        use tower::ServiceExt as _;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).insert_header("www-authenticate", "Bearer"))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state(dir.path());
        let path = state.workspace_dir.join("config/mcp.json");
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            raw.replace(
                "https://mcp.example.com/mcp",
                &format!("{}/mcp", server.uri()),
            ),
        )
        .unwrap();
        let hub = dir.path().join("hub");
        let registry = residuum_mcp::McpRegistry::new_shared_with_spawn_env(
            Arc::new(tokio::sync::RwLock::new(None)),
            residuum_config::agent_keys::AgentKeys::new_shared(hub.join("agent-keys")),
            hub,
            state.workspace_dir.clone(),
            "agent".to_string(),
            state.oauth.clone(),
        );
        state.registry = Some(Arc::clone(&registry));

        let response = mcp_oauth_api_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/mcp/oauth/remote/disconnect")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let servers = registry.read().await.servers();
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers.first().unwrap().status,
            McpStatus::NeedsAuthorization
        );
    }

    #[tokio::test]
    async fn an_unknown_callback_state_returns_a_safe_handoff_without_credentials() {
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let response = mcp_oauth_api_router(test_state(dir.path()))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/mcp/oauth/callback?code=not-logged&state=unknown")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let location = response
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(location.contains("mcp_oauth=failed"));
        assert!(!location.contains("not-logged"));
        assert!(!location.contains("unknown"));
    }
}
