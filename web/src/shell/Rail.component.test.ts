import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tick } from "svelte";
import { within } from "@testing-library/svelte";
import userEvent from "@testing-library/user-event";
import { render, screen, stubWebSocket } from "../test/component";
import { activityFrame, snapshot } from "../test/hub-frames";
import { actionRegistry } from "../lib/action-registry.svelte";
import { hub } from "../lib/hub.svelte";
import { roomsStore } from "../lib/rooms.svelte";
import { router } from "../lib/router.svelte";
import { HOME, locationAt } from "../lib/routes";
import type { AgentSummary, RoomSummary } from "../lib/hub-types";
import { RailAccordion } from "./accordion.svelte";
import { registerAppActions } from "./app-actions.svelte";
import Rail from "./Rail.svelte";
import type { ShellActions } from "./shell-actions";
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

function actions(): ShellActions {
  return {
    openSearch: vi.fn(),
    openSettings: vi.fn(),
    openShortcuts: vi.fn(),
    openNotifications: vi.fn(),
    openFeedback: vi.fn(),
    createAgent: vi.fn(),
  };
}

/** An agent row by the start of its name, or by its whole name as read: "atlas, running". */
const row = (name: RegExp | string): HTMLElement =>
  screen.getByRole("link", {
    name: (accessible) => {
      const read = accessible.replace(/\s+,/g, ",");
      return typeof name === "string" ? read === name : name.test(read);
    },
  });

const caret = (agentName: string): HTMLElement =>
  screen.getByRole("button", { name: `${agentName} places` });

function roomSummary(id: string, overrides: Partial<RoomSummary> = {}): RoomSummary {
  return {
    id,
    name: "Architecture Sync",
    topic: null,
    status: "active",
    routing_mode: "mentions_only",
    created_at: "2026-11-14T10:00:00Z",
    updated_at: "2026-11-14T10:05:00Z",
    archived_at: null,
    roster: [],
    last_seq: 3,
    unread_count: 0,
    paused_at_cap: false,
    minutes_shared_path: null,
    pinned: false,
    ...overrides,
  };
}

beforeEach(() => {
  stubWebSocket();
  roomsStore.rooms = [];
  roomsStore.currentRoom = null;
  roomsStore.setViewingRoom(null);
  hub.handleFrame(
    snapshot([agent("atlas"), agent("brittle", { state: "failed" }), agent("scout")], {
      activity: { scout: { busy: true, busy_since: null, unread: 4 } },
    }),
  );
});

afterEach(() => {
  vi.restoreAllMocks();
  router.location = locationAt(HOME);
});

describe("Rail", () => {
  it("names each agent's state, and counts what needs the user beside Home", () => {
    render(Rail, { accordion: new RailAccordion(), actions: actions() });
    expect(row("atlas, running")).toBeTruthy();
    expect(row("brittle, failed")).toBeTruthy();
    expect(row("scout, running, working, 4 unread")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Home 1 thing needs you" })).toBeTruthy();
  });

  it("opens an agent's Chat and expands its places when its name is clicked, without collapsing on a repeat click", async () => {
    const user = userEvent.setup();
    const navigate = vi.spyOn(router, "open");
    render(Rail, { accordion: new RailAccordion(), actions: actions() });

    await user.click(row(/^atlas/));
    expect(navigate).toHaveBeenLastCalledWith(locationAt({ kind: "chat", agent: "atlas" }));
    expect(caret("atlas")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("link", { name: "Activity" })).toHaveAttribute(
      "href",
      "/agent/atlas/activity",
    );
    expect(screen.getByRole("link", { name: "Schedule" })).toHaveAttribute(
      "href",
      "/agent/atlas/schedule",
    );
    expect(screen.getByRole("link", { name: "Files" })).toHaveAttribute(
      "href",
      "/agent/atlas/files",
    );

    // Clicking the already-expanded agent's name again never collapses its places.
    await user.click(row(/^atlas/));
    expect(caret("atlas")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("link", { name: "Files" })).toBeVisible();

    await user.click(row(/^scout/));
    expect(navigate).toHaveBeenLastCalledWith(locationAt({ kind: "chat", agent: "scout" }));
    expect(caret("atlas")).toHaveAttribute("aria-expanded", "false");
    expect(caret("scout")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("link", { name: "Activity" })).toHaveAttribute(
      "href",
      "/agent/scout/activity",
    );
  });

  it("folds and unfolds an agent's places from its caret without navigating", async () => {
    const user = userEvent.setup();
    const navigate = vi.spyOn(router, "open");
    render(Rail, { accordion: new RailAccordion(), actions: actions() });

    await user.click(caret("atlas"));
    expect(caret("atlas")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("link", { name: "Activity" })).toBeVisible();

    await user.click(caret("atlas"));
    expect(caret("atlas")).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("link", { name: "Activity" })).toBeNull();
    expect(navigate).not.toHaveBeenCalled();
  });

  it("opens Activity, Schedule and Files as pages, or beside the agent's Chat from their panel buttons", async () => {
    const user = userEvent.setup();
    const openPlace = vi.spyOn(router, "open").mockResolvedValue(true);
    const accordion = new RailAccordion();
    accordion.expand("atlas");
    render(Rail, { accordion, actions: actions() });

    await user.click(screen.getByRole("link", { name: "Schedule" }));
    expect(openPlace).toHaveBeenLastCalledWith(locationAt({ kind: "schedule", agent: "atlas" }));

    await user.click(screen.getByRole("button", { name: "Open Files beside chat" }));
    expect(openPlace).toHaveBeenLastCalledWith({
      place: { kind: "chat", agent: "atlas" },
      panel: { kind: "files", agent: "atlas" },
      settings: null,
    });
    expect(screen.getByRole("button", { name: "Open Activity beside chat" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Open Schedule beside chat" })).toBeTruthy();
  });

  it("marks a place current when its page is open or it shows beside the agent's Chat", async () => {
    const accordion = new RailAccordion();
    accordion.expand("atlas");
    router.location = locationAt({ kind: "activity", agent: "atlas" });
    render(Rail, { accordion, actions: actions() });
    const current = (): string[] =>
      ["Activity", "Schedule", "Files"].filter(
        (name) => screen.getByRole("link", { name }).getAttribute("aria-current") === "page",
      );
    expect(current()).toEqual(["Activity"]);

    router.location = {
      place: { kind: "chat", agent: "atlas" },
      panel: { kind: "files", agent: "atlas" },
      settings: null,
    };
    await tick();
    expect(current()).toEqual(["Files"]);
    expect(screen.getByRole("link", { name: "Files" }).parentElement).toHaveAttribute(
      "data-current",
    );

    router.location = locationAt({ kind: "chat", agent: "atlas" });
    await tick();
    expect(current()).toEqual([]);
  });

  it("marks the agent's name current while its Chat is the page, with or without a panel beside it", async () => {
    const accordion = new RailAccordion();
    accordion.expand("atlas");
    router.location = locationAt({ kind: "chat", agent: "atlas" });
    render(Rail, { accordion, actions: actions() });
    expect(row(/^atlas/)).toHaveAttribute("aria-current", "page");
    expect(row(/^scout/)).not.toHaveAttribute("aria-current");

    router.location = {
      place: { kind: "chat", agent: "atlas" },
      panel: { kind: "files", agent: "atlas" },
      settings: null,
    };
    await tick();
    expect(row(/^atlas/)).toHaveAttribute("aria-current", "page");

    router.location = locationAt({ kind: "activity", agent: "atlas" });
    await tick();
    expect(row(/^atlas/)).not.toHaveAttribute("aria-current");
  });

  it("leaves the beside-chat buttons out of the phone drawer and out of the arrow-key rows", async () => {
    const user = userEvent.setup();
    const accordion = new RailAccordion();
    accordion.expand("atlas");
    const { unmount } = render(Rail, { accordion, actions: actions() });

    // Arrow keys skip the button; Tab reaches it.
    screen.getByRole("link", { name: "Activity" }).focus();
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: "Schedule" }));
    screen.getByRole("link", { name: "Activity" }).focus();
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Open Activity beside chat" }),
    );
    unmount();

    render(Rail, { accordion, actions: actions(), onclose: vi.fn() });
    expect(screen.getByRole("link", { name: "Activity" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /beside chat$/ })).toBeNull();
  });

  it("moves between the rows that show with the arrow keys, Home and End", async () => {
    const user = userEvent.setup();
    const accordion = new RailAccordion();
    accordion.toggle("atlas");
    render(Rail, { accordion, actions: actions() });

    row(/^atlas/).focus();
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: "Activity" }));
    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: /^Inbox/ }));
    await user.keyboard("{End}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: "Shared files" }));
    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: /^Home/ }));
  });

  it("follows the hub's frames: a reply raises the badge, and a stop shows Stopping", async () => {
    render(Rail, { accordion: new RailAccordion(), actions: actions() });
    hub.handleFrame(activityFrame("atlas", false, 2));
    hub.handleFrame({ type: "agent_stopping", name: "atlas" });
    await tick();
    expect(row("atlas, stopping, 2 unread")).toBeTruthy();
  });

  it("opens an agent's places as pages from the command palette", () => {
    const openPlace = vi.spyOn(router, "open").mockResolvedValue(true);
    const unregister = registerAppActions(actions());
    const run = (id: string): void => {
      const action = actionRegistry.all.find((candidate) => candidate.id === id);
      expect(action).toBeDefined();
      action?.run();
    };

    run("place:atlas:files");
    expect(openPlace).toHaveBeenLastCalledWith(locationAt({ kind: "files", agent: "atlas" }));
    run("place:atlas:activity");
    expect(openPlace).toHaveBeenLastCalledWith(locationAt({ kind: "activity", agent: "atlas" }));
    run("place:atlas:chat");
    expect(openPlace).toHaveBeenLastCalledWith(locationAt({ kind: "chat", agent: "atlas" }));
    unregister();
  });

  it("asks the shell for search, Settings, the help menu's items and a new agent", async () => {
    const user = userEvent.setup();
    const shell = actions();
    const unregister = registerAppActions(shell);
    render(Rail, { accordion: new RailAccordion(), actions: shell });

    await user.click(screen.getByRole("button", { name: /^Search or jump to/ }));
    expect(shell.openSearch).toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Create an agent" }));
    expect(shell.createAgent).toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Settings" }));
    expect(shell.openSettings).toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Help" }));
    await user.click(await screen.findByRole("menuitem", { name: "Recent notifications" }));
    await waitFor(() => {
      expect(shell.openNotifications).toHaveBeenCalled();
    });
    await user.click(screen.getByRole("button", { name: "Help" }));
    await user.click(await screen.findByRole("menuitem", { name: "Report a bug" }));
    await waitFor(() => {
      expect(shell.openFeedback).toHaveBeenCalledWith("bug");
    });
    unregister();
  });

  it("renders Rooms under Team before Workbench, highlights it on /team/rooms/*, and badges unread agent messages", async () => {
    roomsStore.rooms = [
      roomSummary("room_01jcv8k9m2p4q7", { name: "Architecture Sync", unread_count: 2 }),
      roomSummary("room_01jcv8k9m2p4q8", { name: "Daily Standup", unread_count: 5 }),
      roomSummary("room_01jcv8k9m2p4q9", {
        name: "Old Retro",
        status: "archived",
        archived_at: "2026-11-14T09:00:00Z",
        unread_count: 7,
      }),
    ];

    render(Rail, { accordion: new RailAccordion(), actions: actions() });

    const teamList = screen.getByRole("list", { name: "Team" });
    const teamLinks = [...teamList.querySelectorAll<HTMLAnchorElement>(":scope > li > a.rail-row")];
    expect(teamLinks.map((el) => el.getAttribute("href"))).toEqual([
      "/team/rooms",
      "/team/workbench",
      "/team/files",
    ]);
    // No room is pinned: the Team list holds one row per place and nothing nested.
    expect(teamList.querySelectorAll("ul")).toHaveLength(0);

    const roomsLink = screen.getByRole("link", { name: /Rooms/ });
    expect(roomsLink).toHaveAttribute("href", "/team/rooms");
    // Active rooms' unread agent messages add up; an archived room's don't count.
    expect(roomsLink).toHaveTextContent("7");
    expect(roomsLink).toHaveAccessibleName(/7 unread/);

    await router.replacePlace({ kind: "rooms", room: null, tab: "active" });
    await tick();
    expect(roomsLink).toHaveAttribute("aria-current", "page");

    await router.replacePlace({ kind: "rooms", room: null, tab: "archived" });
    await tick();
    expect(roomsLink).toHaveAttribute("aria-current", "page");

    await router.replacePlace({ kind: "rooms", room: "room_01jcv8k9m2p4q7", tab: "active" });
    await tick();
    expect(roomsLink).toHaveAttribute("aria-current", "page");
  });

  it("nests active pinned rooms under Team → Rooms with unread counts, and leaves the rest out", async () => {
    const user = userEvent.setup();
    const navigate = vi.spyOn(router, "open");
    roomsStore.rooms = [
      roomSummary("room_01jcv8k9m2p4q7", { name: "zeta planning", pinned: true, unread_count: 2 }),
      roomSummary("room_01jcv8k9m2p4q8", { name: "Loose Room", pinned: false, unread_count: 5 }),
      roomSummary("room_01jcv8k9m2p4q9", {
        name: "Alpha Sync",
        pinned: true,
        unread_count: 0,
      }),
      roomSummary("room_01jcv8k9m2p4ra", {
        name: "Old Pinned Retro",
        status: "archived",
        archived_at: "2026-11-14T09:00:00Z",
        pinned: true,
        unread_count: 7,
      }),
    ];

    render(Rail, { accordion: new RailAccordion(), actions: actions() });

    // The nested list hangs off the Rooms row, under the Team list.
    const roomsLi = screen.getByRole("link", { name: /Rooms/ }).closest("li");
    expect(roomsLi).not.toBeNull();
    const pinnedList = within(roomsLi as HTMLElement).getByRole("list", { name: "Pinned rooms" });
    const pinnedLinks = [...pinnedList.querySelectorAll("a")];
    expect(pinnedLinks.map((el) => el.querySelector(".rail-label")?.textContent)).toEqual([
      "Alpha Sync",
      "zeta planning",
    ]);
    // By name, case-insensitively; each opens its room.
    expect(pinnedLinks[0]).toHaveAttribute("href", "/team/rooms/room_01jcv8k9m2p4q9");
    expect(pinnedLinks[1]).toHaveAttribute("href", "/team/rooms/room_01jcv8k9m2p4q7");
    expect(screen.queryByRole("link", { name: /Loose Room/ })).toBeNull();
    expect(screen.queryByRole("link", { name: /Old Pinned Retro/ })).toBeNull();

    // Unread: a count for the room that has some, nothing for the one that doesn't.
    expect(screen.getByRole("link", { name: "zeta planning 2 unread" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "Alpha Sync" })).toBeTruthy();
    const roomsLink = screen.getByRole("link", { name: /Rooms/ });
    // The parent badge still counts every active room, pinned or not.
    expect(roomsLink).toHaveTextContent("7");

    // The open pinned room reads as the current page, under its row.
    await router.replacePlace({ kind: "rooms", room: "room_01jcv8k9m2p4q9", tab: "active" });
    await tick();
    expect(screen.getByRole("link", { name: "Alpha Sync" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(screen.getByRole("link", { name: "zeta planning 2 unread" })).not.toHaveAttribute(
      "aria-current",
    );

    // Pinned rows take the arrow keys like every other row.
    screen.getByRole("link", { name: "zeta planning 2 unread" }).focus();
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(screen.getByRole("link", { name: "Alpha Sync" }));

    await user.click(screen.getByRole("link", { name: "zeta planning 2 unread" }));
    expect(navigate).toHaveBeenLastCalledWith(
      locationAt({ kind: "rooms", room: "room_01jcv8k9m2p4q7", tab: "active" }),
    );
  });
});
