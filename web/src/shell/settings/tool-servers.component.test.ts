import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from "vitest";
import { CACHE_KEY_MCP_CATALOG } from "../../lib/api";
import { invalidate } from "../../lib/cache";
import type { McpOAuthServerStatus } from "../../lib/generated/McpOAuthServerStatus";
import { router } from "../../lib/router.svelte";
import { settingsModel } from "../../lib/settings-model.svelte";
import { toast } from "../../lib/toast.svelte";
import type { McpCatalogEntry } from "../../lib/types";
import {
  fireEvent,
  jsonResponse,
  mockFetch,
  render,
  screen,
  settle,
  stubWebSocket,
} from "../../test/component";
import { fakeAgentConfig, type FakeAgentConfig } from "../../test/fake-config";
import SettingsModal from "../SettingsModal.svelte";
import { waitFor } from "../../test/wait";

const CATALOG: McpCatalogEntry[] = [
  {
    name: "github",
    description: "GitHub repos, issues and pull requests",
    command: "npx",
    args: ["-y", "@org/server-github"],
    env: { GITHUB_TOKEN: "" },
    category: "dev",
    requires_input: [{ field: "env.GITHUB_TOKEN", label: "GitHub token" }],
    install_hint: "Requires Node.js 18+",
  },
  {
    name: "fetch",
    description: "Fetch web pages",
    command: "npx",
    args: ["-y", "@org/server-fetch"],
    env: {},
    category: "web",
    requires_input: [],
    install_hint: "",
  },
];

const OAUTH_PROVIDER_URL = "https://provider.example/authorize?state=oauth-state";

let agent = "";
let server: FakeAgentConfig;
let count = 0;
let catalogFails = 0;
let oauthStatuses: McpOAuthServerStatus[] = [];
let oauthRequests: string[] = [];
let oauthProviderUrl = OAUTH_PROVIDER_URL;

function oauthStatus(overrides: Partial<McpOAuthServerStatus> = {}): McpOAuthServerStatus {
  return {
    name: "linear",
    runtime: "needs_authorization",
    authorized: false,
    pending: false,
    connected_with_oauth: false,
    error: null,
    callback_url: "http://localhost:7700/api/agents/agent/mcp/oauth/callback",
    ...overrides,
  };
}

const saveBar = (): HTMLElement | null => screen.queryByRole("region", { name: "Unsaved changes" });
const mcpPatches = (): unknown[] =>
  server.requests
    .filter((request) => request.method === "PATCH" && request.url.endsWith("/mcp/patch"))
    .map((request) => JSON.parse(request.body ?? "{}") as unknown);
const serverNames = (): string[] =>
  [...screen.getByRole("list", { name: "Servers" }).querySelectorAll(".server-name")].map(
    (name) => name.firstChild?.textContent?.trim() ?? "",
  );

async function open(): Promise<void> {
  render(SettingsModal);
  await router.openSettings({ scope: agent, section: "servers" });
  await settle();
  await waitFor(() => {
    expect(screen.getByRole("heading", { name: "Tool servers" })).toBeTruthy();
  });
}

async function type(input: HTMLElement, value: string): Promise<void> {
  await fireEvent.input(input, { target: { value } });
  await settle();
}

async function press(name: string): Promise<void> {
  await fireEvent.click(screen.getByRole("button", { name }));
  await settle();
}

beforeEach(() => {
  stubWebSocket();
  vi.stubGlobal("matchMedia", (media: string) => ({
    media,
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  for (const id of [...toast.toasts.keys()]) toast.dismiss(id);
  invalidate(CACHE_KEY_MCP_CATALOG);
  catalogFails = 0;
  oauthStatuses = [];
  oauthRequests = [];
  oauthProviderUrl = OAUTH_PROVIDER_URL;
  agent = `servers-${String(++count)}`;
  server = fakeAgentConfig(agent, {
    mcp: JSON.stringify({ mcpServers: { files: { command: "fs-server", args: ["/data"] } } }),
  });
  mockFetch((url, init) => {
    if (url === "/api/hub/mcp-catalog") {
      if (catalogFails > 0) {
        catalogFails -= 1;
        return jsonResponse({ error: "catalog unavailable" }, 503);
      }
      return jsonResponse(CATALOG);
    }
    const method = init?.method ?? "GET";
    const oauthBase = `/api/agents/${agent}/mcp/oauth`;
    if (url === `${oauthBase}/status` && method === "GET") {
      oauthRequests.push(`${method} ${url}`);
      return jsonResponse({ servers: oauthStatuses });
    }
    if (url === `${oauthBase}/linear/authorize` && method === "POST") {
      oauthRequests.push(`${method} ${url}`);
      return jsonResponse({ url: oauthProviderUrl, redirect_uri: oauthStatus().callback_url });
    }
    if (url === `${oauthBase}/linear/cancel` && method === "POST") {
      oauthRequests.push(`${method} ${url}`);
      oauthStatuses = [oauthStatus()];
      return jsonResponse({ ok: true });
    }
    if (url === `${oauthBase}/linear/disconnect` && method === "POST") {
      oauthRequests.push(`${method} ${url}`);
      oauthStatuses = [oauthStatus()];
      return jsonResponse({ ok: true });
    }
    return server.handler(url, init);
  });
});

afterEach(async () => {
  await router.replacePlace({ kind: "home" });
  for (const scope of settingsModel.stagedScopes) scope.discard();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("the Tool servers section", () => {
  it("shows a catalog that couldn't be read as an error with Try again, never as empty", async () => {
    catalogFails = 1;
    await open();
    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent("Couldn't read the tool server catalog.");
    });
    expect(screen.queryByText("The catalog has no servers in it.")).toBeNull();
    await press("Try again");
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Add fetch" })).toBeTruthy();
    });
  });

  it("asks for a catalog server's key, then stages it with the key in its variables", async () => {
    await open();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Add github" })).toBeTruthy();
    });
    await press("Add github");
    await fireEvent.submit(screen.getByRole("form", { name: "Add github" }));
    await settle();
    expect(screen.getByText("Enter the GitHub token.")).toBeTruthy();
    expect(saveBar()).toBeNull();

    await type(screen.getByLabelText("GitHub token"), " ghp_123 ");
    await fireEvent.submit(screen.getByRole("form", { name: "Add github" }));
    await settle();
    expect(serverNames()).toEqual(["files", "github"]);
    expect(screen.getByText("Added")).toBeTruthy();
    expect(saveBar()).toHaveTextContent("You have unsaved changes.");

    await press("Save changes");
    await waitFor(() => {
      expect(saveBar()).toBeNull();
    });
    expect(mcpPatches()).toEqual([
      {
        mcpServers: {
          github: {
            type: "stdio",
            command: "npx",
            args: ["-y", "@org/server-github"],
            env: { GITHUB_TOKEN: "ghp_123" },
          },
        },
      },
    ]);
  });

  it("stages a removal, which Discard brings back without writing anything", async () => {
    await open();
    await press("Remove files");
    expect(screen.queryByRole("list", { name: "Servers" })).toBeNull();
    expect(saveBar()).toHaveTextContent("You have unsaved changes.");
    await press("Discard");
    expect(serverNames()).toEqual(["files"]);
    expect(mcpPatches()).toEqual([]);
  });

  it("edits a server's arguments one per line, and saves only what changed", async () => {
    await open();
    await press("Edit files");
    expect(screen.getByLabelText("Arguments")).toHaveValue("/data");
    await type(screen.getByLabelText("Arguments"), "/data\n/home/bear/My Notes\n");
    await type(screen.getByLabelText("Environment variables"), "LOG=debug\nnot a pair");
    expect(screen.getByText(/Line 2 has no NAME= before the value/)).toBeTruthy();
    await press("Save changes");
    await waitFor(() => {
      expect(mcpPatches()).toEqual([
        {
          mcpServers: {
            files: { args: ["/data", "/home/bear/My Notes"], env: { LOG: "debug" } },
          },
        },
      ]);
    });
  });

  it("adds a server by hand, checking its name and what it needs first", async () => {
    await open();
    await press("Add a server");
    expect(document.activeElement).toBe(screen.getByLabelText("Name"));
    await fireEvent.submit(screen.getByRole("form", { name: "Add a tool server" }));
    await settle();
    expect(screen.getByText("Give the server a name.")).toBeTruthy();
    expect(screen.getByText("Enter the command that starts it.")).toBeTruthy();

    await type(screen.getByLabelText("Name"), "files");
    expect(screen.getByText("There's already a server named files.")).toBeTruthy();
    await type(screen.getByLabelText("Name"), "search");
    await fireEvent.click(screen.getByRole("radio", { name: "Web address" }));
    await settle();
    await type(screen.getByLabelText("Address"), "https://search.example/mcp");
    await type(screen.getByLabelText("Headers"), "Authorization=Bearer ${agent-key:search}");
    await fireEvent.submit(screen.getByRole("form", { name: "Add a tool server" }));
    await settle();

    expect(serverNames()).toEqual(["files", "search"]);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Add a server" }));
    await press("Save changes");
    await waitFor(() => {
      expect(mcpPatches()).toEqual([
        {
          mcpServers: {
            search: {
              type: "http",
              url: "https://search.example/mcp",
              headers: { Authorization: "Bearer ${agent-key:search}" },
            },
          },
        },
      ]);
    });
  });

  describe("MCP OAuth for an HTTP server", () => {
    function configureLinear(withOAuth = true): void {
      server.files.mcp = JSON.stringify({
        mcpServers: {
          linear: {
            type: "http",
            url: "https://linear.example/mcp",
            ...(withOAuth ? { oauth: { client_id: "client-id" } } : {}),
          },
        },
      });
    }

    beforeEach(() => {
      configureLinear();
      oauthStatuses = [oauthStatus()];
    });

    function stubPopup(blocked = false): {
      openSpy: MockInstance<typeof window.open>;
      tab: {
        opener: unknown;
        location: { replace: ReturnType<typeof vi.fn> };
        close: ReturnType<typeof vi.fn>;
      };
    } {
      const tab = {
        opener: window as unknown,
        location: { replace: vi.fn() },
        close: vi.fn(),
      };
      const openSpy = vi.spyOn(window, "open").mockImplementation(() => {
        return blocked ? null : (tab as unknown as Window);
      });
      return { openSpy, tab };
    }

    it("shows Sign in for a stopped, unauthorized server returned by the status endpoint", async () => {
      configureLinear(false);
      oauthStatuses = [oauthStatus({ runtime: "stopped", authorized: false })];
      await open();

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
    });

    it("shows Sign in for a server that needs authorization without an OAuth config", async () => {
      configureLinear(false);
      await open();

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(screen.getByText("Sign in required")).toBeInTheDocument();
    });

    it("shows the OAuth row for a server with an OAuth config before the status answers", async () => {
      configureLinear();
      oauthStatuses = [];
      await open();

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(screen.getByText("OAuth")).toBeInTheDocument();
    });

    it("shows no Sign in for a connected public server without OAuth", async () => {
      configureLinear(false);
      oauthStatuses = [oauthStatus({ runtime: "running", authorized: false })];
      await open();
      await waitFor(() => {
        expect(oauthRequests).toContain(`GET /api/agents/${agent}/mcp/oauth/status`);
      });

      expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Sign out" })).toBeNull();
      expect(screen.queryByText("Connected")).toBeNull();
    });

    it("opens the provider URL without an opener when authorization is needed", async () => {
      const { openSpy, tab } = stubPopup();
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(screen.getByText("Sign in required")).toBeInTheDocument();
      expect(oauthRequests).toContain(`GET /api/agents/${agent}/mcp/oauth/status`);

      await press("Sign in");

      await waitFor(() => {
        expect(tab.location.replace).toHaveBeenCalledWith(OAUTH_PROVIDER_URL);
      });
      expect(openSpy).toHaveBeenCalledWith("about:blank", "_blank");
      expect(tab.opener).toBeNull();
      expect(oauthRequests).toContain(`POST /api/agents/${agent}/mcp/oauth/linear/authorize`);
    });

    it("never sends the sign-in tab to an address that isn't a web address", async () => {
      oauthProviderUrl = "javascript:alert(document.cookie)//";
      const { tab } = stubPopup();
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });

      await press("Sign in");

      await waitFor(() => {
        expect(screen.getByRole("alert")).toHaveTextContent(
          "Couldn't start signing in to linear. Its sign-in address isn't a web address, so Residuum didn't open it.",
        );
      });
      expect(tab.location.replace).not.toHaveBeenCalled();
      expect(tab.close).toHaveBeenCalled();
      expect(oauthRequests).toContain(`POST /api/agents/${agent}/mcp/oauth/linear/cancel`);
    });

    it("keeps Sign in for a running server whose OAuth credentials were rejected", async () => {
      configureLinear(false);
      oauthStatuses = [
        oauthStatus({ runtime: "running", authorized: false, connected_with_oauth: true }),
      ];
      await open();

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(screen.getByText("Sign in required")).toBeInTheDocument();
    });

    it("keeps Sign in for a server without an OAuth config whose connection failed", async () => {
      configureLinear(false);
      oauthStatuses = [oauthStatus({ runtime: "failed", error: "token refresh failed" })];
      await open();

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(screen.getByText("Connection failed")).toBeInTheDocument();
      expect(screen.getByText("token refresh failed")).toBeInTheDocument();
    });

    it("reads the sign-in status again when a save makes a server eligible", async () => {
      server.files.mcp = JSON.stringify({
        mcpServers: {
          linear: {
            type: "http",
            url: "https://linear.example/mcp",
            headers: { Authorization: "Bearer token" },
          },
        },
      });
      await open();
      expect(oauthRequests).not.toContain(`GET /api/agents/${agent}/mcp/oauth/status`);
      expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();

      await press("Edit linear");
      await type(screen.getByLabelText("Headers"), "");
      await press("Save changes");

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(oauthRequests).toContain(`GET /api/agents/${agent}/mcp/oauth/status`);
    });

    it("keeps a sign-in problem on screen after the status is read again", async () => {
      oauthProviderUrl = "javascript:alert(1)";
      stubPopup();
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      await press("Sign in");
      await waitFor(() => {
        expect(screen.getByRole("alert")).toHaveTextContent("isn't a web address");
      });
      const reads = oauthRequests.length;

      window.dispatchEvent(new Event("focus"));
      await waitFor(() => {
        expect(oauthRequests.length).toBeGreaterThan(reads);
      });
      await settle();

      expect(screen.getByRole("alert")).toHaveTextContent("isn't a web address");
    });

    it("accepts several scopes typed one per line", async () => {
      await open();
      await press("Edit linear");
      const scopes = screen.getByLabelText("Scopes");

      await type(scopes, "mcp:read\n");
      expect(scopes).toHaveValue("mcp:read\n");
      await type(scopes, "mcp:read\nmcp:write");
      await press("Save changes");

      await waitFor(() => {
        expect(mcpPatches()).toEqual([
          { mcpServers: { linear: { oauth: { scopes: ["mcp:read", "mcp:write"] } } } },
        ]);
      });
    });

    it("explains how to recover from a blocked popup without requesting authorization", async () => {
      const { openSpy } = stubPopup(true);
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });

      await press("Sign in");

      expect(screen.getByRole("alert")).toHaveTextContent(
        "Your browser blocked the sign-in tab. Allow pop-ups for this page, then try again.",
      );
      expect(openSpy).toHaveBeenCalledOnce();
      expect(oauthRequests).not.toContain(`POST /api/agents/${agent}/mcp/oauth/linear/authorize`);
    });

    it("cancels a pending sign-in", async () => {
      oauthStatuses = [oauthStatus({ pending: true })];
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Cancel sign-in" })).toBeInTheDocument();
      });
      expect(screen.getByText("Signing in…")).toBeInTheDocument();

      await press("Cancel sign-in");

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      expect(oauthRequests).toContain(`POST /api/agents/${agent}/mcp/oauth/linear/cancel`);
    });

    it("signs out an authorized server and leaves Sign in available", async () => {
      configureLinear(false);
      oauthStatuses = [oauthStatus({ runtime: "running", authorized: true })];
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign out" })).toBeInTheDocument();
      });
      expect(screen.getByText("Signed in · Connected")).toBeInTheDocument();

      await press("Sign out");

      await waitFor(() => {
        expect(screen.getByRole("status")).toHaveTextContent(
          "Signed out of linear. Its local OAuth credentials were removed.",
        );
      });
      expect(oauthRequests).toContain(`POST /api/agents/${agent}/mcp/oauth/linear/disconnect`);
      expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
    });

    it("serializes no oauth key when the last OAuth field is cleared", async () => {
      await open();
      await press("Edit linear");
      expect(screen.getByLabelText("Client ID")).toHaveValue("client-id");

      await type(screen.getByLabelText("Client ID"), "");
      await press("Save changes");

      await waitFor(() => {
        expect(mcpPatches()).toEqual([{ mcpServers: { linear: { oauth: null } } }]);
      });
      expect(JSON.parse(server.files.mcp)).toEqual({
        mcpServers: {
          linear: { type: "http", url: "https://linear.example/mcp" },
        },
      });
    });

    it("keeps the OAuth values and shows a conflict error while an Authorization header is set", async () => {
      await open();
      await press("Edit linear");
      expect(screen.getByRole("group", { name: "OAuth (optional)" })).toBeInTheDocument();

      await type(screen.getByLabelText("Headers"), "Authorization=Bearer token");

      expect(screen.getByRole("group", { name: "OAuth (optional)" })).toBeInTheDocument();
      expect(screen.getByLabelText("Client ID")).toHaveValue("client-id");
      expect(
        screen.getByText(
          "OAuth and a static Authorization header cannot be used together. Remove one of them.",
        ),
      ).toBeInTheDocument();

      await type(screen.getByLabelText("Headers"), "");

      expect(
        screen.queryByText(
          "OAuth and a static Authorization header cannot be used together. Remove one of them.",
        ),
      ).toBeNull();
      expect(screen.getByRole("group", { name: "OAuth (optional)" })).toBeInTheDocument();
      expect(screen.getByLabelText("Client ID")).toHaveValue("client-id");
    });

    it("hides the OAuth fieldset for a server with an Authorization header and no OAuth config", async () => {
      configureLinear(false);
      await open();
      await press("Edit linear");

      await type(screen.getByLabelText("Headers"), "Authorization=Bearer token");

      expect(screen.queryByRole("group", { name: "OAuth (optional)" })).toBeNull();
      expect(screen.queryByLabelText("Client ID")).toBeNull();
      expect(
        screen.getByText("OAuth is off while an Authorization header is set."),
      ).toBeInTheDocument();
    });

    it("refuses to add a server that has both OAuth and an Authorization header", async () => {
      await open();
      await press("Add a server");
      await type(screen.getByLabelText("Name"), "search");
      await fireEvent.click(screen.getByRole("radio", { name: "Web address" }));
      await settle();
      await type(screen.getByLabelText("Address"), "https://search.example/mcp");
      await type(screen.getByLabelText("Client ID"), "client-id");
      await type(screen.getByLabelText("Headers"), "Authorization=Bearer token");
      await fireEvent.submit(screen.getByRole("form", { name: "Add a tool server" }));
      await settle();

      expect(serverNames()).toEqual(["linear"]);
      expect(
        screen.getByText(
          "OAuth and a static Authorization header cannot be used together. Remove one of them.",
        ),
      ).toBeInTheDocument();
      expect(screen.getByLabelText("Client ID")).toHaveValue("client-id");
    });

    it("disables sign-in while Tool Servers changes are unsaved", async () => {
      const { openSpy } = stubPopup(true);
      await open();
      await waitFor(() => {
        expect(screen.getByRole("button", { name: "Sign in" })).toBeInTheDocument();
      });
      await press("Edit linear");
      await type(screen.getByLabelText("Address"), "https://changed.example/mcp");

      const signIn = screen.getByRole("button", { name: "Sign in" });
      expect(signIn).toBeDisabled();
      expect(
        screen.getByText("Save or discard your changes before managing sign-in."),
      ).toBeInTheDocument();
      await fireEvent.click(signIn);
      await settle();
      expect(openSpy).not.toHaveBeenCalled();
      expect(oauthRequests).not.toContain(`POST /api/agents/${agent}/mcp/oauth/linear/authorize`);
    });
  });
});
