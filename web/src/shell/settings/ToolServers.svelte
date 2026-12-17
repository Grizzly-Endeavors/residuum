<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import {
    cancelMcpOAuthSignIn,
    disconnectMcpOAuth,
    fetchMcpOAuthStatus,
    startMcpOAuthSignIn,
  } from "../../lib/api";
  import { userErrorMessage } from "../../lib/errors";
  import { notifyStagedRemoval } from "../../lib/form-undo";
  import type { McpOAuthServerStatus } from "../../lib/generated/McpOAuthServerStatus";
  import { mcpOAuthHandoffProblem, takeMcpOAuthHandoff } from "../../lib/mcp-oauth-handoff";
  import { serverNameProblem } from "../../lib/mcp-form";
  import type { McpServerEntry } from "../../lib/types";
  import {
    Badge,
    Button,
    EmptyState,
    IconButton,
    SegmentedControl,
    TextField,
    type Choice,
  } from "../../lib/ui";
  import McpCatalog from "./McpCatalog.svelte";
  import McpServerFields, { oauthAuthorizationConflict } from "./McpServerFields.svelte";
  import { fieldError, type AgentSectionProps } from "./sections";
  import SettingsGroup from "./SettingsGroup.svelte";
  import SettingsSection from "./SettingsSection.svelte";

  let { scope, section }: AgentSectionProps = $props();

  type Transport = "stdio" | "http";
  const TRANSPORTS: readonly Choice<Transport>[] = [
    { value: "stdio", label: "Command" },
    { value: "http", label: "Web address" },
  ];
  const TRANSPORT_HINTS: Readonly<Record<Transport, string>> = {
    stdio: "Residuum starts it on this computer.",
    http: "It runs somewhere else, and Residuum connects to its address.",
  };

  const open = new SvelteSet<string>();
  const oauthBusy = new SvelteSet<string>();
  // The sign-in tab of each server whose flow is still pending, so Cancel can
  // close it.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- nothing renders from it
  const oauthTabs = new Map<string, Window>();
  // A save reaches the running agent a moment later, so the status is re-read
  // for a little while after one.
  const SETTLE_MS = 10_000;
  let settleUntil = 0;
  let statusRequest = 0;
  let statusAgent: string | undefined;
  let statusRaw: string | null = null;
  let oauthStatus = $state<Record<string, McpOAuthServerStatus>>({});
  let oauthProblem = $state("");
  // Kept apart from oauthProblem so a later successful read clears only its
  // own failure, never a sign-in error the user hasn't read yet.
  let statusProblem = $state("");
  let oauthNotice = $state("");
  const oauthDirty = $derived(scope.mcpFile.dirty);

  const blankServer = (): McpServerEntry => ({
    name: "",
    transport: "stdio",
    command: "",
    args: [],
    env: {},
    url: "",
    headers: {},
  });

  let adding = $state(false);
  let draft = $state<McpServerEntry>(blankServer());
  let tried = $state(false);
  let nameField = $state<HTMLInputElement | HTMLTextAreaElement>();
  let addButton = $state<HTMLButtonElement>();

  const draftHttp = $derived(draft.transport === "http");
  const nameProblem = $derived(tried ? serverNameProblem(draft.name, scope.mcpServers) : null);
  const missing = $derived.by(() => {
    if (!tried) return {};
    if (!draftHttp) {
      return draft.command.trim() === "" ? { command: "Enter the command that starts it." } : {};
    }
    if ((draft.url ?? "").trim() === "") return { url: "Enter its address." };
    const conflict = oauthAuthorizationConflict(draft);
    return conflict === undefined ? {} : { oauth: conflict };
  });

  const hasProblems = (name: string): boolean =>
    scope.diagnostics.some((placed) => placed.field?.kind === "mcp" && placed.field.name === name);

  function summary(server: McpServerEntry): string {
    return server.transport === "http"
      ? (server.url ?? "")
      : [server.command, ...server.args].join(" ");
  }

  function remove(server: McpServerEntry): void {
    const servers = scope.mcpServers;
    const at = servers.indexOf(server);
    if (at < 0) return;
    const removed = $state.snapshot(server);
    servers.splice(at, 1);
    notifyStagedRemoval(`Removed ${removed.name}. Save changes to keep it removed.`, () => {
      const now = scope.mcpServers;
      if (!now.some((entry) => entry.name === removed.name)) {
        now.splice(Math.min(at, now.length), 0, removed);
      }
    });
  }

  async function startAdding(): Promise<void> {
    adding = true;
    await tick();
    nameField?.focus();
  }

  async function stopAdding(): Promise<void> {
    adding = false;
    draft = blankServer();
    tried = false;
    await tick();
    addButton?.focus();
  }

  function hasStaticAuthorization(server: McpServerEntry): boolean {
    return Object.keys(server.headers ?? {}).some((name) => name.toLowerCase() === "authorization");
  }

  function oauthFor(server: McpServerEntry): McpOAuthServerStatus | undefined {
    return oauthStatus[server.name];
  }

  // Only a server connected without OAuth (a public one) or still connecting
  // hides the row; one that failed or lost its sign-in keeps Sign in.
  function showOAuth(server: McpServerEntry): boolean {
    if (server.transport !== "http") return false;
    if (server.oauth !== undefined) return true;
    const status = oauthFor(server);
    if (status === undefined) return false;
    return (
      status.runtime === "needs_authorization" ||
      status.runtime === "stopped" ||
      status.runtime === "failed" ||
      status.connected_with_oauth ||
      status.authorized ||
      status.pending
    );
  }

  function signedOut(status: McpOAuthServerStatus | undefined): boolean {
    return status?.runtime === "running" && status.connected_with_oauth && !status.authorized;
  }

  function oauthLabel(server: McpServerEntry): string {
    const status = oauthFor(server);
    if (status?.pending) return "Signing in…";
    if (status?.runtime === "needs_authorization" || signedOut(status)) return "Sign in required";
    if (status?.runtime === "failed") return "Connection failed";
    if (status?.runtime === "running" && status.authorized) return "Signed in · Connected";
    if (status?.runtime === "running") return "Connected";
    if (status?.authorized) return "Signed in";
    return "OAuth";
  }

  async function refreshOAuth(): Promise<void> {
    // Only the newest read applies, so a slow answer, or one for the agent
    // shown before, never overwrites a newer status.
    const request = ++statusRequest;
    if (
      !scope.mcpServers.some(
        (server) => server.transport === "http" && !hasStaticAuthorization(server),
      )
    ) {
      oauthStatus = {};
      statusProblem = "";
      return;
    }
    try {
      const response = await fetchMcpOAuthStatus(scope.agent);
      if (request !== statusRequest) return;
      oauthStatus = Object.fromEntries(response.servers.map((server) => [server.name, server]));
      statusProblem = "";
      for (const name of [...oauthTabs.keys()]) {
        if (!oauthStatus[name]?.pending && !oauthBusy.has(name)) oauthTabs.delete(name);
      }
    } catch (error) {
      if (request !== statusRequest) return;
      statusProblem = userErrorMessage(error, { action: "Couldn't read MCP sign-in status." });
    }
  }

  // Only a web address may replace the blank tab: it runs with this page's
  // origin, so a javascript: URL there would run as Residuum.
  function isWebAddress(url: string): boolean {
    try {
      const { protocol } = new URL(url);
      return protocol === "https:" || protocol === "http:";
    } catch {
      return false;
    }
  }

  async function signIn(server: McpServerEntry): Promise<void> {
    if (oauthDirty) {
      oauthProblem = "Save or discard your Tool Servers changes before signing in.";
      return;
    }
    const tab = window.open("about:blank", "_blank");
    if (tab === null) {
      oauthProblem =
        "Your browser blocked the sign-in tab. Allow pop-ups for this page, then try again.";
      return;
    }
    oauthBusy.add(server.name);
    oauthProblem = "";
    oauthNotice = "";
    oauthTabs.set(server.name, tab);
    try {
      const { url } = await startMcpOAuthSignIn(scope.agent, server.name);
      if (!isWebAddress(url)) {
        tab.close();
        oauthTabs.delete(server.name);
        oauthProblem = `Couldn't start signing in to ${server.name}. Its sign-in address isn't a web address, so Residuum didn't open it.`;
        await cancelMcpOAuthSignIn(scope.agent, server.name);
        await refreshOAuth();
        return;
      }
      tab.opener = null;
      tab.location.replace(url);
      await refreshOAuth();
    } catch (error) {
      tab.close();
      oauthTabs.delete(server.name);
      oauthProblem = userErrorMessage(error, {
        action: `Couldn't start signing in to ${server.name}.`,
      });
    } finally {
      oauthBusy.delete(server.name);
    }
  }

  async function cancelSignIn(server: McpServerEntry): Promise<void> {
    oauthBusy.add(server.name);
    oauthProblem = "";
    try {
      await cancelMcpOAuthSignIn(scope.agent, server.name);
      oauthTabs.get(server.name)?.close();
      oauthTabs.delete(server.name);
      await refreshOAuth();
    } catch (error) {
      oauthProblem = userErrorMessage(error, { action: "Couldn't cancel the sign-in." });
    } finally {
      oauthBusy.delete(server.name);
    }
  }

  async function signOut(server: McpServerEntry): Promise<void> {
    oauthBusy.add(server.name);
    oauthProblem = "";
    oauthNotice = "";
    try {
      await disconnectMcpOAuth(scope.agent, server.name);
      await refreshOAuth();
      oauthNotice = `Signed out of ${server.name}. Its local OAuth credentials were removed.`;
    } catch (error) {
      oauthProblem = userErrorMessage(error, { action: `Couldn't sign out of ${server.name}.` });
    } finally {
      oauthBusy.delete(server.name);
    }
  }

  onMount(() => {
    const handoff = takeMcpOAuthHandoff();
    const problem = mcpOAuthHandoffProblem(handoff);
    if (problem !== null) oauthProblem = problem;
    if (handoff === "connected") oauthNotice = "Signed in and connected to the MCP server.";
    if (handoff === "authorized")
      oauthNotice = "Signed in. The server will connect when its agent starts.";
    const onFocus = (): void => void refreshOAuth();
    window.addEventListener("focus", onFocus);
    const timer = window.setInterval(() => {
      const changing = Object.values(oauthStatus).some(
        (status) => status.pending || status.runtime === "pending",
      );
      if (changing || Date.now() < settleUntil) void refreshOAuth();
    }, 2000);
    return () => {
      window.removeEventListener("focus", onFocus);
      window.clearInterval(timer);
    };
  });

  // Read the status when the section opens, when it switches to another
  // agent, and whenever the saved server list changes (a save, or a change on
  // disk), not just on focus.
  $effect(() => {
    const agent = scope.agent;
    const raw = scope.mcpFile.raw;
    untrack(() => {
      if (agent !== statusAgent) {
        oauthStatus = {};
        oauthTabs.clear();
      } else if (statusRaw !== null && raw !== statusRaw) {
        settleUntil = Date.now() + SETTLE_MS;
      }
      statusAgent = agent;
      statusRaw = raw;
      void refreshOAuth();
    });
  });

  function addDraft(): void {
    tried = true;
    if (nameProblem !== null || Object.keys(missing).length > 0) return;
    const name = draft.name.trim();
    scope.mcpServers.push(
      draftHttp
        ? {
            ...blankServer(),
            name,
            transport: "http",
            url: (draft.url ?? "").trim(),
            headers: draft.headers,
            oauth: draft.oauth,
          }
        : {
            ...blankServer(),
            name,
            command: draft.command.trim(),
            args: draft.args,
            env: draft.env,
          },
    );
    void stopAdding();
  }
</script>

<SettingsSection
  {scope}
  {section}
  title="Tool servers"
  lede={`Programs that give ${scope.agent} more tools to use. Changes apply when you save them.`}
>
  <SettingsGroup title="Servers">
    {#if oauthProblem}<p class="oauth-message error" role="alert">{oauthProblem}</p>{/if}
    {#if statusProblem}<p class="oauth-message error" role="alert">{statusProblem}</p>{/if}
    {#if oauthNotice}<p class="oauth-message" role="status">{oauthNotice}</p>{/if}
    {#if scope.mcpServers.length === 0}
      <EmptyState>No tool servers yet. Add one, or pick one from the catalog.</EmptyState>
    {:else}
      <ul class="servers" aria-label="Servers">
        {#each scope.mcpServers as server (server)}
          {@const expanded = open.has(server.name) || hasProblems(server.name)}
          {@const problem = fieldError(scope, { kind: "mcp", name: server.name })}
          <li class="server">
            <div class="server-head">
              <div class="server-text">
                <span class="server-name">
                  {server.name}
                  {#if server.transport === "http"}<Badge>HTTP</Badge>{/if}
                </span>
                <code class="server-line">{summary(server)}</code>
              </div>
              <IconButton
                icon="edit"
                label="Edit {server.name}"
                aria-expanded={expanded}
                onclick={() => {
                  if (expanded) open.delete(server.name);
                  else open.add(server.name);
                }}
              />
              <IconButton
                icon="trash"
                label="Remove {server.name}"
                onclick={() => remove(server)}
              />
            </div>
            {#if problem}<p class="server-problem">{problem}</p>{/if}
            {#if showOAuth(server)}
              {@const status = oauthFor(server)}
              <div class="oauth-row">
                <Badge>{oauthLabel(server)}</Badge>
                <div class="oauth-actions">
                  {#if status?.pending}
                    <Button
                      size="sm"
                      variant="quiet"
                      loading={oauthBusy.has(server.name)}
                      onclick={() => void cancelSignIn(server)}
                    >
                      Cancel sign-in
                    </Button>
                  {:else}
                    <Button
                      size="sm"
                      icon="external-link"
                      disabled={oauthDirty || status?.callback_url === ""}
                      loading={oauthBusy.has(server.name)}
                      onclick={() => void signIn(server)}
                    >
                      {status?.authorized ? "Reauthorize" : "Sign in"}
                    </Button>
                    {#if status?.authorized}
                      <Button
                        size="sm"
                        variant="quiet"
                        disabled={oauthDirty}
                        loading={oauthBusy.has(server.name)}
                        onclick={() => void signOut(server)}
                      >
                        Sign out
                      </Button>
                    {/if}
                  {/if}
                </div>
              </div>
              {#if oauthDirty}<p class="oauth-hint">
                  Save or discard your changes before managing sign-in.
                </p>{/if}
              {#if expanded && status?.callback_url}
                <p class="oauth-hint">
                  OAuth callback: <code>{status.callback_url}</code>
                </p>
              {/if}
            {/if}
            {#if oauthFor(server)?.error}<p class="server-problem">
                {oauthFor(server)?.error}
              </p>{/if}
            {#if expanded}
              <div class="fields">
                <McpServerFields
                  {server}
                  errorOf={(field) => fieldError(scope, { kind: "mcp", name: server.name, field })}
                />
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}

    {#if adding}
      <form
        class="fields add"
        aria-label="Add a tool server"
        onsubmit={(event) => {
          event.preventDefault();
          addDraft();
        }}
      >
        <TextField
          label="Name"
          code
          autocomplete="off"
          spellcheck="false"
          bind:value={draft.name}
          bind:element={nameField}
          error={nameProblem ?? undefined}
        />
        <SegmentedControl
          label="How Residuum reaches it"
          value={draftHttp ? "http" : "stdio"}
          options={TRANSPORTS}
          hint={TRANSPORT_HINTS[draftHttp ? "http" : "stdio"]}
          onchange={(transport) => (draft.transport = transport)}
        />
        <McpServerFields server={draft} {missing} />
        <div class="actions">
          <Button variant="quiet" onclick={() => void stopAdding()}>Cancel</Button>
          <Button type="submit" variant="primary">Add server</Button>
        </div>
      </form>
    {:else}
      <div>
        <Button icon="plus" bind:element={addButton} onclick={() => void startAdding()}>
          Add a server
        </Button>
      </div>
    {/if}
  </SettingsGroup>

  <SettingsGroup title="Add from the catalog" lede="Common tool servers, ready to add.">
    <McpCatalog
      isAdded={(name) => scope.mcpServers.some((server) => server.name === name)}
      onadd={(server) => scope.mcpServers.push(server)}
    />
  </SettingsGroup>
</SettingsSection>

<style>
  .servers {
    display: flex;
    flex-direction: column;
    list-style: none;
  }

  .server {
    padding: var(--space-8) 0;

    & + & {
      border-top: 1px solid var(--color-line);
    }
  }

  .server-head {
    display: flex;
    align-items: center;
    gap: var(--space-4);
  }

  .server-text {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .server-name {
    display: flex;
    align-items: center;
    gap: var(--space-8);
    font-weight: var(--font-weight-medium);
  }

  .server-line {
    overflow: hidden;
    color: var(--color-text-3);
    font-size: var(--font-size-xs);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .server-problem {
    margin-top: var(--space-4);
    color: var(--color-err-text);
    font-size: var(--font-size-sm);
  }

  .oauth-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-8);
    margin-top: var(--space-8);
  }

  .oauth-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-4);
  }

  .oauth-hint {
    margin-top: var(--space-4);
    color: var(--color-text-3);
    font-size: var(--font-size-xs);
    overflow-wrap: anywhere;
  }

  .oauth-message {
    margin-bottom: var(--space-8);
    color: var(--color-text-2);
    font-size: var(--font-size-sm);

    &.error {
      color: var(--color-err-text);
    }
  }

  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-12);
    padding: var(--space-12) 0 var(--space-8);
  }

  .add {
    padding-top: var(--space-16);
    border-top: 1px solid var(--color-line);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--space-8);
  }
</style>
