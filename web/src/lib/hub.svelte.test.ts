import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeWebSocket } from "../test/fake-websocket";
import { HubStore } from "./hub.svelte";
import { notifications } from "./notifications.svelte";
import { toast } from "./toast.svelte";
import { activityFrame, snapshot } from "../test/hub-frames";
import type { AgentActivity, AgentSummary, DeletedAgent } from "./hub-types";
import { waitFor } from "../test/wait";

function agent(name: string, overrides: Partial<AgentSummary> = {}): AgentSummary {
  return {
    name,
    display_name: name,
    state: "running",
    last_error: null,
    autostart: true,
    role: null,
    a2a_visibility: "private",
    teams_configured: false,
    ...overrides,
  };
}

const IDLE: AgentActivity = { busy: false, busy_since: null, unread: 0 };

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

beforeEach(() => {
  FakeWebSocket.install();
  vi.stubGlobal("location", { protocol: "http:", host: "localhost:7700" });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  notifications.history = [];
  for (const id of [...toast.toasts.keys()]) toast.dismiss(id);
});

const newAgent = {
  name: "atlas",
  description: null,
  models_from: "scout",
  providers_toml: null,
  a2a_visibility: null,
};

describe("HubStore frames", () => {
  it("replaces the agent list from a snapshot, sorted by name", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout"), agent("atlas")]));
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas", "scout"]);
    expect(hub.loaded).toBe(true);
  });

  it("raises one error notice when an agent moves into failed, and none for a snapshot", () => {
    const hub = new HubStore();
    const failed = agent("atlas", {
      state: "failed",
      last_error: {
        message: "bad providers.toml",
        kind: "config",
        reason: "config error: bad providers.toml",
        at: "2026-01-01T00:00:00Z",
      },
    });
    hub.handleFrame(snapshot([failed]));
    expect(hub.notices).toEqual([]);

    hub.handleFrame({ type: "agent_state", agent: agent("atlas", { state: "stopped" }) });
    hub.handleFrame({ type: "agent_state", agent: failed });
    hub.handleFrame({ type: "agent_state", agent: failed });
    expect(hub.notices.map((n) => [n.level, n.message, n.agent])).toEqual([
      ["error", "atlas failed: bad providers.toml", "atlas"],
    ]);
  });

  it("drops the activity of agents a later snapshot no longer lists", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("atlas"), agent("scout")]));
    hub.handleFrame(activityFrame("atlas", true, 2));
    hub.handleFrame(snapshot([agent("scout")]));
    expect(hub.activityOf("atlas")).toEqual(IDLE);
  });

  it("takes every agent's activity, busy_since included, from a snapshot", () => {
    const hub = new HubStore();
    const since = "2026-09-30T12:00:00Z";
    hub.handleFrame(
      snapshot([agent("atlas"), agent("scout")], {
        activity: {
          atlas: { busy: true, busy_since: since, unread: 0 },
          scout: { busy: false, busy_since: null, unread: 4 },
        },
      }),
    );
    expect(hub.activityOf("atlas")).toEqual({ busy: true, busy_since: since, unread: 0 });
    expect(hub.activityOf("scout")).toEqual({ busy: false, busy_since: null, unread: 4 });

    hub.handleFrame(snapshot([agent("atlas"), agent("scout")]));
    expect(hub.activityOf("atlas")).toEqual(IDLE);
  });

  it("keeps when a turn began from an activity frame", () => {
    const hub = new HubStore();
    hub.handleFrame(activityFrame("scout", true, 0, "2026-09-30T12:00:00Z"));
    expect(hub.activityOf("scout")).toEqual({
      busy: true,
      busy_since: "2026-09-30T12:00:00Z",
      unread: 0,
    });
    hub.handleFrame(activityFrame("scout", false, 0));
    expect(hub.activityOf("scout")).toEqual(IDLE);
  });

  it("passes the boot, stopping and config reload frames to listeners without changing the agent list", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));
    const seen: string[] = [];
    hub.onFrame((frame) => seen.push(frame.type));

    hub.handleFrame({ type: "hub_boot", boot_id: "boot-1" });
    hub.handleFrame({ type: "agent_stopping", name: "scout" });
    hub.handleFrame({ type: "hub_config_reloaded", ok: true, changed: false, message: null });

    expect(seen).toEqual(["hub_boot", "agent_stopping", "hub_config_reloaded"]);
    expect(hub.agents.map((a) => [a.name, a.state])).toEqual([["scout", "running"]]);
    expect(hub.notices).toEqual([]);
  });

  it("keeps an agent in the stopping set from its stop starting until its state changes", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout"), agent("atlas")], { stopping: ["atlas"] }));
    expect(hub.isStopping("atlas")).toBe(true);

    hub.handleFrame({ type: "agent_stopping", name: "scout" });
    hub.handleFrame({ type: "agent_stopping", name: "scout" });
    expect(hub.stopping).toEqual(["atlas", "scout"]);

    hub.handleFrame({ type: "agent_state", agent: agent("scout", { state: "stopped" }) });
    expect(hub.stopping).toEqual(["atlas"]);
  });

  it("reads an agent as running only while it is up and not stopping", () => {
    const hub = new HubStore();
    hub.handleFrame(
      snapshot([agent("scout"), agent("atlas"), agent("idle", { state: "stopped" })], {
        stopping: ["atlas"],
      }),
    );

    expect(hub.isRunning("scout")).toBe(true);
    expect(hub.isRunning("atlas")).toBe(false);
    expect(hub.isRunning("idle")).toBe(false);
    expect(hub.isRunning("nobody")).toBe(false);
  });

  it("passes a team event to listeners and never raises a notice or toast for it", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));
    const seen: string[] = [];
    hub.onFrame((frame) => seen.push(frame.type));

    hub.handleFrame({
      type: "team_event",
      boot_id: "boot-1",
      event: {
        id: 1,
        at: "2026-09-30T12:00:00Z",
        agent: "scout",
        kind: "agent_failed",
        level: "error",
        summary: "scout couldn't start: the model is unavailable",
        target: { kind: "agent_place", agent: "scout", place: "chat" },
      },
    });

    expect(seen).toEqual(["team_event"]);
    expect(hub.notices).toEqual([]);
    expect(toast.toasts.size).toBe(0);
    expect(notifications.history).toEqual([]);
  });

  it("passes an agent's overview to listeners and never raises a notice for it", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));
    const seen: string[] = [];
    hub.onFrame((frame) => seen.push(frame.type));

    hub.handleFrame({
      type: "agent_overview",
      overview: {
        name: "scout",
        last_message: null,
        live_sessions: [],
        upcoming: [],
        inbox_unread: 2,
        outbound_problems: [],
      },
    });

    expect(seen).toEqual(["agent_overview"]);
    expect(hub.notices).toEqual([]);
    expect(toast.toasts.size).toBe(0);
    expect(notifications.history).toEqual([]);
  });

  it("updates an agent's state in place", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("atlas"), agent("scout")]));
    hub.handleFrame({
      type: "agent_state",
      agent: agent("scout", {
        state: "failed",
        last_error: {
          message: "bad config",
          kind: "config",
          reason: "config error: bad config",
          at: "2026-09-29T12:00:00Z",
        },
      }),
    });
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas", "scout"]);
    expect(hub.agent("scout")?.state).toBe("failed");
    expect(hub.agent("scout")?.last_error?.message).toBe("bad config");
  });

  it("adds a created agent and removes a deleted one with its activity", () => {
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));
    hub.handleFrame({ type: "agent_created", agent: agent("atlas"), by: "agent:scout" });
    hub.handleFrame(activityFrame("atlas", true, 1));
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas", "scout"]);

    hub.handleFrame({ type: "agent_deleted", name: "atlas", by: "user" });
    expect(hub.agents.map((a) => a.name)).toEqual(["scout"]);
    expect(hub.activityOf("atlas")).toEqual(IDLE);
  });

  it("tracks busy and unread per agent", () => {
    const hub = new HubStore();
    hub.handleFrame(activityFrame("scout", true, 0));
    hub.handleFrame(activityFrame("atlas", false, 3));
    hub.handleFrame(activityFrame("scout", false, 1));
    expect(hub.activityOf("scout")).toEqual({ busy: false, busy_since: null, unread: 1 });
    expect(hub.activityOf("atlas")).toEqual({ busy: false, busy_since: null, unread: 3 });
    expect(hub.activityOf("nobody")).toEqual(IDLE);
  });

  it("keeps notices and shows each as a toast, naming the agent it concerns", () => {
    const hub = new HubStore();
    hub.handleFrame({ type: "notice", level: "warn", message: "the wiki is text-only" });
    hub.handleFrame({ type: "notice", level: "error", message: "it failed", agent: "scout" });

    expect(hub.notices.map((n) => [n.level, n.message, n.agent])).toEqual([
      ["error", "it failed", "scout"],
      ["warn", "the wiki is text-only", undefined],
    ]);
    expect(notifications.history.map((n) => [n.kind, n.message])).toEqual([
      ["error", "scout: it failed"],
      ["notice", "the wiki is text-only"],
    ]);
    expect([...toast.toasts.values()].map((t) => t.kind)).toEqual(["info", "error"]);
  });

  it("words a notice of a known kind itself, keeping the hub's words behind the detail", () => {
    const hub = new HubStore();
    const hubWords =
      "gateway rebind failed (0.0.0.0:7701): address in use — keeping the current server";
    hub.handleFrame({
      type: "notice",
      level: "warn",
      message: hubWords,
      kind: "gateway_rebind_failed",
    });

    expect(notifications.history.map((n) => [n.kind, n.message, n.details])).toEqual([
      [
        "notice",
        "Residuum couldn't move to the new address in its settings and is still reachable at the old one.",
        hubWords,
      ],
    ]);
    expect(hub.notices[0]?.details).toBe(hubWords);
  });

  it("reports a reload of the settings for all agents from its frame, in plain words", () => {
    const hub = new HubStore();
    hub.handleFrame({
      type: "hub_config_reloaded",
      ok: true,
      changed: true,
      message: "hub configuration reloaded: timezone",
    });
    hub.handleFrame({
      type: "hub_config_reloaded",
      ok: false,
      changed: false,
      message: "hub config reload failed (keeping current hub config): bad toml",
    });

    expect(notifications.history.map((n) => [n.kind, n.message, n.details]).reverse()).toEqual([
      ["notice", "Settings for all agents reloaded.", "hub configuration reloaded: timezone"],
      [
        "error",
        "Residuum couldn't apply the new settings for all agents and is still using the old ones.",
        "hub config reload failed (keeping current hub config): bad toml",
      ],
    ]);
    expect(hub.notices.map((n) => n.level)).toEqual(["error", "info"]);
  });

  it("does not repeat the agent's name when the notice already starts with it", () => {
    const hub = new HubStore();
    hub.handleFrame({
      type: "notice",
      level: "error",
      message: "scout failed: no key",
      agent: "scout",
    });
    expect(notifications.history.map((n) => n.message)).toEqual(["scout failed: no key"]);
  });

  it("toasts a created agent naming who created it", () => {
    const hub = new HubStore();
    hub.handleFrame({ type: "agent_created", agent: agent("atlas"), by: "user" });
    hub.handleFrame({ type: "agent_created", agent: agent("nova"), by: "agent:scout" });
    hub.handleFrame({ type: "agent_deleted", name: "atlas", by: "agent:nova" });
    hub.handleFrame({ type: "agent_deleted", name: "nova", by: "user" });

    expect(hub.agents).toHaveLength(0);
    expect(hub.notices.map((n) => n.message).reverse()).toEqual([
      "You created atlas.",
      "scout created nova.",
      "nova deleted atlas.",
      "You deleted nova.",
    ]);
    expect([...toast.toasts.values()]).toHaveLength(4);
  });

  it("caps the notices it keeps", () => {
    const hub = new HubStore();
    for (let i = 0; i < 60; i++) {
      hub.handleFrame({ type: "notice", level: "info", message: `n${i}` });
    }
    expect(hub.notices).toHaveLength(50);
    expect(hub.notices[0]?.message).toBe("n59");
  });

  it("tells frame observers after the store has handled the frame", () => {
    const hub = new HubStore();
    let listedWhenSeen: string[] = [];
    hub.onFrame(() => {
      listedWhenSeen = hub.agents.map((a) => a.name);
    });
    hub.handleFrame({ type: "agent_created", agent: agent("atlas"), by: "user" });
    expect(listedWhenSeen).toEqual(["atlas"]);
  });

  it("handles frames arriving over the socket", () => {
    const hub = new HubStore();
    hub.connect();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    FakeWebSocket.last.simulateOpen();
    FakeWebSocket.last.simulateMessage(snapshot([agent("scout")]));
    expect(hub.agents.map((a) => a.name)).toEqual(["scout"]);
    hub.disconnect();
  });
});

describe("HubStore connection", () => {
  it("connects to the hub socket", () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    expect(FakeWebSocket.last.url).toBe("ws://localhost:7700/api/hub/ws");
    hub.disconnect();
  });

  it("sends no pings: the hub socket takes only watch_team", () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    FakeWebSocket.last.simulateOpen();
    vi.advanceTimersByTime(120_000);
    expect(FakeWebSocket.last.sent).toEqual([]);
    hub.disconnect();
  });

  it("reconnects with a growing delay and resets it once connected", () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    expect(FakeWebSocket.sockets).toHaveLength(1);

    FakeWebSocket.last.simulateClose();
    vi.advanceTimersByTime(999);
    expect(FakeWebSocket.sockets).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.sockets).toHaveLength(2);

    FakeWebSocket.last.simulateClose();
    vi.advanceTimersByTime(1499);
    expect(FakeWebSocket.sockets).toHaveLength(2);
    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.sockets).toHaveLength(3);

    FakeWebSocket.last.simulateOpen();
    FakeWebSocket.last.simulateClose();
    vi.advanceTimersByTime(1000);
    expect(FakeWebSocket.sockets).toHaveLength(4);
    hub.disconnect();
  });

  it("stops reconnecting once disconnected", () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    FakeWebSocket.last.simulateClose();
    hub.disconnect();
    vi.advanceTimersByTime(60_000);
    expect(FakeWebSocket.sockets).toHaveLength(1);
  });

  it("keeps the agent list across a reconnect and replaces it from the new snapshot", () => {
    vi.useFakeTimers();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    FakeWebSocket.last.simulateOpen();
    FakeWebSocket.last.simulateMessage(snapshot([agent("scout")]));
    FakeWebSocket.last.simulateClose();
    expect(hub.agents.map((a) => a.name)).toEqual(["scout"]);

    vi.advanceTimersByTime(1000);
    FakeWebSocket.last.simulateOpen();
    FakeWebSocket.last.simulateMessage(snapshot([agent("atlas"), agent("scout")]));
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas", "scout"]);
    hub.disconnect();
  });
});

describe("HubStore team watching", () => {
  /** A hub whose socket is open. */
  function openHub(): HubStore {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ agents: [] }))),
    );
    const hub = new HubStore();
    hub.connect();
    FakeWebSocket.last.simulateOpen();
    return hub;
  }

  const nothing = { changed: () => {} };

  it("sends the union of its owners' prefixes on the hub socket, and only when it changes", () => {
    const hub = openHub();
    const wiki = hub.teamWatches.register(nothing);
    const chart = hub.teamWatches.register(nothing);

    wiki.set(["team/wiki"]);
    chart.set(["team/workbench/chart", "team/wiki"]);
    chart.set(["team/wiki", "team/workbench/chart"]);
    wiki.release();
    expect(FakeWebSocket.last.sentFrames()).toEqual([
      { type: "watch_team", prefixes: ["team/wiki"] },
      { type: "watch_team", prefixes: ["team/wiki", "team/workbench/chart"] },
    ]);
    chart.release();
    expect(FakeWebSocket.last.sentFrames().at(-1)).toEqual({ type: "watch_team", prefixes: [] });
    hub.disconnect();
  });

  it("spells prefixes as the hub's change feed does: team or team/...", () => {
    const hub = openHub();
    hub.teamWatches.register(nothing).set(["team", "team//workbench/./chart/"]);
    expect(FakeWebSocket.last.sentFrames()).toEqual([
      { type: "watch_team", prefixes: ["team", "team/workbench/chart"] },
    ]);
    hub.disconnect();
  });

  it.each(["wiki", "workbench/chart", "teams/wiki", "team/../secrets", "/team/wiki", ""])(
    "refuses the prefix %j, which is not under team/, and keeps the current watch",
    (prefix) => {
      const hub = openHub();
      const owner = hub.teamWatches.register(nothing);
      owner.set(["team/wiki"]);

      expect(() => {
        owner.set(["team/notes", prefix]);
      }).toThrow(TypeError);
      expect(FakeWebSocket.last.sentFrames()).toEqual([
        { type: "watch_team", prefixes: ["team/wiki"] },
      ]);
      hub.disconnect();
    },
  );

  it("sends the union again on a new connection, which starts watching nothing", () => {
    vi.useFakeTimers();
    const hub = openHub();
    hub.teamWatches.register(nothing).set(["team/wiki"]);
    hub.teamWatches.register(nothing).set(["team/notes"]);

    FakeWebSocket.last.simulateClose();
    vi.advanceTimersByTime(1000);
    FakeWebSocket.last.simulateOpen();
    expect(FakeWebSocket.last.sentFrames()).toEqual([
      { type: "watch_team", prefixes: ["team/notes", "team/wiki"] },
    ]);
    hub.disconnect();
  });

  it("sends nothing on a new connection when it watches nothing", () => {
    vi.useFakeTimers();
    const hub = openHub();
    FakeWebSocket.last.simulateClose();
    vi.advanceTimersByTime(1000);
    FakeWebSocket.last.simulateOpen();
    expect(FakeWebSocket.last.sent).toEqual([]);
    hub.disconnect();
  });

  it("holds a watch registered before the socket opens until it does", () => {
    const hub = new HubStore();
    hub.teamWatches.register(nothing).set(["team/wiki"]);
    hub.connect();
    expect(FakeWebSocket.last.sent).toEqual([]);
    FakeWebSocket.last.simulateOpen();
    expect(FakeWebSocket.last.sentFrames()).toEqual([
      { type: "watch_team", prefixes: ["team/wiki"] },
    ]);
    hub.disconnect();
  });

  it("hands each owner the team changes under its prefixes, and every owner a resync", () => {
    const hub = openHub();
    const wiki: string[][] = [];
    const chart: string[][] = [];
    const resyncs: string[] = [];
    hub.teamWatches
      .register({
        changed: (changes) => wiki.push(changes.map((c) => c.path)),
        resync: (reason) => resyncs.push(`wiki:${reason}`),
      })
      .set(["team/wiki"]);
    hub.teamWatches
      .register({
        changed: (changes) => chart.push(changes.map((c) => c.path)),
        resync: (reason) => resyncs.push(`chart:${reason}`),
      })
      .set(["team/workbench/chart"]);

    hub.handleFrame({
      type: "workspace_changed",
      changes: [
        { path: "team/wiki/a.md", kind: "modified" },
        { path: "team/workbench/chart/index.html", kind: "created" },
        { path: "team/wikipedia/b.md", kind: "modified" },
      ],
    });
    hub.handleFrame({ type: "workspace_resync", reason: "overflow" });

    expect(wiki).toEqual([["team/wiki/a.md"]]);
    expect(chart).toEqual([["team/workbench/chart/index.html"]]);
    expect(resyncs).toEqual(["wiki:overflow", "chart:overflow"]);
    hub.disconnect();
  });
});

describe("HubStore list fetch", () => {
  it("loads the list over HTTP, with its activity and stopping set", async () => {
    const busy = { busy: true, busy_since: "2026-03-14T12:00:00Z", unread: 2 };
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve(
          jsonResponse({
            agents: [agent("scout"), agent("atlas")],
            activity: { scout: busy },
            stopping: ["atlas"],
          }),
        ),
      ),
    );
    const hub = new HubStore();
    await hub.refresh();
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas", "scout"]);
    expect(hub.activityOf("scout")).toEqual(busy);
    expect(hub.isStopping("atlas")).toBe(true);
    expect(hub.loaded).toBe(true);
  });

  it("ignores a fetch that lands after the socket's snapshot, unless forced", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve(jsonResponse({ agents: [agent("stale")], activity: {}, stopping: [] })),
      ),
    );
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    await hub.refresh();
    expect(hub.agents.map((a) => a.name)).toEqual(["scout"]);

    await hub.refresh(true);
    expect(hub.agents.map((a) => a.name)).toEqual(["stale"]);
  });
});

describe("HubStore lifecycle actions", () => {
  it("folds the returned summary into the list", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse(agent("scout", { state: "stopped" })))),
    );
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    expect(await hub.stopAgent("scout")).toBe(true);
    expect(hub.agent("scout")?.state).toBe("stopped");
  });

  it("adds a created agent and returns it", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse(agent("atlas"), 201))),
    );
    const hub = new HubStore();
    const created = await hub.createAgent(newAgent);
    expect(created?.name).toBe("atlas");
    expect(hub.agents.map((a) => a.name)).toEqual(["atlas"]);
  });

  it("removes a deleted agent", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ deleted: true, checkpoint_id: "c1" }))),
    );
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));
    expect((await hub.deleteAgent("scout"))?.checkpoint_id).toBe("c1");
    expect(hub.agents).toEqual([]);
  });

  it("tells the user when an action fails and leaves the list alone", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ error: "an agent named 'atlas' exists" }, 409))),
    );
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    expect(await hub.createAgent(newAgent)).toBeNull();
    expect(hub.agents.map((a) => a.name)).toEqual(["scout"]);
    expect(notifications.history).toHaveLength(1);
    expect(notifications.history[0]?.kind).toBe("error");
  });

  it("sends the autostart change", async () => {
    const fetchMock = vi.fn((_url: string, _init?: RequestInit) =>
      Promise.resolve(jsonResponse(agent("scout", { autostart: false }))),
    );
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    await hub.setAutostart("scout", false);
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify({ autostart: false }));
    expect(hub.agent("scout")?.autostart).toBe(false);
  });

  it("sends the visibility change to the agent's route", async () => {
    const fetchMock = vi.fn((_url: string, _init?: RequestInit) =>
      Promise.resolve(jsonResponse(agent("scout", { a2a_visibility: "public" }))),
    );
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    expect(await hub.setVisibility("scout", "public")).toBe(true);
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/hub/agents/scout");
    expect(fetchMock.mock.calls[0]?.[1]?.method).toBe("PATCH");
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify({ a2a_visibility: "public" }));
    expect(hub.agent("scout")?.a2a_visibility).toBe("public");
  });

  it("reports a failed visibility change and leaves the agent as it was", async () => {
    vi.stubGlobal("fetch", () => Promise.resolve(jsonResponse({ error: "nope" }, 500)));
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("scout")]));

    expect(await hub.setVisibility("scout", "public")).toBe(false);
    expect(hub.agent("scout")?.a2a_visibility).toBe("private");
    expect(notifications.history[0]?.kind).toBe("error");
  });
});

const gone = (name: string): DeletedAgent => ({
  name,
  display_name: name,
  deleted_at: "2026-09-29T10:00:00Z",
  checkpoint_id: `ckpt-${name}`,
});

describe("HubStore deleted agents", () => {
  it("loads the deleted list and reports a failed load where the view can show it", async () => {
    const fetchMock = vi.fn((_url: string) =>
      Promise.resolve(jsonResponse({ agents: [gone("nova")] })),
    );
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();

    await hub.refreshDeleted();

    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/hub/agents/deleted");
    expect(hub.deleted.map((d) => d.name)).toEqual(["nova"]);
    expect(hub.deletedLoaded).toBe(true);
    expect(hub.deletedError).toBeNull();

    vi.stubGlobal("fetch", () => Promise.resolve(jsonResponse({ error: "unreadable" }, 500)));
    await hub.refreshDeleted();

    expect(hub.deletedError).toContain("Couldn't load the deleted agents");
    expect(hub.deleted.map((d) => d.name)).toEqual(["nova"]);
    expect(notifications.history).toEqual([]);
  });

  it("refetches the list after a deletion only once the list has been asked for", async () => {
    const fetchMock = vi.fn((_url: string) => Promise.resolve(jsonResponse({ agents: [] })));
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("nova")]));

    hub.handleFrame({ type: "agent_deleted", name: "nova", by: "user" });
    expect(fetchMock).not.toHaveBeenCalled();

    await hub.refreshDeleted();
    fetchMock.mockClear();
    hub.handleFrame({ type: "agent_deleted", name: "nova", by: "agent:scout" });
    await waitFor(() => {
      expect(fetchMock.mock.calls.map((call) => call[0])).toEqual(["/api/hub/agents/deleted"]);
    });
  });

  it("puts an Undo on the deleted toast that restores the agent by name", async () => {
    const fetchMock = vi.fn((_url: string, _init?: RequestInit) =>
      Promise.resolve(jsonResponse(agent("nova"), 201)),
    );
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();
    hub.handleFrame(snapshot([agent("nova")]));

    hub.handleFrame({ type: "agent_deleted", name: "nova", by: "agent:scout" });

    const deletedToast = [...toast.toasts.values()].find(
      (t) => t.message === "scout deleted nova.",
    );
    expect(deletedToast?.action?.label).toBe("Undo");
    toast.runAction(deletedToast?.id ?? -1);
    await waitFor(() => {
      expect(hub.agent("nova")?.state).toBe("running");
    });
    expect(fetchMock.mock.calls[0]?.[0]).toBe("/api/hub/agents/restore");
    expect(fetchMock.mock.calls[0]?.[1]?.method).toBe("POST");
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(JSON.stringify({ name: "nova" }));
  });

  it("restores an agent, sending the checkpoint when given one, and drops it from the deleted list", async () => {
    const fetchMock = vi.fn((_url: string, _init?: RequestInit) =>
      Promise.resolve(jsonResponse(agent("nova"), 201)),
    );
    vi.stubGlobal("fetch", fetchMock);
    const hub = new HubStore();
    hub.deleted = [gone("nova"), gone("kit")];

    const restored = await hub.restoreAgent("nova", "ckpt-nova");

    expect(restored?.name).toBe("nova");
    expect(fetchMock.mock.calls[0]?.[1]?.body).toBe(
      JSON.stringify({ name: "nova", checkpoint_id: "ckpt-nova" }),
    );
    expect(hub.agents.map((a) => a.name)).toEqual(["nova"]);
    expect(hub.deleted.map((d) => d.name)).toEqual(["kit"]);
  });

  it("tells the user why a restore failed and leaves the lists alone", async () => {
    vi.stubGlobal("fetch", () =>
      Promise.resolve(jsonResponse({ error: "an agent named 'nova' already exists" }, 409)),
    );
    const hub = new HubStore();
    hub.deleted = [gone("nova")];

    expect(await hub.restoreAgent("nova")).toBeNull();

    expect(hub.agents).toEqual([]);
    expect(hub.deleted.map((d) => d.name)).toEqual(["nova"]);
    expect(notifications.history[0]?.kind).toBe("error");
    expect(notifications.history[0]?.message).toContain("Couldn't restore nova");
    expect(notifications.history[0]?.message).toContain("already exists");
  });

  it("explains a 404 as nothing to restore", async () => {
    vi.stubGlobal("fetch", () => Promise.resolve(jsonResponse({ error: "no deleted agent" }, 404)));
    const hub = new HubStore();

    expect(await hub.restoreAgent("ghost")).toBeNull();

    expect(notifications.history[0]?.message).toContain("nothing to restore");
  });

  it("adds a restored agent from its frame, naming who restored it, and unlists it", () => {
    const hub = new HubStore();
    hub.deleted = [gone("nova"), gone("kit")];

    hub.handleFrame({ type: "agent_restored", agent: agent("nova"), by: "agent:scout" });

    expect(hub.agents.map((a) => a.name)).toEqual(["nova"]);
    expect(hub.deleted.map((d) => d.name)).toEqual(["kit"]);
    expect(hub.notices[0]?.message).toBe("scout restored nova.");
  });

  it("resyncs rooms when the socket connects and hands room frames to roomsStore", async () => {
    const fetchMock = vi.fn((url: string) => {
      if (url === "/api/hub/rooms") {
        return Promise.resolve(
          jsonResponse({
            rooms: [
              {
                id: "room_01jcv8k9m2p4q7",
                name: "Architecture Sync",
                topic: null,
                status: "active",
                routing_mode: "mentions_only",
                created_at: "2026-11-14T10:00:00Z",
                updated_at: "2026-11-14T10:05:00Z",
                archived_at: null,
                roster: [],
                last_seq: 1,
                unread_count: 0,
                paused_at_cap: false,
              },
            ],
          }),
        );
      }
      return Promise.resolve(jsonResponse({ agents: [] }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const { roomsStore } = await import("./rooms.svelte");
    roomsStore.rooms = [];
    roomsStore.setViewingRoom(null);
    const hub = new HubStore();
    hub.connect();
    FakeWebSocket.last.simulateOpen();

    await waitFor(() => {
      expect(roomsStore.rooms.map((r) => r.id)).toEqual(["room_01jcv8k9m2p4q7"]);
    });
    expect(fetchMock.mock.calls.some(([url]) => url === "/api/hub/rooms")).toBe(true);

    // Every room frame is routed to the store; nothing throws on the ones it ignores.
    hub.handleFrame({
      type: "room_message",
      room_id: "room_01jcv8k9m2p4q7",
      message: {
        seq: 2,
        id: "rmsg_01jcv8m1000002",
        room_id: "room_01jcv8k9m2p4q7",
        kind: "agent",
        seat_id: "agent:scout",
        author_name: "Scout",
        seat_kind: "local",
        content: "here",
        attachments: [],
        timestamp: "2026-11-14T10:06:00Z",
      },
      unread_count: 1,
    });
    expect(roomsStore.rooms[0]?.unread_count).toBe(1);
    hub.handleFrame({ type: "room_resync", missed: 2 });
    hub.handleFrame({
      type: "room_error",
      room_id: "room_01jcv8k9m2p4q7",
      message: "nope",
      details: "because",
      seat_id: null,
    });
    expect(roomsStore.errors["room_01jcv8k9m2p4q7"]?.message).toBe("nope");
    hub.handleFrame({ type: "room_deleted", room_id: "room_01jcv8k9m2p4q7" });
    expect(roomsStore.rooms).toEqual([]);
    hub.disconnect();
  });

  it("never lists an agent that was created again under a deleted name", () => {
    const hub = new HubStore();
    hub.deleted = [gone("nova")];

    hub.handleFrame({ type: "agent_created", agent: agent("nova"), by: "user" });

    expect(hub.deleted).toEqual([]);
  });
});
