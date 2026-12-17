<script module lang="ts">
  import type { McpServerEntry } from "../../lib/types";

  export const OAUTH_AUTHORIZATION_CONFLICT =
    "OAuth and a static Authorization header cannot be used together. Remove one of them.";

  export function oauthAuthorizationConflict(server: McpServerEntry): string | undefined {
    const header = Object.keys(server.headers ?? {}).some(
      (name) => name.toLowerCase() === "authorization",
    );
    if (server.transport !== "http" || !header || server.oauth === undefined) return undefined;
    return OAUTH_AUTHORIZATION_CONFLICT;
  }
</script>

<script lang="ts">
  import { untrack } from "svelte";
  import {
    argsText,
    pairsText,
    parseArgs,
    parsePairs,
    skippedLinesProblem,
  } from "../../lib/mcp-form";
  import type { McpOAuthConfig } from "../../lib/types";
  import { TextField } from "../../lib/ui";

  type ServerField = "command" | "args" | "env" | "url" | "headers" | "oauth";
  type OAuthTextField = Exclude<keyof McpOAuthConfig, "scopes">;

  interface Props {
    server: McpServerEntry;
    errorOf?: (field: ServerField) => string | undefined;
    missing?: Partial<Record<ServerField, string>>;
  }

  let { server, errorOf = () => undefined, missing = {} }: Props = $props();

  const typed = untrack(() => ({
    args: argsText(server.args),
    env: pairsText(server.env),
    headers: pairsText(server.headers ?? {}),
    scopes: (server.oauth?.scopes ?? []).join("\n"),
  }));
  let args = $state(typed.args);
  let env = $state(typed.env);
  let headers = $state(typed.headers);
  let scopes = $state(typed.scopes);
  let envSkipped = $state<number[]>([]);
  let headersSkipped = $state<number[]>([]);

  const http = $derived(server.transport === "http");
  const staticAuthorization = $derived(
    Object.keys(server.headers ?? {}).some((name) => name.toLowerCase() === "authorization"),
  );
  const oauthConflict = $derived(oauthAuthorizationConflict(server));
  const errorFor = (field: ServerField, own?: string): string | undefined =>
    missing[field] ?? own ?? errorOf(field);

  function updateOAuth(oauth: McpOAuthConfig): void {
    server.oauth = Object.keys(oauth).length > 0 ? oauth : undefined;
  }

  function setOAuthField(field: OAuthTextField, value: string): void {
    const oauth = { ...server.oauth };
    if (value.trim()) oauth[field] = value;
    else delete oauth[field];
    updateOAuth(oauth);
  }

  function setOAuthScopes(value: string): void {
    const list = value
      .split("\n")
      .map((scope) => scope.trim())
      .filter(Boolean);
    const oauth = { ...server.oauth };
    if (list.length > 0) oauth.scopes = list;
    else delete oauth.scopes;
    updateOAuth(oauth);
  }
</script>

{#if http}
  <TextField
    label="Address"
    code
    bind:value={server.url}
    placeholder="https://tools.example.com/mcp"
    autocomplete="off"
    spellcheck="false"
    error={errorFor("url")}
  />
  <TextField
    label="Headers"
    multiline
    rows={3}
    code
    spellcheck="false"
    bind:value={headers}
    oninput={(event) => {
      const read = parsePairs(event.currentTarget.value);
      server.headers = read.pairs;
      headersSkipped = read.skipped;
    }}
    hint={"One per line, as Name=value. ${NAME} reads a variable from Residuum's environment, and ${agent-key:name} a key from Saved keys."}
    error={errorFor("headers", skippedLinesProblem(headersSkipped))}
  />
  {@const oauthError = errorFor("oauth", oauthConflict)}
  {#if oauthError}<p class="oauth-error" role="alert">{oauthError}</p>{/if}
  {#if !staticAuthorization || server.oauth !== undefined}
    <fieldset class="oauth">
      <legend>OAuth (optional)</legend>
      <p class="oauth-hint">
        Leave every field empty to use automatic MCP discovery and registration with the hub
        callback. OAuth starts automatically when the server returns 401.
      </p>
      <TextField
        label="Client ID"
        code
        value={server.oauth?.client_id ?? ""}
        oninput={(event) => setOAuthField("client_id", event.currentTarget.value)}
        autocomplete="off"
        spellcheck="false"
      />
      <TextField
        label="Client secret reference"
        code
        value={server.oauth?.client_secret ?? ""}
        oninput={(event) => setOAuthField("client_secret", event.currentTarget.value)}
        hint={"Use secret:name or ${agent-key:name}."}
        autocomplete="off"
        spellcheck="false"
      />
      <TextField
        label="Scopes"
        multiline
        rows={3}
        code
        bind:value={scopes}
        oninput={(event) => setOAuthScopes(event.currentTarget.value)}
        hint="One per line."
        spellcheck="false"
      />
      <TextField
        label="Redirect URI"
        code
        value={server.oauth?.redirect_uri ?? ""}
        oninput={(event) => setOAuthField("redirect_uri", event.currentTarget.value)}
        autocomplete="off"
        spellcheck="false"
      />
      <TextField
        label="Client metadata URL"
        code
        value={server.oauth?.client_metadata_url ?? ""}
        oninput={(event) => setOAuthField("client_metadata_url", event.currentTarget.value)}
        autocomplete="off"
        spellcheck="false"
      />
    </fieldset>
  {:else}
    <p class="oauth-hint">OAuth is off while an Authorization header is set.</p>
  {/if}
{:else}
  <TextField
    label="Command"
    code
    bind:value={server.command}
    placeholder="npx"
    autocomplete="off"
    spellcheck="false"
    error={errorFor("command")}
  />
  <TextField
    label="Arguments"
    multiline
    rows={3}
    code
    spellcheck="false"
    bind:value={args}
    oninput={(event) => {
      server.args = parseArgs(event.currentTarget.value);
    }}
    hint="One per line."
    error={errorFor("args")}
  />
  <TextField
    label="Environment variables"
    multiline
    rows={3}
    code
    spellcheck="false"
    bind:value={env}
    oninput={(event) => {
      const read = parsePairs(event.currentTarget.value);
      server.env = read.pairs;
      envSkipped = read.skipped;
    }}
    hint={"One per line, as NAME=value. ${agent-key:name} reads a key from Saved keys, so it stays out of this file."}
    error={errorFor("env", skippedLinesProblem(envSkipped))}
  />
{/if}

<style>
  .oauth {
    display: flex;
    flex-direction: column;
    gap: var(--space-12);
    min-width: 0;
    margin: 0;
    padding: var(--space-12) 0 0;
    border: 0;
    border-top: 1px solid var(--color-line);
  }

  legend {
    padding: 0;
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-medium);
  }

  .oauth-hint,
  .oauth-error {
    font-size: var(--font-size-xs);
    --leading: var(--line-height-ui);
  }

  .oauth-hint {
    color: var(--color-text-3);
  }

  .oauth-error {
    color: var(--color-err-text);
  }
</style>
