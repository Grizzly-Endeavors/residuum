# MCP (Model Context Protocol)

Residuum extends the agent's tool set with external MCP servers — spawned
stdio children or remote HTTP endpoints — reconciled against desired state
and exposed alongside the agent's built-in tools.

## Config: `config/mcp.json`

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/data"]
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

Same `mcpServers` map format used by Claude Code/Desktop. `${VAR}` /
`${VAR:-default}` expansion applies to HTTP header values only, not stdio
`env`. A bad entry (missing `command`/`url`, unrecognized transport) drops
just that server — never a hard failure.

Editing `mcp.json` via `write_file`/`edit_file`, the Files editor,
`POST /api/agents/<agent>/workspace/validate`, or Settings → (agent) → Advanced → Raw config reports
invalid JSON, a missing `command`/`url`, or an unrecognized/deprecated
transport as a diagnostic alongside the save — the write always goes
through rather than being rejected. Only the patch endpoint that merges a
diff into the file on disk still refuses outright, since a diff can't be
applied to unparseable content.

A tool call has no automatic cutoff by default: it runs until it finishes or
the turn is stopped (Cancel / `stop_agent` interrupts an in-flight call
immediately). Setting `timeout_secs` on a server opts that server's calls
into a fixed timeout instead; a call that runs past it returns a plain-language
error naming the tool, the server, and the number of seconds.

## OAuth

HTTP servers without a static `Authorization` header negotiate OAuth when challenged. Authorization Code + PKCE, metadata discovery, pre-registered clients, Client ID Metadata Documents, and Dynamic Client Registration are supported through `rmcp`. A challenged server enters `NeedsAuthorization` without affecting other servers, and Residuum never opens a browser during startup or an autonomous call. The person chooses **Sign in** in Settings → (agent) → Advanced → Tool servers; the one-time, 15-minute callback works with a running or stopped agent, and a successful callback reconnects a running server.

Most servers need no extra fields. Optional `oauth` keys are `client_id`, `client_secret`, `scopes`, `redirect_uri`, and `client_metadata_url`. A client secret requires a client ID and may be a `secret:<name>` or `${agent-key:<name>}` reference. An explicit redirect must use `/api/agents/<agent>/mcp/oauth/callback`. OAuth on stdio, or an `oauth` object combined with a static `Authorization` header, is a per-server diagnostic.

Tokens and the registered client ID live in the dedicated encrypted `hub/mcp-oauth/` store, scoped to agent, server, resource, and client identity — never in `mcp.json` or the agent-readable secret store. Dynamic registration is for public clients; a registration secret is not persisted, so confidential clients must be pre-registered. Discovery keeps rmcp's private-address protections; a private authorization server reached only by hostname is not currently supported. Refreshes and refresh-token rotation persist automatically. A rejected refresh token is cleared for reauthorization; transient failures keep the credential visible. **Reauthorize** replaces a grant only after the new one saves. **Sign out** removes the local credential and reconnects without it (normally into `NeedsAuthorization`) but does not revoke at the provider. Client-credentials OAuth is not supported.

To give a server a credential without writing it into `mcp.json`, reference an agent key: `"env": { "GITHUB_TOKEN": "${agent-key:github_token}" }` or `"headers": { "Authorization": "Bearer ${agent-key:remote_api}" }`. It is resolved when the server connects; an unknown key fails that server's connection. See [agent-keys](agent-keys.md).

A value that is exactly `secret:<name>` resolves from the hub's secret store (where provider keys and chat tokens live) when the server connects, e.g. `"env": { "TAVILY_API_KEY": "secret:mcp_tavily_tavily_api_key" }`. It must be the whole value, not part of one; a name the store doesn't hold fails that server's connection. The setup wizard stores the tool server keys it asks for this way, as `mcp_<server>_<variable>`. A key written in plain text still works and reaches the server unchanged.

## Tools

No dedicated tools — once a server is running, its tools are merged directly
into the agent's available tool set, in name order within each server.
