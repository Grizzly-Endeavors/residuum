# MCP (Model Context Protocol)

MCP servers extend the agent's tool set with external tools served by a separate process, either a spawned stdio child or a remote HTTP endpoint. Residuum maintains a registry of running servers, reconciles it against desired state, and exposes each server's tools alongside the agent's built-in tools.

## Configuration: `config/mcp.json`

Server definitions live in `config/mcp.json` (workspace-level, via `WorkspaceLayout::mcp_json()`), in the same `mcpServers` map format used by Claude Code/Desktop:

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/data"],
      "env": { "SOME_TOKEN": "${agent-key:some_token}" }
    },
    "hosted-search": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${API_TOKEN}" },
      "timeout_secs": 30
    }
  }
}
```

The loader (`residuum_workspace::config::load_mcp_servers_map`, in `crates/workspace/src/config.rs`) accepts either the Residuum-native `transport` field (`"stdio"` | `"http"`) or the Claude Code/Desktop `type` field (`"stdio"` | `"streamable-http"` | `"http"` | `"sse"`); `type` takes priority when both are present. `"sse"` is recognized but skipped with a warning (deprecated by the MCP spec), as is any unrecognized transport value. For HTTP servers, `url` is preferred over `command` as the address; a server missing both is skipped with a warning. A stdio server missing `command` is likewise skipped. None of these are hard failures — a bad entry drops that one server, not the whole file.

The web UI's Settings (the agent → Advanced → Tool servers) edits `mcp.json` through `PATCH /api/agents/{name}/mcp/patch` (`crates/hub/src/web/config.rs`, applied by `residuum_workspace::mcp_patch::apply_mcp_patch`), which merges only the fields the form changed into the file already on disk rather than rewriting it from form state. Adding, editing and removing a server are staged and written by Save changes, which answers with the workspace checkpoint taken before the write for Undo. A server's transport is shown and edited truthfully — HTTP servers expose `url`/`headers`, stdio servers expose `command`, `args` (one per line) and `env` — and any field the form doesn't model, such as `timeout_secs` (on a touched server or an untouched one), survives the edit. Removing a server in the form removes just that entry. An `mcp.json` that fails to parse is left untouched and the patch is refused with an error naming the file. The section's catalog (`GET /api/hub/mcp-catalog`) adds a common server with a press; a key it asks for is written into the server's `env` as typed, and a `${agent-key:<name>}` reference typed instead keeps it out of the file. A catalog that can't be read shows the reason with Try again.

Editing `mcp.json` through the agent's `write_file`/`edit_file` tools, the Files editor, `POST /api/agents/{name}/workspace/validate` (with `path: "config/mcp.json"`), or Settings → (agent) → Advanced → Raw config (`PUT /api/agents/{name}/mcp/raw`) reports the same problems `load_mcp_servers_map` would skip: a JSON syntax error (with `serde_json`'s line/column), an unrecognized or deprecated (`sse`) transport, or a server missing the `url`/`command` its transport needs. The save always goes through on all of these surfaces — a diagnostic names which server won't load instead of the write being rejected. `PATCH /api/agents/{name}/mcp/patch` is the one exception: it merges a diff into the file already on disk, so it still refuses outright when that file doesn't parse — there's nothing to patch.

## Transports

`McpServerEntry::transport` (`crates/mcp/src/types.rs`) selects the connection strategy in `McpClient::connect` (`crates/mcp/src/client.rs`):

- **Stdio** (default): spawns `entry.command` with `entry.args` as a child process and speaks MCP over stdin/stdout (`TokioChildProcess`). The tool-PATH handle (see [tools.md](tools.md)) is applied to the child's `PATH` first, then the entry's own `env` — so an explicit `PATH` in the entry still wins.
- **Http**: connects to `entry.command` (the URL) via Streamable HTTP (`StreamableHttpClientTransport`). If `headers` is non-empty, header values are expanded for env interpolation and attached as custom headers.

Both paths perform the MCP handshake via `rmcp`'s `ServiceExt::serve`; a spawn/dial failure or a handshake failure both surface as connection errors, and the caller (the registry) marks the server `Failed` with that reason.

## OAuth for HTTP servers

An HTTP server without a static `Authorization` header uses `rmcp`'s OAuth client. A server that answers the MCP handshake with an OAuth challenge enters `NeedsAuthorization` rather than `Failed`: its tools stay unavailable, other servers and the agent keep running, and no browser opens during startup, reload, or an autonomous tool call. Servers that need no authentication connect as before, and a configured `Authorization` header keeps the original static-header path with no OAuth negotiation.

Settings → (agent) → Advanced → Tool servers shows **Sign in** when authorization is needed, when the server's connection failed, and when a running server's OAuth credential was rejected and cleared (the status route's `connected_with_oauth` tells that server from a public one). The section re-reads the status when it opens, when the saved server list changes, and for a short while after a save, since the agent reconnects a moment later. Sign-in uses Authorization Code with PKCE S256, protected-resource and authorization-server metadata discovery, and the registration mechanism the server supports: a pre-registered client, a Client ID Metadata Document, or Dynamic Client Registration. The authorization endpoint comes from server-published metadata, so the hub opens it only when it is HTTPS, or HTTP to a loopback host, with a host and no embedded credentials; anything else (a `javascript:` URL, say) refuses the sign-in, and the web app checks the scheme again before navigating. The browser returns to `/api/agents/{name}/mcp/oauth/callback`; the default callback origin is the local or Residuum Cloud origin the person is using. The callback is a one-time, expiring (15-minute), in-memory flow bound to the agent, server, resource, and callback origin. A restart or **Cancel sign-in** forgets it, so starting again is safe. Authorization also works while the agent is stopped; a successful callback reconnects a running agent's server, and a stopped agent uses the saved credentials on its next start. Token exchange success and MCP connection success are reported separately.

Most servers need no OAuth fields in `mcp.json`. These optional fields support pre-registered clients and providers with particular requirements:

```json
{
  "type": "http",
  "url": "https://example.com/mcp",
  "oauth": {
    "client_id": "optional-client-id",
    "client_secret": "secret:optional_secret_reference",
    "scopes": ["optional.scope"],
    "redirect_uri": "https://residuum.example/api/agents/main/mcp/oauth/callback",
    "client_metadata_url": "https://residuum.example/client-metadata.json"
  }
}
```

`client_secret` also accepts an `${agent-key:<name>}` reference and requires `client_id`. An explicit `redirect_uri` must use the hub callback path shown above, though its origin may differ from the current one, and like every callback it must be HTTP(S) without credentials, query, or fragment; the status route reports the same problem the authorize route would. OAuth on a stdio server, a secret without a client ID, or an `oauth` object together with a static `Authorization` header is a per-server diagnostic and that entry does not load.

Access tokens, refresh tokens, the registered client ID, and the callback used for a grant live in the dedicated encrypted `hub/mcp-oauth/` store, not in `mcp.json`, the agent-readable secret store, browser storage, or checkpoints. Records are scoped to agent, server, resource URL, and configured client identity, so changing a URL or client ID cannot send the old credential to the wrong place. The store file is shared by every agent and server, so each write is an atomic load-modify-write under one in-process lock that is held for the disk I/O only; one server's sign-in or refresh can't overwrite another's record. A code exchange or token refresh holds a separate lock for its own credentials across the network call and save, so a slow token endpoint delays only that server. The decrypted store is cached by the encrypted file's exact bytes and dropped on every write. `rmcp` refreshes rejected or expired access tokens and persists rotated refresh tokens; a definitive `invalid_grant` clears the rejected credential (unless it was replaced since the refresh read it) so the person can sign in again. Transient discovery, network, and storage failures stay visible and do not silently discard credentials. **Reauthorize** keeps the existing grant until a replacement is saved. **Sign out** cancels a pending flow, removes the local credential, and reconnects the server without it (normally into `NeedsAuthorization`); it does not claim to revoke the grant at the provider. Dynamic registration is intended for public clients; a secret issued during dynamic registration is not persisted, so a confidential client must be pre-registered with its secret in `oauth.client_secret`. OAuth discovery keeps `rmcp`'s default private-address protections: a private or loopback authorization server can be used when the MCP base URL is an IP literal of the same class, but a private authorization server reached only by hostname is not currently supported. Client-credentials/machine-to-machine OAuth and provider-specific workarounds are not part of this flow.

The supporting routes are `GET /api/agents/{name}/mcp/oauth/status`, `POST .../{server}/authorize`, `GET .../callback`, and `POST .../{server}/cancel` and `/disconnect`. Responses are `no-store`; callback queries, authorization codes, tokens, client secrets, and PKCE material are not logged, and artifact-origin pages cannot initiate or manage OAuth.

## `${agent-key:<name>}` references

Stdio `env` values, HTTP `headers` values, and `oauth.client_secret` may contain `${agent-key:<name>}` anywhere in the value. `McpRegistry::connect` resolves them against the agent key store before spawning or dialing, so the value reaches the server without ever appearing in `mcp.json`. An unknown key, or an unterminated reference, fails that server's connection with an error naming the problem; an entry with no references never touches the store. `${agent-key:...}` references resolve only against the agent key store; a whole-value `secret:<name>` (below) is how an entry reads the hub's secret store. See [Agent keys](agent-keys.md).

## `secret:<name>` references

A stdio `env` value, an HTTP `headers` value, or `oauth.client_secret` that is exactly `secret:<name>` resolves against the hub's secret store (`residuum_config::secrets::SecretStore` in the hub config directory, the same store that holds provider keys and chat-app tokens). `McpRegistry::resolve_secrets`, called from `McpRegistry::connect`, swaps each such value for the stored secret before spawning or dialing, so the key never appears in `mcp.json`. The reference must be the whole value: `Bearer secret:token` is passed through as written. A name the store doesn't hold fails that server's connection with an error naming the server, the variable or header, and the missing secret; a store that can't be loaded fails it the same way. An entry with no `secret:` value never loads the store, and any other value, including a key written in plain text, reaches the server unchanged.

The setup wizard writes tool server keys this way. When a catalog server asks for a key, the wizard stores what was typed on Save as the secret `mcp_<server>_<variable>` (the variable name in lower case, so Tavily's `TAVILY_API_KEY` becomes `mcp_tavily_tavily_api_key`) through `POST /api/hub/secrets`, and writes `secret:mcp_tavily_tavily_api_key` into the server's `env`. The wizard's `localStorage` draft never holds these keys: a server restored from a draft shows that its key needs entering again, and the Save step lists every provider and tool server that would be saved without a key.

## `${VAR}` / `${VAR:-default}` expansion

`expand_env_vars` (`crates/core/src/util/env_expand.rs`) expands `${VAR}` and `${VAR:-default}` patterns against the process's own environment. It applies only to HTTP server **header values** at connect time (`expand_header_env_vars`), after agent key references are resolved — a missing variable with no default resolves to an empty string; an empty (but set) variable does **not** trigger the default, which diverges from POSIX shell semantics. Stdio `env` entries are passed through to the child process as literal strings without this expansion.

## Registry and reconciliation

`McpRegistry` (`crates/mcp/src/registry.rs`) tracks servers in a map keyed by name, each a `TrackedServer { name, command, args, entry, status, auth_challenge, client, tools }`. Status is one of `Pending`, `Running`, `NeedsAuthorization`, or `Failed(reason)`. The map is always in name order: `mcp.json` is read in name order, and a server that restarts returns to its place. So the tool definitions, and which server owns a colliding tool name, depend only on the config, not on the order the file lists servers or the order they connected in.

- **`reconcile(desired)`** — pure diff, no I/O. Servers in `desired` that aren't already `Running`/`Pending`/`NeedsAuthorization` go into `start` (and are immediately re-tracked as `Pending`, replacing any stale entry). An active server whose complete saved entry changed goes into `restart`; an unchanged one is left alone. Tracked servers not in `desired` and currently active go into `stop`. A `Failed` server whose name is still in `desired` is treated as absent and restarted.
- **`reconcile_and_connect(desired)`** — runs `reconcile`, then disconnects and reconnects changed entries, connects everything in `start`, and disconnects everything in `stop`, returning an `McpReconcileReport` (`started`, `stopped`, `failures: Vec<(name, error)>`). OAuth authorization required is a recoverable state, not a startup degradation or a `failures` entry. This is the workspace-level reconciliation path: it runs at startup against `config/mcp.json` and again on a live config reload (`handle_workspace_reload` in `crates/gateway/src/event_loop/run_loop.rs`) — a config edit that removes a server tears it down, one that adds a server starts it, without a restart. The reload passes the standalone web-search server (see `connect_servers`) along with the `mcp.json` servers (`with_web_search_mcp_entry` in `crates/gateway/src/startup/mod.rs`), so editing `mcp.json` doesn't stop it.
- **`connect_servers(entries)`** — purely additive; never stops or removes existing servers, and skips an entry whose name is already `Running`/`Pending`/`NeedsAuthorization` even if the entry itself (e.g. an API key) changed. Used for one-off attachments outside the desired-state model, e.g. the standalone web-search MCP servers (Brave/Tavily, wired in `connect_web_search_mcp` in `crates/gateway/src/startup/mod.rs`) that aren't declared in `mcp.json` at all. On a config reload that changes the standalone web search backend, `gateway::reload::reload_web_search` disconnects whichever brave/tavily server was previously running by name first, then calls `connect_web_search_mcp` again — the skip-if-already-tracked behavior otherwise means a same-named backend's changed credentials would never take effect.
- **`connect(entry)`** — the low-level step: builds an `McpClient`, lists its tools, and marks the server `Running` with the discovered `ToolDefinition`s cached. A server's tools are kept in name order, whatever order the server listed them in. On an OAuth challenge it marks the tracked entry `NeedsAuthorization` and retains the challenge for the next sign-in attempt; on any other failure it marks the entry `Failed` with the error text (visible via `servers()`).

## Consumption

- **`tool_definitions()`** returns the flat union of `ToolDefinition`s from every `Running` server — this is what gets merged into the agent's available tool set. Names aren't guaranteed unique across servers or against built-ins, so a deterministic collision policy applies before this union is built: a built-in tool always wins, and among MCP servers the running one whose name sorts first wins; the losing tool is shadowed (excluded from the union, never dispatched) and the collision is logged once at `warn`. See [`crates/mcp/src/registry.rs`](../../crates/mcp/src/registry.rs) for the implementation.
- **`call_tool(name, args)`** routes the call to the `Running` server whose name sorts first among those whose tool list contains `name`, and to its `McpClient`. Unknown tool names return `ToolError::NotFound`; a found-but-broken client (an internal-consistency bug, not a user error) returns `ToolError::Execution` and is logged at `error`. A call has no automatic cutoff by default — it runs until it finishes or the user or agent stops the turn, since `stop_agent` already interrupts an in-flight tool call immediately (the turn loop races every MCP call against the turn's stop token; see [background-tasks.md](background-tasks.md) and `crates/agent/src/turn.rs::execute_tool`). Setting `timeout_secs` on a server entry in `mcp.json` (see above) opts that server's calls back into a fixed timeout: a call that runs past it fails with a plain-language error naming the tool, the server, and the configured number of seconds.
- A tool result's text blocks are joined with newlines (`extract_text_content`). Its image blocks (a browser server's screenshot, say) are shown to the model, prepared the way `read_file` prepares an image (`extract_images`): one with a side over 8,000 pixels is scaled down. An image that can't be decoded is left out with a note in the result. Other block types (audio, embedded resources) are dropped.
- Each image a tool returned is also saved to `~/.residuum/hub/tool-results/<agent>/<time>-<tool>-<call id>-<n>.<ext>`, and the result gets a line naming that path, so the agent can pass it to `send_message`'s `file_path`. The model only sees the picture, and a path the server reports (such as Playwright MCP's own screenshot file) is on the server's machine, which may not be this one. Saved images are deleted after seven days with the other saved results (see [Large Tool Results](turn-control.md#large-tool-results)). If an image can't be saved, the line says so and the model still sees it.
- A result over 32,000 characters is saved to a file and kept in the conversation as an excerpt, the same as a built-in tool's. See [Large Tool Results](turn-control.md#large-tool-results).

## Interaction with Other Systems

- **Tool PATH**: stdio servers resolve their `command` against the effective tool `PATH` (configured dirs + `~/.residuum/hub/bin` + inherited `PATH`), injected into the registry via `McpRegistry::new_shared_with_spawn_env`. See [tools.md](tools.md).
- **Background tasks**: sub-agents share the same `SharedMcpRegistry` as the main agent — there is no per-agent isolation. See [background-tasks.md](background-tasks.md).
