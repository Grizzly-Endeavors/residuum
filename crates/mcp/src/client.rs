use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use http::{HeaderName, HeaderValue};
use rmcp::RoleClient;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock,
    Implementation, ProtocolVersion,
};
use rmcp::service::{RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::Value;

use crate::types::{McpServerEntry, McpTransport};
use residuum_core::util::expand_env_vars;
use residuum_inference::ToolDefinition;
use residuum_inference::{ImageData, ToolError, ToolResult, prepare_inline_image};

pub(crate) struct McpClient {
    service: RunningService<RoleClient, ClientConfig>,
    server_name: String,
    timeout: Option<Duration>,
}

impl McpClient {
    #[tracing::instrument(skip_all, fields(mcp.server = %entry.name))]
    pub(crate) async fn connect(
        entry: &McpServerEntry,
        tools_path: Option<&OsStr>,
        workspace_root: Option<&Path>,
    ) -> Result<Self, anyhow::Error> {
        match entry.transport {
            McpTransport::Stdio => Self::connect_stdio(entry, tools_path, workspace_root).await,
            McpTransport::Http => Self::connect_http(entry).await,
        }
    }

    async fn connect_stdio(
        entry: &McpServerEntry,
        tools_path: Option<&OsStr>,
        workspace_root: Option<&Path>,
    ) -> Result<Self, anyhow::Error> {
        tracing::debug!(command = %entry.command, "connecting to mcp server (stdio)");
        let mut cmd = tokio::process::Command::new(&entry.command);
        cmd.args(&entry.args);
        if let Some(root) = workspace_root {
            cmd.current_dir(root);
        }
        if let Some(path) = tools_path {
            cmd.env("PATH", path);
        }
        for (key, val) in &entry.env {
            cmd.env(key, val);
        }

        let transport = TokioChildProcess::new(cmd)
            .map_err(|e| anyhow::anyhow!("failed to spawn mcp server '{}': {e}", entry.name))?;

        let service = client_config().serve(transport).await.map_err(|e| {
            anyhow::anyhow!("mcp handshake failed for server '{}': {e}", entry.name)
        })?;

        Ok(Self {
            service,
            server_name: entry.name.clone(),
            timeout: entry.timeout_secs.map(Duration::from_secs),
        })
    }

    async fn connect_http(entry: &McpServerEntry) -> Result<Self, anyhow::Error> {
        tracing::debug!(url = %entry.command, "connecting to mcp server (http)");
        let mut config = StreamableHttpClientTransportConfig::with_uri(entry.command.as_str());

        if !entry.headers.is_empty() {
            let expanded = expand_header_env_vars(&entry.headers)?;
            config = config.custom_headers(expanded);
        }

        let transport = StreamableHttpClientTransport::<reqwest::Client>::from_config(config);

        let service = client_config().serve(transport).await.map_err(|e| {
            anyhow::anyhow!(
                "mcp http connection failed for server '{}' at {}: {e}",
                entry.name,
                entry.command
            )
        })?;

        Ok(Self {
            service,
            server_name: entry.name.clone(),
            timeout: entry.timeout_secs.map(Duration::from_secs),
        })
    }

    #[tracing::instrument(skip_all, fields(mcp.server = %self.server_name))]
    pub(crate) async fn list_tools(&self) -> Result<Vec<ToolDefinition>, anyhow::Error> {
        let tools = self.service.peer().list_all_tools().await.map_err(|e| {
            anyhow::anyhow!(
                "failed to list tools from mcp server '{}': {e}",
                self.server_name
            )
        })?;

        Ok(tools
            .into_iter()
            .map(|t| ToolDefinition {
                name: t.name.into_owned(),
                description: t.description.map(Cow::into_owned).unwrap_or_default(),
                parameters: Value::Object(t.input_schema.as_ref().clone()),
            })
            .collect())
    }

    #[must_use]
    pub(crate) fn handle(&self) -> McpClientHandle {
        McpClientHandle {
            peer: self.service.peer().clone(),
            server_name: self.server_name.clone(),
            timeout: self.timeout,
        }
    }

    pub(crate) async fn shutdown(self) {
        if let Err(e) = self.service.cancel().await {
            tracing::warn!(
                server = %self.server_name,
                error = %e,
                "mcp server shutdown returned error"
            );
        } else {
            tracing::debug!(server = %self.server_name, "mcp server shutdown complete");
        }
    }
}

#[derive(Debug, Clone)]
pub struct McpClientHandle {
    peer: rmcp::service::Peer<RoleClient>,
    server_name: String,
    timeout: Option<Duration>,
}

impl McpClientHandle {
    #[tracing::instrument(skip_all, fields(mcp.tool = %name, mcp.server = %self.server_name))]
    pub async fn call_tool(&self, name: &str, args: Value) -> Result<ToolResult, ToolError> {
        tracing::debug!(tool = %name, server = %self.server_name, "dispatching mcp tool call");
        let arguments = coerce_tool_args(args)?;

        let mut params = CallToolRequestParams::new(name.to_string());
        if let Some(args_map) = arguments {
            params = params.with_arguments(args_map);
        }

        let call: Pin<Box<dyn Future<Output = _> + Send + '_>> =
            Box::pin(self.peer.call_tool(params));
        let outcome = run_with_optional_timeout(self.timeout, call).await;
        let result: CallToolResult = match outcome {
            Ok(inner) => inner.map_err(|e| {
                ToolError::Execution(format!(
                    "mcp tool call '{name}' on server '{}' failed: {e}",
                    self.server_name
                ))
            })?,
            Err(elapsed) => {
                return Err(ToolError::Execution(format!(
                    "the '{name}' tool timed out after {}s on mcp server '{}' — this server's \
                     configured timeout_secs in mcp.json was reached before it finished",
                    elapsed.as_secs(),
                    self.server_name
                )));
            }
        };

        let is_error = result.is_error.unwrap_or(false);
        let mut output = extract_text_content(&result.content);
        let images = if result.content.iter().any(|c| c.as_image().is_some()) {
            let content = result.content;
            match residuum_core::util::spawn_blocking_in_span(move || {
                let mut notes = String::new();
                let imgs = extract_images(&content, &mut notes);
                (imgs, notes)
            })
            .await
            {
                Ok((imgs, notes)) => {
                    if !notes.is_empty() {
                        if !output.is_empty() {
                            output.push('\n');
                        }
                        output.push_str(&notes);
                    }
                    imgs
                }
                Err(e) => {
                    tracing::warn!(error = %e, "preparing mcp tool images did not finish");
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str("[The tool returned an image that couldn't be prepared.]");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

        if is_error {
            tracing::warn!(output = %output, "mcp tool returned error response");
        } else {
            tracing::debug!("mcp tool call completed");
        }

        Ok(ToolResult {
            output,
            is_error,
            images,
        })
    }
}

async fn run_with_optional_timeout<T>(
    timeout: Option<Duration>,
    fut: impl Future<Output = T>,
) -> Result<T, Duration> {
    match timeout {
        Some(duration) => tokio::time::timeout(duration, fut)
            .await
            .map_err(|_elapsed| duration),
        None => Ok(fut.await),
    }
}

fn coerce_tool_args(args: Value) -> Result<Option<serde_json::Map<String, Value>>, ToolError> {
    match args {
        Value::Object(map) => Ok(Some(map)),
        Value::Null => Ok(None),
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => Err(
            ToolError::InvalidArguments("mcp tool arguments must be an object".to_string()),
        ),
    }
}

fn expand_header_env_vars(
    headers: &BTreeMap<String, String>,
) -> Result<HashMap<HeaderName, HeaderValue>, anyhow::Error> {
    let mut result = HashMap::with_capacity(headers.len());
    for (name, value) in headers {
        let header_name = HeaderName::try_from(name.as_str())
            .map_err(|e| anyhow::anyhow!("invalid header name '{name}': {e}"))?;
        let expanded = expand_env_vars(value);
        let header_value = HeaderValue::try_from(expanded.as_str())
            .map_err(|e| anyhow::anyhow!("invalid header value for '{name}': {e}"))?;
        result.insert(header_name, header_value);
    }
    Ok(result)
}

fn client_config() -> ClientConfig {
    ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("residuum", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
}

fn extract_text_content(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .enumerate()
        .fold(String::new(), |mut acc, (i, s)| {
            if i > 0 {
                acc.push('\n');
            }
            acc.push_str(s);
            acc
        })
}

/// The images a tool returned, prepared the way `read_file` prepares one
/// (scaled down when a side is over the model's limit). An image that can't
/// be used is left out with a note on `output`, so the model knows the tool
/// sent one.
fn extract_images(content: &[ContentBlock], output: &mut String) -> Vec<ImageData> {
    use base64::Engine as _;

    let mut images = Vec::new();
    for image in content.iter().filter_map(ContentBlock::as_image) {
        let prepared = base64::engine::general_purpose::STANDARD
            .decode(image.data.trim())
            .map_err(|e| format!("its data isn't valid base64: {e}"))
            .and_then(|bytes| prepare_inline_image(&bytes, &image.mime_type));
        match prepared {
            Ok((data, _)) => images.push(data),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    mime_type = %image.mime_type,
                    "left out an image an mcp tool returned"
                );
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push_str(&format!(
                    "[The tool returned an image ({}) that couldn't be used: {e}]",
                    image.mime_type
                ));
            }
        }
    }
    images
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient")
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn with_a_configured_timeout_a_slow_call_is_cut_off() {
        let slow = async {
            residuum_core::testing::clock::elapse(Duration::from_millis(200)).await;
            "unreachable"
        };
        let result = run_with_optional_timeout(Some(Duration::from_millis(20)), slow).await;
        assert_eq!(
            result,
            Err(Duration::from_millis(20)),
            "should report the configured duration that elapsed"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn with_no_timeout_configured_a_slow_call_still_completes() {
        let slow = async {
            residuum_core::testing::clock::elapse(Duration::from_millis(50)).await;
            "done"
        };
        let result = run_with_optional_timeout(None, slow).await;
        assert_eq!(
            result,
            Ok("done"),
            "should run to completion with no cutoff"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_stdio_resolves_binary_from_tools_path() {
        let dir = std::env::temp_dir().join(format!("residuum-mcp-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("residuum_fake_mcp");
        std::fs::remove_file(&link).ok();
        std::os::unix::fs::symlink("/bin/sh", &link).unwrap();

        let mut parts = vec![dir.clone()];
        if let Some(inherited) = std::env::var_os("PATH") {
            parts.extend(std::env::split_paths(&inherited));
        }
        let path = std::env::join_paths(parts).unwrap();

        let entry = McpServerEntry {
            name: "fake-mcp".to_string(),
            command: "residuum_fake_mcp".to_string(),
            args: vec!["-c".to_string(), "exit 0".to_string()],
            env: BTreeMap::new(),
            transport: McpTransport::Stdio,
            headers: BTreeMap::new(),
            timeout_secs: None,
        };

        let missing_err = McpClient::connect(&entry, None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            missing_err.contains("failed to spawn"),
            "should fail to spawn without the tools PATH: {missing_err}"
        );

        let connected = residuum_core::testing::wait::guarded(
            "the spawned fake server to fail its handshake",
            McpClient::connect(&entry, Some(path.as_os_str()), None),
        )
        .await;
        let err = connected.unwrap_err().to_string();
        assert!(
            err.contains("handshake failed"),
            "spawn should succeed via the tools PATH (handshake then fails): {err}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_stdio_spawns_in_the_workspace_root_not_the_process_cwd() {
        // Not a real MCP server: a shell that writes its own cwd to a file and
        // exits, so the handshake fails — but by then it has written the file
        // this test checks. It is the shell itself, not a script written here:
        // executing a file this process just wrote fails with "Text file busy"
        // when a test on another thread forks while the file is still open for
        // writing, because the forked child holds a copy of the descriptor
        // until it execs.
        let dir = std::env::temp_dir().join(format!("residuum-mcp-cwd-{}", std::process::id()));
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let pwd_file = dir.join("pwd.txt");

        let entry = McpServerEntry {
            name: "fake-mcp-cwd".to_string(),
            command: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "pwd > \"$1\"".to_string(),
                "sh".to_string(),
                pwd_file.to_str().unwrap().to_string(),
            ],
            env: BTreeMap::new(),
            transport: McpTransport::Stdio,
            headers: BTreeMap::new(),
            timeout_secs: None,
        };

        let result = residuum_core::testing::wait::guarded(
            "the spawned fake server to fail its handshake",
            McpClient::connect(&entry, None, Some(&workspace)),
        )
        .await;
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("handshake failed"),
            "the fake process isn't a real mcp server, so it should spawn and the handshake should fail: {err}"
        );

        let printed = std::fs::canonicalize(std::fs::read_to_string(&pwd_file).unwrap().trim())
            .unwrap_or_else(|e| panic!("child should have written its cwd to {pwd_file:?}: {e}"));
        let expected = std::fs::canonicalize(&workspace).unwrap();
        assert_eq!(
            printed, expected,
            "the spawned server should start in the configured workspace root"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn connect_http_invalid_url_returns_error() {
        let entry = McpServerEntry {
            name: "bad-http".to_string(),
            command: "http://127.0.0.1:1/nonexistent".to_string(),
            args: vec![],
            env: BTreeMap::new(),
            transport: McpTransport::Http,
            headers: BTreeMap::new(),
            timeout_secs: None,
        };

        let result = McpClient::connect(&entry, None, None).await;
        assert!(result.is_err(), "http connect to invalid URL should fail");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("bad-http"),
            "error should mention server name: {err}"
        );
    }

    #[tokio::test]
    async fn connect_stdio_nonexistent_binary_returns_error() {
        let entry = McpServerEntry {
            name: "bad-stdio".to_string(),
            command: "/nonexistent/binary".to_string(),
            args: vec![],
            env: BTreeMap::new(),
            transport: McpTransport::Stdio,
            headers: BTreeMap::new(),
            timeout_secs: None,
        };

        let result = McpClient::connect(&entry, None, None).await;
        assert!(
            result.is_err(),
            "stdio connect to nonexistent binary should fail"
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("bad-stdio"),
            "error should mention server name: {err}"
        );
    }

    #[test]
    fn coerce_tool_args_rejects_bool() {
        let result = coerce_tool_args(serde_json::json!(true));
        assert!(
            matches!(result, Err(ToolError::InvalidArguments(_))),
            "bool args should return InvalidArguments"
        );
    }

    #[test]
    fn coerce_tool_args_rejects_number() {
        let result = coerce_tool_args(serde_json::json!(42));
        assert!(
            matches!(result, Err(ToolError::InvalidArguments(_))),
            "number args should return InvalidArguments"
        );
    }

    #[test]
    fn coerce_tool_args_rejects_string() {
        let result = coerce_tool_args(serde_json::json!("hello"));
        assert!(
            matches!(result, Err(ToolError::InvalidArguments(_))),
            "string args should return InvalidArguments"
        );
    }

    #[test]
    fn coerce_tool_args_rejects_array() {
        let result = coerce_tool_args(serde_json::json!([1, 2, 3]));
        assert!(
            matches!(result, Err(ToolError::InvalidArguments(_))),
            "array args should return InvalidArguments"
        );
    }

    #[test]
    fn extract_text_content_empty_returns_empty_string() {
        assert_eq!(
            extract_text_content(&[]),
            "",
            "empty content slice should return empty string"
        );
    }

    #[test]
    fn extract_text_content_non_text_block_returns_empty_string() {
        let content = vec![ContentBlock::image("base64data", "image/png")];
        assert_eq!(
            extract_text_content(&content),
            "",
            "non-text content block should return empty string"
        );
    }

    #[test]
    fn extract_text_content_mixed_blocks_returns_only_text() {
        let content = vec![
            ContentBlock::text("hello"),
            ContentBlock::image("base64data", "image/png"),
            ContentBlock::text("world"),
        ];
        assert_eq!(
            extract_text_content(&content),
            "hello\nworld",
            "mixed blocks should return only text joined by newlines"
        );
    }

    /// A 1×1 PNG, base64-encoded as an MCP image block carries it.
    const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";

    #[test]
    fn extract_images_keeps_each_image_block() {
        let content = vec![
            ContentBlock::text("Took the screenshot."),
            ContentBlock::image(PIXEL_PNG, "image/png"),
        ];
        let mut output = extract_text_content(&content);

        let images = extract_images(&content, &mut output);

        assert_eq!(images.len(), 1);
        let image = images.first().expect("one image");
        assert_eq!(image.media_type, "image/png");
        assert_eq!(image.data, PIXEL_PNG);
        assert_eq!(
            output, "Took the screenshot.",
            "a usable image adds no note"
        );
    }

    #[test]
    fn extract_images_notes_an_image_it_cannot_use() {
        let content = vec![
            ContentBlock::text("Took the screenshot."),
            ContentBlock::image("not base64!", "image/png"),
        ];
        let mut output = extract_text_content(&content);

        let images = extract_images(&content, &mut output);

        assert!(images.is_empty());
        assert!(
            output.starts_with(
                "Took the screenshot.\n[The tool returned an image (image/png) that couldn't be used: "
            ),
            "{output}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_stdio_round_trips_list_tools_and_call_tool() {
        let script = concat!(
            "while IFS= read -r line; do ",
            "case \"$line\" in ",
            "*'\"method\":\"initialize\"'*) ",
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"mock-stdio\",\"version\":\"1.0\"}}}' ;; ",
            "*'\"method\":\"notifications/initialized\"'*) ;; ",
            "*'\"method\":\"tools/list\"'*) ",
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"ping\",\"description\":\"Ping tool\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"msg\":{\"type\":\"string\"}}}}]}}' ;; ",
            "*'\"method\":\"tools/call\"'*) ",
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"pong: hello\"}],\"isError\":false}}' ;; ",
            "esac; ",
            "done",
        );
        let entry = McpServerEntry {
            name: "stdio-mock".to_string(),
            command: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
            env: BTreeMap::new(),
            transport: McpTransport::Stdio,
            headers: BTreeMap::new(),
            timeout_secs: Some(5),
        };

        let client = McpClient::connect(&entry, None, None).await.unwrap();
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1, "should discover one tool");
        let first_tool = tools.first().unwrap();
        assert_eq!(first_tool.name, "ping", "tool name should match");
        assert_eq!(
            first_tool.description, "Ping tool",
            "tool description should match"
        );
        assert_eq!(
            first_tool.parameters.get("type").and_then(Value::as_str),
            Some("object"),
            "inputSchema should convert into parameters JSON object"
        );

        let result = client
            .handle()
            .call_tool("ping", serde_json::json!({"msg": "hello"}))
            .await
            .unwrap();
        assert!(!result.is_error, "tool call should succeed");
        assert_eq!(result.output, "pong: hello", "tool output should match");

        client.shutdown().await;
    }

    #[tokio::test]
    async fn connect_http_round_trips_with_custom_headers() {
        use wiremock::matchers::{body_string_contains, header, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("x-api-key", "expanded-secret"))
            .and(body_string_contains("\"method\":\"initialize\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mock-http", "version": "1.0" }
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("x-api-key", "expanded-secret"))
            .and(body_string_contains(
                "\"method\":\"notifications/initialized\"",
            ))
            .respond_with(ResponseTemplate::new(202))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("x-api-key", "expanded-secret"))
            .and(body_string_contains("\"method\":\"tools/list\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "tools": [{
                        "name": "remote_echo",
                        "description": "Remote echo",
                        "inputSchema": { "type": "object" }
                    }]
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("x-api-key", "expanded-secret"))
            .and(body_string_contains("\"method\":\"tools/call\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": {
                    "content": [{ "type": "text", "text": "http-ok" }],
                    "isError": false
                }
            })))
            .mount(&server)
            .await;

        let mut headers = BTreeMap::new();
        headers.insert(
            "X-Api-Key".to_string(),
            "${RESIDUUM_MCP_TEST_UNSET_VAR:-expanded-secret}".to_string(),
        );
        let entry = McpServerEntry {
            name: "http-mock".to_string(),
            command: format!("{}/mcp", server.uri()),
            args: vec![],
            env: BTreeMap::new(),
            transport: McpTransport::Http,
            headers,
            timeout_secs: Some(5),
        };

        let client = McpClient::connect(&entry, None, None).await.unwrap();
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1, "should list remote tool");
        assert_eq!(
            tools.first().unwrap().name,
            "remote_echo",
            "remote tool name should match"
        );

        let res = client
            .handle()
            .call_tool("remote_echo", Value::Null)
            .await
            .unwrap();
        assert!(!res.is_error, "remote call should succeed");
        assert_eq!(res.output, "http-ok", "remote output should match");

        client.shutdown().await;
    }
}
