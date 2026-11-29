import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as ApiModule from "../src/lib/api";
import type { RepoKind } from "../src/lib/generated/protocol";
import type { WorkspaceScope } from "../src/lib/hub-types";
import * as api from "../src/lib/api";
import { agentWsUrl, hubWsUrl } from "../src/lib/paths";
import { apiRoutes } from "./api-routes";
import { MAX_UPLOAD_BYTES } from "./mail";
import { matchRoute, type Route } from "./routes";
import { isRefusal, scopeRequest } from "./scope";
import { HUB_SOCKET_PATH, agentSocketPath } from "./sockets";
import { createStubHub } from "./test-support";

/**
 * Every request the API client can make has to land on a route the mock
 * serves. The test calls each exported client function with sample arguments
 * against a `fetch` that records what it is asked for, and looks up each
 * recorded method and path the way the mock's own handler would: scoped to an
 * agent, the hub or the team, then matched against `apiRoutes`.
 */

type Api = typeof ApiModule;

/** The agent every agent-scoped sample addresses, and the one the stub hub runs. */
const AGENT = "atlas";

/** A sample call: calls one client function with arguments it could really receive. */
type Sample = (client: Api) => Promise<unknown>;

/** The client's exports that only work on values the caller has, and make no requests. */
const MAKES_NO_REQUESTS = [
  "validationFromApiError",
  "workspaceConflictFromApiError",
  "parseWorkspaceCheckpoints",
  "cacheKeyStatus",
  "cacheKeyConfigRaw",
  "cacheKeyProvidersRaw",
  "cacheKeyMcpRaw",
  "teamsAppPackageUrl",
] as const;

type RequestFunction = Exclude<
  {
    [K in keyof Api]: Api[K] extends (...args: never[]) => unknown ? K : never;
  }[keyof Api],
  (typeof MAKES_NO_REQUESTS)[number]
>;

const SCOPES: readonly WorkspaceScope[] = ["agent", "team"];
const REPOS: readonly RepoKind[] = ["workspace", "agent_config", "team", "hub"];

/** The team scope is addressed without an agent; the agent scope needs one. */
function agentForScope(scope: WorkspaceScope): string | null {
  return scope === "team" ? null : AGENT;
}

/** The hub-level repositories are addressed without an agent; the agent-level ones need one. */
function agentForRepo(repo: RepoKind): string | null {
  return repo === "hub" || repo === "team" ? null : AGENT;
}

const SAMPLES: Record<RequestFunction, Sample[]> = {
  fetchStatus: [(a) => a.fetchStatus(AGENT)],
  fetchChatHistory: [(a) => a.fetchChatHistory(AGENT)],
  fetchUsageTotals: [(a) => a.fetchUsageTotals(AGENT)],
  fetchChatSegment: [(a) => a.fetchChatSegment(AGENT, "ep-003")],
  submitBugReport: [
    (a) =>
      a.submitBugReport({
        what_happened: "it broke",
        what_expected: "it works",
        what_doing: "clicking",
        severity: "broken",
      }),
  ],
  submitFeedback: [(a) => a.submitFeedback({ message: "hello", category: "idea" })],
  fetchTimezone: [(a) => a.fetchTimezone()],
  fetchProviderModels: [
    (a) => a.fetchProviderModels(AGENT, "openai", "key", "http://localhost"),
    // Onboarding lists models before any agent exists.
    (a) => a.fetchProviderModels(null, "openai"),
  ],
  fetchSystemOneModels: [(a) => a.fetchSystemOneModels({ provider: "ollama" })],
  testSystemOne: [(a) => a.testSystemOne({ provider: "ollama", model: "nimble" })],
  fetchMcpCatalog: [(a) => a.fetchMcpCatalog()],
  storeSecret: [(a) => a.storeSecret("name", "value")],
  completeSetup: [
    (a) =>
      a.completeSetup({
        hubConfig: "",
        agentName: "first",
        userName: "Bear",
        config: "",
        providers: "",
        mcpJson: "{}",
      }),
  ],
  fetchConfigRaw: [(a) => a.fetchConfigRaw(AGENT)],
  putConfigRaw: [(a) => a.putConfigRaw(AGENT, "a = 1")],
  patchConfig: [(a) => a.patchConfig(AGENT, { a: 1 })],
  validateConfig: [(a) => a.validateConfig(AGENT, "a = 1")],
  fetchHubConfigRaw: [(a) => a.fetchHubConfigRaw()],
  putHubConfigRaw: [(a) => a.putHubConfigRaw("a = 1")],
  patchHubConfig: [(a) => a.patchHubConfig({ a: 1 })],
  validateHubConfig: [(a) => a.validateHubConfig("a = 1")],
  fetchProvidersRaw: [(a) => a.fetchProvidersRaw(AGENT)],
  putProvidersRaw: [(a) => a.putProvidersRaw(AGENT, "a = 1")],
  patchProviders: [(a) => a.patchProviders(AGENT, { a: 1 })],
  validateProviders: [(a) => a.validateProviders(AGENT, "a = 1")],
  fetchMcpRaw: [(a) => a.fetchMcpRaw(AGENT)],
  putMcpRaw: [(a) => a.putMcpRaw(AGENT, "{}")],
  patchMcp: [(a) => a.patchMcp(AGENT, { a: 1 })],
  validateMcp: [(a) => a.validateMcp(AGENT, "{}")],
  fetchSecretNames: [(a) => a.fetchSecretNames()],
  listSecrets: [(a) => a.listSecrets()],
  deleteSecret: [(a) => a.deleteSecret("name")],
  fetchAgentKeys: [(a) => a.fetchAgentKeys()],
  storeAgentKey: [(a) => a.storeAgentKey("name", "value", "what it is for")],
  deleteAgentKey: [(a) => a.deleteAgentKey("name")],
  fetchPushKey: [(a) => a.fetchPushKey()],
  fetchPushDevices: [(a) => a.fetchPushDevices()],
  registerPushDevice: [
    (a) =>
      a.registerPushDevice(
        { endpoint: "https://push.example/sub", keys: { p256dh: "key", auth: "secret" } },
        "Phone",
      ),
  ],
  updatePushDevice: [(a) => a.updatePushDevice("device-1", { preferences: { inbox_item: false } })],
  removePushDevice: [(a) => a.removePushDevice("device-1")],
  sendPushTest: [(a) => a.sendPushTest("device-1")],
  fetchA2aStatus: [(a) => a.fetchA2aStatus(AGENT)],
  fetchA2aCard: [(a) => a.fetchA2aCard(AGENT)],
  fetchA2aKeys: [(a) => a.fetchA2aKeys()],
  createA2aKey: [(a) => a.createA2aKey("laptop", "my laptop")],
  revokeA2aKey: [(a) => a.revokeA2aKey("laptop")],
  fetchA2aAgents: [(a) => a.fetchA2aAgents(AGENT)],
  fetchOutboundA2aTasks: [(a) => a.fetchOutboundA2aTasks(AGENT)],
  stopOutboundA2aTask: [(a) => a.stopOutboundA2aTask(AGENT, "task-1")],
  stopWatchingOutboundA2aTask: [(a) => a.stopWatchingOutboundA2aTask(AGENT, "task-1")],
  fetchA2aAgentsRaw: [(a) => a.fetchA2aAgentsRaw(AGENT)],
  putA2aAgentsRaw: [(a) => a.putA2aAgentsRaw(AGENT, '{"agents":{}}')],
  fetchSessions: [
    (a) =>
      a.fetchSessions(AGENT, {
        category: "spawned",
        before: "run-1",
        limit: 10,
        address: "spawned-1",
        artifact: "tip-splitter",
      }),
  ],
  fetchSessionTranscript: [(a) => a.fetchSessionTranscript(AGENT, "run-1")],
  messageSession: [(a) => a.messageSession(AGENT, "spawned-research-3f9a", "hello", "web-parity")],
  stopSession: [(a) => a.stopSession(AGENT, "spawned-research-3f9a")],
  startSession: [
    (a) => a.startSession(AGENT, { prompt: "plan the garden" }),
    (a) => a.startSession(AGENT, { prompt: "price the paint", model: "large", fork: true }),
  ],
  fetchScheduledPulses: [(a) => a.fetchScheduledPulses(AGENT)],
  setPulseEnabled: [(a) => a.setPulseEnabled(AGENT, "inbox_check", false)],
  stopPulseFire: [(a) => a.stopPulseFire(AGENT, "inbox_check", "fire-1")],
  fetchScheduledActions: [(a) => a.fetchScheduledActions(AGENT)],
  cancelScheduledAction: [(a) => a.cancelScheduledAction(AGENT, "act-1")],
  fetchWorkbenchArtifacts: [(a) => a.fetchWorkbenchArtifacts()],
  fetchWorkbenchInfo: [(a) => a.fetchWorkbenchInfo()],
  deleteWorkbenchArtifact: [(a) => a.deleteWorkbenchArtifact("tip-splitter")],
  fetchWorkspaceFiles: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.fetchWorkspaceFiles(agentForScope(scope), "notes", scope),
  ),
  fetchWorkspaceFile: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.fetchWorkspaceFile(agentForScope(scope), "a.md", scope),
  ),
  putWorkspaceFile: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.putWorkspaceFile(agentForScope(scope), "a.md", "text", "v1", scope),
  ),
  validateWorkspaceFile: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.validateWorkspaceFile(agentForScope(scope), "a.md", "text", scope),
  ),
  deleteWorkspaceFile: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.deleteWorkspaceFile(agentForScope(scope), "a.md", scope),
  ),
  moveWorkspaceFile: SCOPES.map(
    (scope): Sample =>
      (a) =>
        a.moveWorkspaceFile(agentForScope(scope), "a.md", "b.md", true, scope),
  ),
  fetchCheckpoints: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.fetchCheckpoints(agentForRepo(repo), {
          repo,
          path: "a.md",
          turnId: "turn-1",
          before: "abc",
          limit: 5,
        }),
  ),
  fetchCheckpointStats: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.fetchCheckpointStats(agentForRepo(repo), repo),
  ),
  fetchCheckpointDetail: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.fetchCheckpointDetail(agentForRepo(repo), "abc", repo),
  ),
  fetchCheckpointDiff: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.fetchCheckpointDiff(agentForRepo(repo), "abc", repo, "a.md"),
  ),
  fetchCheckpointFile: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.fetchCheckpointFile(agentForRepo(repo), "abc", repo, "a.md"),
  ),
  restoreCheckpoint: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.restoreCheckpoint(agentForRepo(repo), "abc", repo, "a.md"),
  ),
  undoCheckpoint: REPOS.map(
    (repo): Sample =>
      (a) =>
        a.undoCheckpoint(agentForRepo(repo), "abc", repo),
  ),
  fetchCloudStatus: [(a) => a.fetchCloudStatus()],
  startCloudSignIn: [(a) => a.startCloudSignIn("", "7700")],
  disconnectCloud: [(a) => a.disconnectCloud()],
  fetchUpdateStatus: [(a) => a.fetchUpdateStatus()],
  triggerUpdateCheck: [(a) => a.triggerUpdateCheck()],
  applyUpdate: [(a) => a.applyUpdate()],
  fetchAgents: [(a) => a.fetchAgents()],
  fetchHubStatus: [(a) => a.fetchHubStatus()],
  createAgent: [
    (a) =>
      a.createAgent({
        name: "newbie",
        description: "a new agent",
        models_from: "scout",
        providers_toml: null,
        a2a_visibility: "private",
      }),
  ],
  deleteAgent: [(a) => a.deleteAgent("scout")],
  fetchDeletedAgents: [(a) => a.fetchDeletedAgents()],
  restoreAgent: [(a) => a.restoreAgent("scout", "ckpt-1")],
  startAgent: [(a) => a.startAgent("drifter")],
  stopAgent: [(a) => a.stopAgent("scout")],
  restartAgent: [(a) => a.restartAgent("scout")],
  setAgentVisibility: [(a) => a.setAgentVisibility("scout", "public")],
  setAgentAutostart: [(a) => a.setAgentAutostart("scout", false)],
  fetchOverview: [(a) => a.fetchOverview()],
  fetchTeamEvents: [(a) => a.fetchTeamEvents(), (a) => a.fetchTeamEvents({ after: 3, limit: 20 })],
  fetchMailThreads: [
    (a) => a.fetchMailThreads({ folder: "inbox" }),
    (a) =>
      a.fetchMailThreads({ folder: "sent", agent: "scout", before: "1:scout/user/x", limit: 5 }),
  ],
  fetchMailThread: [(a) => a.fetchMailThread("scout/user/item-1")],
  sendMail: [
    (a) => a.sendMail({ to: ["scout", "atlas"], subject: "Hello", body: "Hi", attachments: [] }),
  ],
  replyToMailThread: [
    (a) => a.replyToMailThread("scout/user/item-1", { body: "Thanks", attachments: ["upload_1"] }),
  ],
  markMailThreadRead: [(a) => a.markMailThreadRead("scout/user/item-1")],
  archiveMailThread: [(a) => a.archiveMailThread("scout/user/item-1")],
  restoreMailThread: [(a) => a.restoreMailThread("scout/user/item-1")],
  uploadFile: [
    (a) => a.uploadFile(new Blob(["notes"], { type: "text/plain" }), "notes.txt"),
    (a) =>
      a.uploadFile(new Blob(["notes"], { type: "text/plain" }), "notes.txt", {
        signal: new AbortController().signal,
      }),
  ],
  fetchRooms: [(a) => a.fetchRooms()],
  fetchRoomCandidates: [(a) => a.fetchRoomCandidates()],
  fetchRoom: [
    (a) => a.fetchRoom("room_01jcv8k9m2p4q7"),
    (a) => a.fetchRoom("room_01jcv8k9m2p4q7", { limit: 50, before_seq: 10 }),
  ],
  createRoom: [
    (a) =>
      a.createRoom({
        name: "Architecture Sync",
        topic: "API review",
        seat_ids: ["agent:atlas"],
        routing_mode: "mentions_only",
        pinned: true,
      }),
  ],
  patchRoom: [
    (a) => a.patchRoom("room_01jcv8k9m2p4q7", { routing_mode: "auto" }),
    (a) => a.patchRoom("room_01jcv8k9m2p4q7", { pinned: false }),
  ],
  markRoomRead: [(a) => a.markRoomRead("room_01jcv8k9m2p4q7", 3)],
  postRoomMessage: [
    (a) => a.postRoomMessage("room_01jcv8k9m2p4q7", { content: "Hello", upload_ids: [] }),
  ],
  continueRoom: [(a) => a.continueRoom("room_01jcv8k9m2p4q7")],
  stopRoom: [(a) => a.stopRoom("room_01jcv8k9m2p4q7")],
  captureRoomNotes: [
    (a) => a.captureRoomNotes("room_01jcv8k9m2p4q7"),
    (a) => a.captureRoomNotes("room_01jcv8k9m2p4q7", { mode: "new" }),
  ],
  archiveRoom: [(a) => a.archiveRoom("room_01jcv8k9m2p4q7")],
  reopenRoom: [(a) => a.reopenRoom("room_01jcv8k9m2p4q7")],
  deleteRoom: [(a) => a.deleteRoom("room_01jcv8k9m2p4q7")],
  fetchTeamsSetupPrereqs: [(a) => a.fetchTeamsSetupPrereqs(AGENT)],
  fetchTeamsSetupJob: [(a) => a.fetchTeamsSetupJob(AGENT), (a) => a.fetchTeamsSetupJob(AGENT, 10)],
  startTeamsSetupJob: [
    (a) =>
      a.startTeamsSetupJob(AGENT, {
        form: {
          bot_name: "bot",
          short_description: "short",
          long_description: "long",
          developer_name: "dev",
          developer_url: "https://dev.example.com",
          privacy_url: null,
          terms_url: null,
          messaging_endpoint: "https://example.com/api/teams/messages",
          color_icon_png_base64: null,
          outline_icon_png_base64: null,
        },
        consent_install_cli: true,
        replace_existing: false,
      }),
  ],
  submitTeamsSetupRedirect: [
    (a) => a.submitTeamsSetupRedirect(AGENT, "http://localhost:4321/auth?code=123"),
  ],
  cancelTeamsSetupJob: [(a) => a.cancelTeamsSetupJob(AGENT)],
  retryTeamsSetupJob: [(a) => a.retryTeamsSetupJob(AGENT)],
  installTeamsApp: [(a) => a.installTeamsApp(AGENT)],
  fetchTeamsAppPackage: [(a) => a.fetchTeamsAppPackage(AGENT)],
  deleteTeamsSetupJob: [(a) => a.deleteTeamsSetupJob(AGENT)],
  cleanupTeamsSetup: [
    (a) => a.cleanupTeamsSetup(AGENT, { project_files: true, cli: false, sign_out: false }),
  ],
};

/**
 * What the workbench SDK (`assets/workbench/sdk.js`) calls on an artifact
 * page's own origin, which forwards `/api` to the same routes. The client
 * doesn't call these, so they are listed here.
 */
const ARTIFACT_CALLS: ReadonlyArray<readonly [string, string]> = [
  ["POST", `/api/agents/${AGENT}/agent-inbox`],
  ["POST", `/api/agents/${AGENT}/model/complete`],
  ["GET", `/api/agents/${AGENT}/sessions?artifact=tip-splitter`],
  ["POST", `/api/agents/${AGENT}/sessions`],
  ["POST", `/api/agents/${AGENT}/sessions/spawned-1/stop`],
  ["POST", `/api/agents/${AGENT}/sessions/spawned-1/messages`],
  ["GET", `/api/agents/${AGENT}/workspace/file?path=a.md`],
  ["GET", "/api/team/workspace/files?path=a"],
  ["GET", "/api/team/workspace/file?path=a.md"],
  ["PUT", "/api/team/workspace/file"],
  ["DELETE", "/api/team/workspace/file?path=a.md"],
  ["GET", "/api/team/workspace/raw?path=a.md"],
  ["PUT", "/api/team/workspace/raw?path=a.md"],
  ["POST", "/api/team/workspace/dir"],
  ["POST", "/api/team/workspace/move"],
  ["GET", "/api/team/workspace/tree?path=a"],
  ["POST", "/api/team/workspace/read"],
  ["GET", "/api/team/workbench/artifacts"],
  ["GET", "/api/hub/system/timezone"],
];

interface Request {
  method: string;
  url: string;
}

/** The problem with a request the mock would not serve, or `null` when it would. */
function problemWith(routes: readonly Route[], { method, url }: Request): string | null {
  const hub = createStubHub();
  hub.createAgent(AGENT);
  const { pathname, searchParams } = new URL(url, "http://mock.invalid");
  const scoped = scopeRequest(hub, pathname, searchParams);
  if (isRefusal(scoped)) return `refused ${String(scoped.status)}: ${scoped.body.error}`;
  return matchRoute(routes, method, scoped.path) === undefined
    ? `no route for ${method} ${scoped.path}`
    : null;
}

/** Call a sample against a fetch that records its requests, with a fresh client so nothing is cached. */
async function requestsOf(sample: Sample): Promise<Request[]> {
  const recorded: Request[] = [];
  vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" || input instanceof URL ? input.toString() : input.url;
    recorded.push({ method: (init?.method ?? "GET").toUpperCase(), url });
    return Promise.resolve(new Response("{}", { status: 200 }));
  });
  vi.resetModules();
  const client = await import("../src/lib/api");
  try {
    await sample(client);
  } catch {
    // The empty answers the stub gives may not be what the client does next, but the request it made is already recorded.
  }
  return recorded;
}

/** Every request the client can make that `routes` would not serve, with the function that makes it. */
async function unservedBy(routes: readonly Route[]): Promise<string[]> {
  const unserved: string[] = [];
  for (const [name, samples] of Object.entries(SAMPLES)) {
    for (const sample of samples) {
      for (const request of await requestsOf(sample)) {
        const problem = problemWith(routes, request);
        if (problem !== null)
          unserved.push(`${name}: ${request.method} ${request.url} (${problem})`);
      }
    }
  }
  return unserved;
}

describe("route parity between the API client and the mock", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("has a sample call for every function the client exports", () => {
    const exported = Object.entries(api)
      .filter(([name, value]) => typeof value === "function" && name !== "ApiError")
      .map(([name]) => name)
      .sort();
    expect(exported).toEqual([...Object.keys(SAMPLES), ...MAKES_NO_REQUESTS].sort());
  });

  it("makes every sample call reach fetch", async () => {
    for (const [name, samples] of Object.entries(SAMPLES)) {
      for (const sample of samples) {
        expect(await requestsOf(sample), name).not.toHaveLength(0);
      }
    }
  });

  it("serves every request the client makes", async () => {
    expect(await unservedBy(apiRoutes)).toEqual([]);
  });

  it("fails when a route the client needs is removed from the mock", async () => {
    const withoutPulses = apiRoutes.filter((route) => route.pattern !== "/api/scheduled/pulses");
    expect(withoutPulses).toHaveLength(apiRoutes.length - 1);
    const unserved = await unservedBy(withoutPulses);
    expect(unserved).toEqual([
      `fetchScheduledPulses: GET /api/agents/${AGENT}/scheduled/pulses (no route for GET /api/scheduled/pulses)`,
    ]);
  });

  it("refuses an upload at the size the client refuses before sending", () => {
    expect(MAX_UPLOAD_BYTES).toBe(api.MAX_UPLOAD_BYTES);
  });

  it("serves every route the workbench SDK calls", () => {
    const unserved = ARTIFACT_CALLS.flatMap(([method, path]) => {
      const problem = problemWith(apiRoutes, { method, url: path });
      return problem === null ? [] : [`${method} ${path} (${problem})`];
    });
    expect(unserved).toEqual([]);
  });

  describe("sockets", () => {
    beforeEach(() => {
      vi.stubGlobal("location", { protocol: "http:", host: "localhost:5173" });
    });

    it("opens the hub and agent sockets where the mock accepts them", () => {
      expect(new URL(hubWsUrl()).pathname).toBe(HUB_SOCKET_PATH);
      expect(new URL(agentWsUrl(AGENT)).pathname).toBe(agentSocketPath(AGENT));
    });
  });
});
