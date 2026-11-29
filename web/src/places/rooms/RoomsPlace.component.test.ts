import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tick } from "svelte";
import userEvent from "@testing-library/user-event";
import { within } from "@testing-library/svelte";
import {
  jsonResponse,
  mockFetch,
  render,
  screen,
  stubPointer,
  stubWebSocket,
} from "../../test/component";
import { waitFor } from "../../test/wait";
import { hub } from "../../lib/hub.svelte";
import { roomsStore } from "../../lib/rooms.svelte";
import { router } from "../../lib/router.svelte";
import type {
  AgentSummary,
  CreateRoomRequest,
  PatchRoomRequest,
  RoomActiveTurn,
  RoomDetail,
  RoomDetailResponse,
  RoomMeetingRecord,
  RoomMessage,
  RoomRosterCandidate,
  RoomSeat,
  RoomSummary,
  HubServerMessage,
} from "../../lib/hub-types";
import { snapshot } from "../../test/hub-frames";
import RoomsPlace from "./RoomsPlace.svelte";

const ROOM_ID = "room_01jcv8k9m2p4q7";
const ROOM_B = "room_01jcv8k9m2p4q8";
const UPLOAD_ID = "0123456789abcdef0123456789abcdef";

const SCOUT: RoomSeat = {
  seat_id: "agent:scout",
  kind: "local",
  display_name: "Scout",
  role: "Research specialist",
};

const PLANNER: RoomSeat = {
  seat_id: "agent:planner",
  kind: "local",
  display_name: "Planner",
  role: "Operations planner",
};

const CANDIDATES: RoomRosterCandidate[] = [
  { ...SCOUT, online: true },
  { ...PLANNER, online: true },
  {
    seat_id: "agent:artemis",
    kind: "local",
    display_name: "Artie",
    role: "Huntress",
    online: false,
  },
];

function agentSummary(name: string): AgentSummary {
  return {
    name,
    display_name: name,
    state: "running",
    last_error: null,
    autostart: true,
    role: null,
    a2a_visibility: "private",
    teams_configured: false,
  };
}

function makeSummary(id: string, overrides: Partial<RoomSummary> = {}): RoomSummary {
  return {
    id,
    name: "Architecture Sync",
    topic: "API review",
    status: "active",
    routing_mode: "mentions_only",
    created_at: "2026-11-14T10:00:00Z",
    updated_at: "2026-11-14T10:05:00Z",
    archived_at: null,
    roster: [SCOUT, PLANNER],
    last_seq: 2,
    unread_count: 0,
    paused_at_cap: false,
    minutes_shared_path: null,
    pinned: false,
    ...overrides,
  };
}

function makeWindow(overrides: Partial<RoomDetail["window"]> = {}): RoomDetail["window"] {
  return {
    roster_size_at_start: 2,
    window_cap: 3,
    window_used: 0,
    per_seat_used: {},
    queued_seats: [],
    paused_at_cap: false,
    evaluated_seq: 0,
    selector_error: null,
    ...overrides,
  };
}

function makeDetail(id: string, overrides: Partial<RoomDetail> = {}): RoomDetail {
  return {
    id,
    name: "Architecture Sync",
    topic: "API review",
    status: "active",
    routing_mode: "mentions_only",
    created_at: "2026-11-14T10:00:00Z",
    updated_at: "2026-11-14T10:05:00Z",
    archived_at: null,
    roster: [SCOUT, PLANNER],
    historical_participants: [SCOUT.seat_id, PLANNER.seat_id],
    last_seq: 2,
    last_read_seq: 2,
    unread_count: 0,
    window: makeWindow(),
    active_turn: null,
    minutes: { shared_path: null, archived_at_seq: 0, inbox_ref: null, updated_at: null },
    meetings: [],
    last_captured_seq: 0,
    pinned: false,
    ...overrides,
  };
}

function makeMessage(seq: number, overrides: Partial<RoomMessage> = {}): RoomMessage {
  return {
    seq,
    id: `rmsg_01jcv8m100000${String(seq)}`,
    room_id: ROOM_ID,
    kind: "agent",
    seat_id: SCOUT.seat_id,
    author_name: "Scout",
    seat_kind: "local",
    content: `Message ${String(seq)}`,
    attachments: [],
    timestamp: `2026-11-14T10:0${String(seq)}:00Z`,
    ...overrides,
  };
}

function detailResponse(room: RoomDetail, messages: RoomMessage[]): RoomDetailResponse {
  return { room, messages, minutes_markdown: null };
}

function turnFrame(
  overrides: Partial<{
    room_id: string;
    active_turn: RoomActiveTurn | null;
    queued_seat_ids: string[];
    paused_at_cap: boolean;
    window_used: number;
    selector_error: string | null;
  }> = {},
): Extract<HubServerMessage, { type: "room_turn_state" }> {
  return {
    type: "room_turn_state" as const,
    room_id: ROOM_ID,
    active_turn: null,
    queued_seat_ids: [],
    paused_at_cap: false,
    window_used: 0,
    window_cap: 3,
    selector_error: null,
    ...overrides,
  };
}

const SCOUT_TYPING: RoomActiveTurn = {
  seat_id: SCOUT.seat_id,
  display_name: "Scout",
  seat_kind: "local",
  started_at: "2026-11-14T10:10:00Z",
  tool_status: "Searching notes",
};

function resetRoomsStore(): void {
  roomsStore.setViewingRoom(null);
  roomsStore.rooms = [];
  roomsStore.candidates = [];
  roomsStore.currentRoom = null;
  roomsStore.messages = [];
  roomsStore.minutesMarkdown = null;
  roomsStore.loaded = false;
  roomsStore.loading = false;
  roomsStore.loadingOlder = false;
  roomsStore.resyncing = false;
  roomsStore.error = null;
  roomsStore.errors = {};
  roomsStore.hasMoreMessages = false;
  roomsStore.turnStates = {};
}

function body(init: RequestInit | undefined): Record<string, unknown> {
  return JSON.parse(typeof init?.body === "string" ? init.body : "{}") as Record<string, unknown>;
}

beforeEach(() => {
  stubPointer();
  stubWebSocket();
  Element.prototype.scrollIntoView = vi.fn();
  vi.spyOn(console, "error").mockImplementation(() => {});
  resetRoomsStore();
  hub.handleFrame(snapshot([agentSummary("scout"), agentSummary("planner")]));
  mockFetch((url) => {
    if (url === "/api/hub/rooms") return jsonResponse({ rooms: [] });
    if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
    if (url.endsWith("/read")) return new Response(null, { status: 204 });
    return jsonResponse({ error: "not found" }, 404);
  });
});

afterEach(() => {
  resetRoomsStore();
  vi.restoreAllMocks();
});

/** Serve one room's detail; `room` can be swapped between requests. */
function serveRoom(get: () => { room: RoomDetail; messages: RoomMessage[] }): void {
  mockFetch((url, init) => {
    if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
      return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
    }
    if (url === `/api/hub/rooms/${ROOM_ID}?limit=200` && (!init?.method || init.method === "GET")) {
      const served = get();
      return jsonResponse(detailResponse(served.room, served.messages));
    }
    if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
    if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
    return jsonResponse({ error: "not found" }, 404);
  });
}

/**
 * A `vi.spyOn(roomsStore, …)` mock replaces the method, so the store never
 * sees the answer. This pushes the mocked answer back in the way the real
 * method would have.
 */
function adopt(detail: RoomDetail): void {
  if (roomsStore.viewingRoomId === detail.id) roomsStore.currentRoom = detail;
  const window = detail.window;
  roomsStore.turnStates = {
    ...roomsStore.turnStates,
    [detail.id]: {
      activeTurn: detail.active_turn,
      queuedSeatIds: window.queued_seats,
      pausedAtCap: window.paused_at_cap,
      windowUsed: window.window_used,
      windowCap: window.window_cap,
      selectorError: window.selector_error,
    },
  };
}

describe("RoomsPlace (PR 1)", () => {
  describe("list", () => {
    it("shows the empty state, lists only the selected tab, and switches tabs through the router", async () => {
      const user = userEvent.setup();
      mockFetch((url) => {
        if (url === "/api/hub/rooms") {
          return jsonResponse({
            rooms: [
              makeSummary(ROOM_ID, {
                name: "Active Sync",
                unread_count: 3,
                routing_mode: "auto",
                paused_at_cap: true,
              }),
              makeSummary(ROOM_B, {
                name: "Old Retro",
                status: "archived",
                archived_at: "2026-11-14T08:00:00Z",
                roster: [SCOUT],
              }),
            ],
          });
        }
        return jsonResponse({ error: "not found" }, 404);
      });
      const replacePlace = vi.spyOn(router, "replacePlace").mockResolvedValue(true);
      const { rerender } = render(RoomsPlace, { room: null, tab: "active" });

      const row = await screen.findByRole("link", { name: /Active Sync/ });
      expect(row).toHaveAttribute("data-unread");
      expect(row).toHaveTextContent("Auto");
      expect(row).toHaveTextContent("Paused");
      expect(row).toHaveTextContent("2 participants: Scout, Planner");
      expect(screen.getByRole("tab", { name: /Active/ })).toHaveTextContent("1");
      expect(screen.queryByRole("link", { name: /Old Retro/ })).toBeNull();

      await user.click(screen.getByRole("tab", { name: /Archived/ }));
      expect(replacePlace).toHaveBeenCalledWith({ kind: "rooms", room: null, tab: "archived" });

      await rerender({ room: null, tab: "archived" });
      expect(await screen.findByRole("link", { name: /Old Retro/ })).toHaveTextContent(
        "1 participant: Scout",
      );
      expect(screen.queryByRole("link", { name: /Active Sync/ })).toBeNull();

      mockFetch((url) =>
        url === "/api/hub/rooms" ? jsonResponse({ rooms: [] }) : jsonResponse({}, 404),
      );
      roomsStore.rooms = [];
      await tick();
      expect(screen.getByText("No archived rooms")).toBeInTheDocument();
    });

    it("dismisses a list-load error and retries", async () => {
      const user = userEvent.setup();
      mockFetch((url) =>
        url === "/api/hub/rooms" ? jsonResponse({ error: "down" }, 503) : jsonResponse({}, 404),
      );
      render(RoomsPlace, { room: null, tab: "active" });

      expect(await screen.findByRole("alert")).toHaveTextContent(/Couldn't load meeting rooms/i);
      await user.click(screen.getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByRole("alert")).toBeNull();
      expect(roomsStore.error).toBeNull();
    });
  });

  describe("creating a room", () => {
    it("defaults to mentions_only, offers an explicit Auto toggle, and opens the new room", async () => {
      const user = userEvent.setup();
      const created: RoomDetailResponse = detailResponse(
        makeDetail(ROOM_ID, { name: "Release Review", topic: "Check readiness" }),
        [],
      );
      let createBody: CreateRoomRequest | null = null;
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
          return jsonResponse({ rooms: [] });
        }
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        if (url === "/api/hub/rooms" && init?.method === "POST") {
          createBody = body(init) as unknown as CreateRoomRequest;
          return jsonResponse(created, 201);
        }
        return jsonResponse({}, 404);
      });
      const openPlace = vi.spyOn(router, "openPlace").mockResolvedValue(true);

      render(RoomsPlace, { room: null, tab: "active" });
      expect(await screen.findByText("No active meeting rooms")).toBeInTheDocument();
      await user.click(screen.getAllByRole("button", { name: "New room" })[0] as HTMLElement);

      const dialog = await screen.findByRole("dialog", { name: "New room" });
      const auto = screen.getByRole("switch", { name: /Auto replies/ });
      expect(auto).toHaveAttribute("aria-checked", "false");
      expect(dialog).toHaveTextContent(/answers only when you @mention/i);
      // A display name that differs from the agent name shows its @handle; offline agents can't be picked.
      expect(dialog).toHaveTextContent("@artemis");
      expect(dialog).not.toHaveTextContent("@scout");
      expect(screen.getByRole("checkbox", { name: /Artie/ })).toBeDisabled();

      await user.type(screen.getByLabelText("Room name"), "Release Review");
      await user.type(screen.getByLabelText("Topic (optional)"), "Check readiness");
      await user.click(screen.getByRole("checkbox", { name: /Scout/ }));

      // Validation before the request: nothing sent.
      await user.click(screen.getByRole("checkbox", { name: /Scout/ }));
      await user.click(screen.getByRole("button", { name: "Create room" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(/Select at least 1 agent/);
      expect(createBody).toBeNull();

      await user.click(screen.getByRole("checkbox", { name: /Scout/ }));
      await user.click(screen.getByRole("button", { name: "Create room" }));

      await waitFor(() => {
        expect(openPlace).toHaveBeenCalledWith({ kind: "rooms", room: ROOM_ID, tab: "active" });
      });
      expect(createBody).toEqual({
        name: "Release Review",
        topic: "Check readiness",
        seat_ids: [SCOUT.seat_id],
        routing_mode: "mentions_only",
        pinned: false,
      });
    });

    it("sends routing_mode auto only when the Auto toggle is switched on", async () => {
      const user = userEvent.setup();
      let createBody: CreateRoomRequest | null = null;
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && init?.method === "POST") {
          createBody = body(init) as unknown as CreateRoomRequest;
          return jsonResponse(detailResponse(makeDetail(ROOM_ID), []), 201);
        }
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        return jsonResponse({ rooms: [] });
      });
      vi.spyOn(router, "openPlace").mockResolvedValue(true);

      render(RoomsPlace, { room: null, tab: "active" });
      await user.click(screen.getAllByRole("button", { name: "New room" })[0] as HTMLElement);
      await screen.findByRole("dialog", { name: "New room" });

      await user.type(screen.getByLabelText("Room name"), "Auto Room");
      await user.click(screen.getByRole("checkbox", { name: /Scout/ }));
      await user.click(screen.getByRole("checkbox", { name: /Planner/ }));
      const auto = screen.getByRole("switch", { name: /Auto replies/ });
      await user.click(auto);
      expect(auto).toHaveAttribute("aria-checked", "true");
      await user.click(screen.getByRole("button", { name: "Create room" }));

      await waitFor(() => {
        expect(createBody).not.toBeNull();
      });
      expect(createBody).toMatchObject({
        name: "Auto Room",
        topic: null,
        seat_ids: [SCOUT.seat_id, PLANNER.seat_id],
        routing_mode: "auto",
      });
    });

    it("shows a failed create once, inside the dialog, without leaving it in the store", async () => {
      const user = userEvent.setup();
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && init?.method === "POST") {
          return jsonResponse({ error: "room quota reached" }, 400);
        }
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        return jsonResponse({ rooms: [] });
      });
      render(RoomsPlace, { room: null, tab: "active" });

      await user.click(screen.getAllByRole("button", { name: "New room" })[0] as HTMLElement);
      await screen.findByRole("dialog", { name: "New room" });
      await user.type(screen.getByLabelText("Room name"), "Quota Test");
      await user.click(screen.getByRole("checkbox", { name: /Scout/ }));
      await user.click(screen.getByRole("button", { name: "Create room" }));

      await waitFor(() => {
        expect(screen.getAllByRole("alert")).toHaveLength(1);
      });
      expect(screen.getByRole("alert")).toHaveTextContent(/quota/i);
      expect(roomsStore.error).toBeNull();
      expect(screen.getByRole("dialog", { name: "New room" })).toBeInTheDocument();
    });
  });

  describe("room detail", () => {
    it("opens from the list and renders owner, agent, and system messages oldest first", async () => {
      const user = userEvent.setup();
      mockFetch((url) => {
        if (url === "/api/hub/rooms") return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}?`)) {
          return jsonResponse(
            detailResponse(makeDetail(ROOM_ID), [
              makeMessage(1, {
                kind: "owner",
                seat_id: null,
                author_name: "Owner",
                seat_kind: null,
                content: "What do we think?",
              }),
              makeMessage(2),
              makeMessage(3, {
                kind: "system",
                seat_id: null,
                author_name: "System",
                seat_kind: null,
                content: "Planner went offline.",
              }),
            ]),
          );
        }
        return jsonResponse({}, 404);
      });
      const openPlace = vi.spyOn(router, "openPlace").mockResolvedValue(true);
      const { rerender } = render(RoomsPlace, { room: null, tab: "active" });

      await user.click(await screen.findByRole("link", { name: /Architecture Sync/ }));
      expect(openPlace).toHaveBeenCalledWith({ kind: "rooms", room: ROOM_ID, tab: "active" });

      await rerender({ room: ROOM_ID, tab: "active" });
      expect(
        await screen.findByRole("heading", { level: 1, name: "Architecture Sync" }),
      ).toBeInTheDocument();
      const list = screen.getByRole("list", { name: "Messages" });
      const kinds = [...list.querySelectorAll<HTMLLIElement>(":scope > li")].map(
        (li) => li.dataset.kind,
      );
      expect(kinds).toEqual(["owner", "agent", "system"]);
      expect(list).toHaveTextContent("What do we think?");
      expect(list).toHaveTextContent("Message 2");
      expect(
        screen.getByText("Planner went offline.").closest(".room-system-notice"),
      ).toHaveAttribute("role", "status");
      expect(screen.getByRole("switch", { name: "Auto replies" })).toHaveAttribute(
        "aria-checked",
        "false",
      );
      expect(screen.getByText("Mentions only")).toBeInTheDocument();
    });

    it("pages earlier messages with Load earlier messages and keeps the order", async () => {
      const user = userEvent.setup();
      const olderUrl = `/api/hub/rooms/${ROOM_ID}?limit=200&before_seq=3`;
      mockFetch((url) => {
        if (url === `/api/hub/rooms/${ROOM_ID}?limit=200`) {
          return jsonResponse(
            detailResponse(makeDetail(ROOM_ID, { last_seq: 4, last_read_seq: 4 }), [
              makeMessage(3),
              makeMessage(4),
            ]),
          );
        }
        if (url === olderUrl)
          return jsonResponse(detailResponse(makeDetail(ROOM_ID), [makeMessage(2)]));
        return jsonResponse({}, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      await screen.findByText("Message 3");
      expect(screen.queryByText("Message 2")).toBeNull();
      await user.click(screen.getByRole("button", { name: "Load earlier messages" }));

      await waitFor(() => expect(screen.getByText("Message 2")).toBeInTheDocument());
      const order = screen.getAllByText(/^Message \d$/).map((el) => el.textContent.trim());
      expect(order).toEqual(["Message 2", "Message 3", "Message 4"]);
      // seq 2 is the oldest loaded and seq 1 may still exist.
      expect(roomsStore.hasMoreMessages).toBe(true);
    });

    it("links attachments at /api/hub/rooms/{roomId}/attachments/{attachmentId}", async () => {
      mockFetch((url) => {
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}?`)) {
          return jsonResponse(
            detailResponse(makeDetail(ROOM_ID), [
              makeMessage(1, {
                kind: "owner",
                seat_id: null,
                author_name: "Owner",
                seat_kind: null,
                attachments: [
                  {
                    id: UPLOAD_ID,
                    filename: "diagram.png",
                    mime_type: "image/png",
                    size: 2048,
                    url: `/api/hub/rooms/${ROOM_ID}/attachments/${UPLOAD_ID}`,
                  },
                  {
                    id: "fedcba9876543210fedcba9876543210",
                    filename: "notes.txt",
                    mime_type: "text/plain",
                    size: 12,
                    url: "https://elsewhere.invalid/notes.txt",
                  },
                ],
              }),
            ]),
          );
        }
        return jsonResponse({}, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      const img = await screen.findByRole("img", { name: "diagram.png" });
      const expected = `/api/hub/rooms/${ROOM_ID}/attachments/${UPLOAD_ID}`;
      expect(img).toHaveAttribute("src", expected);
      const links = screen.getAllByRole("link", { name: /diagram\.png/ });
      expect(links.length).toBeGreaterThanOrEqual(1);
      for (const link of links) expect(link).toHaveAttribute("href", expected);
      // Every attachment goes through the hub's room route, whatever URL the message carried.
      expect(screen.getByRole("link", { name: /notes\.txt/ })).toHaveAttribute(
        "href",
        "/api/hub/rooms/" + ROOM_ID + "/attachments/fedcba9876543210fedcba9876543210",
      );
    });

    it("shows Room not found without an error banner when the room 404s, and clears the error on the way back", async () => {
      mockFetch((url) => {
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}`))
          return jsonResponse({ error: "nope" }, 404);
        return jsonResponse({ rooms: [] });
      });
      const openPlace = vi.spyOn(router, "openPlace").mockResolvedValue(true);
      const { rerender } = render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      expect(await screen.findByText("Room not found")).toBeInTheDocument();
      expect(screen.queryByRole("alert")).toBeNull();

      await userEvent
        .setup()
        .click(screen.getAllByRole("button", { name: "Back to rooms" })[0] as HTMLElement);
      expect(openPlace).toHaveBeenCalledWith({ kind: "rooms", room: null, tab: "active" });

      expect(roomsStore.error).not.toBeNull();
      roomsStore.loaded = true;
      await rerender({ room: null, tab: "active" });
      expect(roomsStore.error).toBeNull();
      expect(screen.queryByRole("alert")).toBeNull();
    });
  });

  describe("routing mode", () => {
    it("switches Mentions only ↔ Auto from the header and from the roster drawer", async () => {
      const user = userEvent.setup();
      let detail = makeDetail(ROOM_ID);
      const patches: PatchRoomRequest[] = [];
      serveRoom(() => ({ room: detail, messages: [makeMessage(1)] }));
      const patchSpy = vi.spyOn(roomsStore, "patchRoom").mockImplementation((_id, request) => {
        patches.push(request);
        if (request.routing_mode !== undefined) {
          detail = { ...detail, routing_mode: request.routing_mode };
        }
        adopt(detail);
        return Promise.resolve(detail);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      const headerSwitch = screen.getByRole("switch", { name: "Auto replies" });
      expect(headerSwitch).toBeEnabled();
      await user.click(headerSwitch);
      await waitFor(() => {
        expect(patches[0]).toEqual({ routing_mode: "auto" });
      });
      expect(headerSwitch).toHaveAttribute("aria-checked", "true");
      expect(document.querySelector(".room-routing-label")).toHaveTextContent("Auto replies");

      await user.click(screen.getByRole("button", { name: "Roster (2)" }));
      const drawer = await screen.findByRole("dialog", { name: /Room roster/i });
      const drawerSwitch = within(drawer).getByRole("switch", { name: /Auto replies/ });
      expect(drawerSwitch).toHaveAttribute("aria-checked", "true");
      await user.click(drawerSwitch);
      await waitFor(() => {
        expect(patches[1]).toEqual({ routing_mode: "mentions_only" });
      });
      expect(headerSwitch).toHaveAttribute("aria-checked", "false");
      expect(patchSpy).toHaveBeenCalledTimes(2);
    });

    it("disables the routing switch on an archived room", async () => {
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, { status: "archived", archived_at: "2026-11-14T11:00:00Z" }),
        messages: [makeMessage(1)],
      }));
      render(RoomsPlace, { room: ROOM_ID, tab: "archived" });

      await screen.findByText("Message 1");
      expect(screen.getByRole("switch", { name: "Auto replies" })).toBeDisabled();
      expect(screen.getByRole("textbox", { name: /Message/i })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
      expect(screen.queryByRole("button", { name: "Archive room" })).toBeNull();
    });
  });

  describe("composer", () => {
    it("completes @mentions from the roster plus @everyone, uploads attachments, and posts", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      const uploadSpy = vi.spyOn(roomsStore, "uploadAttachment").mockResolvedValue({
        id: UPLOAD_ID,
        filename: "notes.txt",
        size: 12,
      });
      const postSpy = vi.spyOn(roomsStore, "postMessage").mockResolvedValue(
        makeMessage(2, {
          kind: "owner",
          seat_id: null,
          author_name: "Owner",
          seat_kind: null,
          content: "@everyone @scout line1\nline2",
        }),
      );
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      const box = screen.getByRole("combobox", { name: /Message Architecture Sync/ });
      expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();

      // "@" opens the menu with @everyone and every roster seat.
      await user.type(box, "@");
      const listbox = await screen.findByRole("listbox", { name: /Mention participant/i });
      expect(listbox).toHaveTextContent("everyone");
      expect(listbox).toHaveTextContent("Scout");
      expect(listbox).toHaveTextContent("Planner");
      await user.keyboard("{Enter}");
      expect(box).toHaveValue("@everyone ");

      // A query narrows to one seat; Escape closes without inserting.
      await user.type(box, "@pl");
      expect(screen.getByRole("listbox")).toHaveTextContent("Planner");
      expect(screen.getByRole("listbox")).not.toHaveTextContent("Scout");
      await user.keyboard("{Enter}");
      expect(box).toHaveValue("@everyone @planner ");

      await user.type(box, "@zz");
      expect(screen.queryByRole("listbox")).toBeNull();
      await user.clear(box);
      await user.type(box, "@everyone @scout");

      // The @ button inserts a trigger too.
      await user.click(screen.getByRole("button", { name: "Mention participant" }));
      await user.keyboard("{ArrowDown}{ArrowDown}{Enter}");
      expect(box).toHaveValue("@everyone @scout @planner ");
      await user.clear(box);
      await user.type(box, "@everyone @scout");

      // Staging: the file uploads at once and its upload id rides on the post.
      const input = document.querySelector<HTMLInputElement>('input[type="file"]');
      expect(input).not.toBeNull();
      await user.upload(
        input as HTMLInputElement,
        new File(["hello world!"], "notes.txt", { type: "text/plain" }),
      );
      await waitFor(() => {
        expect(uploadSpy).toHaveBeenCalledOnce();
        expect(screen.queryByRole("progressbar")).toBeNull();
      });
      expect(screen.getByRole("list", { name: "Attached files" })).toHaveTextContent("notes.txt");

      // Enter sends; Shift+Enter is a newline.
      await user.type(box, " line1{Shift>}{Enter}{/Shift}line2{Enter}");
      await waitFor(() => {
        expect(postSpy).toHaveBeenCalledWith(ROOM_ID, "@everyone @scout line1\nline2", [UPLOAD_ID]);
      });
      await waitFor(() => expect(box).toHaveValue(""));
      expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
    });

    it("holds a send with a failed upload until it is retried or removed", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      vi.spyOn(roomsStore, "uploadAttachment")
        .mockRejectedValueOnce(new Error("boom"))
        .mockResolvedValue({ id: UPLOAD_ID, filename: "a.txt", size: 1 });
      const postSpy = vi
        .spyOn(roomsStore, "postMessage")
        .mockResolvedValue(makeMessage(2, { kind: "owner", content: "go" }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      const input = document.querySelector<HTMLInputElement>('input[type="file"]');
      await user.upload(
        input as HTMLInputElement,
        new File(["a"], "a.txt", { type: "text/plain" }),
      );
      await waitFor(() =>
        expect(screen.getByRole("button", { name: /Try again/ })).toBeInTheDocument(),
      );

      const box = screen.getByRole("combobox", { name: /Message/i });
      await user.type(box, "go{Enter}");
      expect(postSpy).not.toHaveBeenCalled();
      expect(screen.getByRole("alert")).toHaveTextContent(/didn't upload/i);

      await user.click(screen.getByRole("button", { name: /Try again/ }));
      await waitFor(() => {
        expect(screen.queryByRole("button", { name: /Try again/ })).toBeNull();
      });
      await user.type(box, "{Enter}");
      await waitFor(() => {
        expect(postSpy).toHaveBeenCalledOnce();
      });
    });

    it("shows a failed post inline and keeps the draft", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      const postSpy = vi.spyOn(roomsStore, "postMessage").mockImplementation(() => {
        roomsStore.error = "Couldn't send the message. Hub said no.";
        return Promise.resolve(null);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      const box = screen.getByRole("combobox", { name: /Message/i });
      await user.type(box, "keep me{Enter}");
      expect(await screen.findByRole("alert")).toHaveTextContent(/Hub said no/);
      expect(box).toHaveValue("keep me");
      expect(roomsStore.error).toBeNull();
      expect(postSpy).toHaveBeenCalledOnce();
    });
  });

  describe("live turn bar", () => {
    it("shows the active speaker, tool status, queued seats, and Stop", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      const stopSpy = vi.spyOn(roomsStore, "stopRoom").mockResolvedValue(makeDetail(ROOM_ID));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");
      expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();

      roomsStore.handleFrame(
        turnFrame({ active_turn: SCOUT_TYPING, queued_seat_ids: [PLANNER.seat_id] }),
      );
      await tick();

      expect(screen.getByText(/Scout is typing…/)).toBeInTheDocument();
      expect(screen.getByText("Searching notes")).toBeInTheDocument();
      expect(screen.getByText("(1 queued: Planner)")).toBeInTheDocument();
      expect(document.querySelector(".room-seat-chip[data-working]")).toHaveTextContent("Scout");
      expect(screen.getByText("Replying now — your message posts right away")).toBeInTheDocument();

      // Bear decision #3: mid-turn owner posts are never blocked in the composer.
      const postSpy = vi
        .spyOn(roomsStore, "postMessage")
        .mockResolvedValue(makeMessage(2, { kind: "owner", content: "Change of plan" }));
      const box = screen.getByRole("combobox", { name: /Message/i });
      await user.type(box, "Change of plan");
      const sendButton = screen.getByRole("button", { name: "Send" });
      expect(sendButton).toBeEnabled();
      await user.click(sendButton);
      expect(postSpy).toHaveBeenCalledWith(ROOM_ID, "Change of plan", []);

      await user.click(screen.getByRole("button", { name: "Stop" }));
      expect(stopSpy).toHaveBeenCalledWith(ROOM_ID);
    });

    it("keeps Stop between speakers and offers Continue when paused at the cap", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      const continueSpy = vi
        .spyOn(roomsStore, "continueRoom")
        .mockResolvedValue(makeDetail(ROOM_ID));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      // No speaker yet, one seat queued: still a running window.
      roomsStore.handleFrame(turnFrame({ queued_seat_ids: [SCOUT.seat_id], window_used: 1 }));
      await tick();
      expect(screen.getByText("Next participant starting…")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
      const box = screen.getByRole("combobox", { name: /Message/i });
      await user.type(box, "draft");

      // Queued seats don't count while paused.
      roomsStore.handleFrame(
        turnFrame({ paused_at_cap: true, window_used: 3, queued_seat_ids: [SCOUT.seat_id] }),
      );
      await tick();
      expect(screen.getByText("Paused after 3 agent replies")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
      // The draft typed earlier can go out while paused.
      expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();

      await user.click(screen.getByRole("button", { name: "Continue" }));
      expect(continueSpy).toHaveBeenCalledWith(ROOM_ID);

      // Idle again: no bar at all.
      roomsStore.handleFrame(turnFrame());
      await tick();
      expect(screen.queryByText(/Paused after/)).toBeNull();
      expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    });

    it("follows room_turn_state for a room that is open but loaded without turn state", async () => {
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, {
          window: makeWindow({ paused_at_cap: true, window_used: 2 }),
        }),
        messages: [makeMessage(1)],
      }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");
      expect(screen.getByText("Paused after 2 agent replies")).toBeInTheDocument();
    });
  });

  describe("Bear #8: room_error", () => {
    it("renders the frame as a dismissible banner with its details, outside the transcript", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");
      expect(screen.queryByRole("alert")).toBeNull();

      roomsStore.handleFrame({
        type: "room_error",
        room_id: ROOM_ID,
        message: "Scout's reply failed. The room is still open; mention Scout again to retry.",
        details: "provider timeout after 600s (turn web-1234)",
        seat_id: SCOUT.seat_id,
      });
      await tick();

      const alert = screen.getByRole("alert");
      expect(alert).toHaveTextContent("Scout's reply failed.");
      expect(alert.querySelector("details")).not.toBeNull();
      expect(alert).toHaveTextContent("provider timeout after 600s");

      // Never in the transcript.
      expect(screen.getByRole("list", { name: "Messages" }).querySelectorAll("li")).toHaveLength(1);
      expect(
        screen.queryByText("provider timeout after 600s", { selector: ".room-msg *" }),
      ).toBeNull();
      expect(roomsStore.messages).toHaveLength(1);

      await user.click(within(alert).getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByRole("alert")).toBeNull();
      expect(roomsStore.errors[ROOM_ID]).toBeUndefined();
      // Dismissing touches nothing else: the transcript and turn state stay.
      expect(screen.getByText("Message 1")).toBeInTheDocument();
    });

    it("shows a message-only error as plain text and clears the banner when a new turn starts", async () => {
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      roomsStore.handleFrame({
        type: "room_error",
        room_id: ROOM_ID,
        message: "Planner's reply failed. Try again.",
        details: "",
        seat_id: PLANNER.seat_id,
      });
      await tick();
      const alert = screen.getByRole("alert");
      expect(alert).toHaveTextContent("Planner's reply failed.");
      expect(alert.querySelector("details")).toBeNull();

      roomsStore.handleFrame(turnFrame({ active_turn: SCOUT_TYPING }));
      await tick();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(screen.getByText(/Scout is typing…/)).toBeInTheDocument();
    });

    it("ignores a room_error for a different room", async () => {
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      roomsStore.handleFrame({
        type: "room_error",
        room_id: ROOM_B,
        message: "Somebody else's failure.",
        details: "",
        seat_id: null,
      });
      await tick();
      expect(screen.queryByRole("alert")).toBeNull();
    });

    it("shows the speaker-selection notice with a Dismiss that hides it", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      roomsStore.handleFrame(
        turnFrame({
          window_used: 0,
          selector_error: "provider rejected speaker selection: Input blocked.",
        }),
      );
      await tick();
      const alert = screen.getByRole("alert");
      expect(alert).toHaveTextContent("No one picked up this message");
      expect(alert).toHaveTextContent("provider rejected speaker selection: Input blocked.");

      await user.click(within(alert).getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByRole("alert")).toBeNull();
      expect(roomsStore.currentTurn.selectorError).toBeNull();
    });
  });

  describe("Bear #7: room_resync", () => {
    it("clears a stuck active-turn bar after the refetch comes back idle", async () => {
      const user = userEvent.setup();
      let serverTurn: RoomActiveTurn | null = SCOUT_TYPING;
      mockFetch((url) => {
        if (url === "/api/hub/rooms") {
          return jsonResponse({
            rooms: [makeSummary(ROOM_ID, { paused_at_cap: serverTurn !== null })],
          });
        }
        if (url === `/api/hub/rooms/${ROOM_ID}?limit=200`) {
          return jsonResponse(
            detailResponse(
              makeDetail(ROOM_ID, {
                last_seq: 3,
                last_read_seq: 3,
                active_turn: serverTurn,
                window: makeWindow({ window_used: 2, paused_at_cap: serverTurn !== null }),
              }),
              [makeMessage(1), makeMessage(2), makeMessage(3)],
            ),
          );
        }
        if (url.endsWith("/read")) return new Response(null, { status: 204 });
        return jsonResponse({}, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 3");
      expect(screen.getByText(/Scout is typing…/)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();

      // This client fell behind: the turn it still shows ended on the server.
      serverTurn = null;
      roomsStore.handleFrame({ type: "room_resync", missed: 12 });

      await waitFor(() => {
        expect(screen.queryByText(/Scout is typing…/)).toBeNull();
      });
      expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();

      expect(document.querySelector(".room-seat-chip[data-working]")).toBeNull();
      expect(roomsStore.currentTurn.activeTurn).toBeNull();
      expect(roomsStore.resyncing).toBe(false);
      // The transcript survives the refetch, and the composer is released.
      expect(screen.getByRole("list", { name: "Messages" }).querySelectorAll("li")).toHaveLength(3);
      await user.type(screen.getByRole("combobox", { name: /Message/i }), "still there?");
      await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());
      expect(screen.getByRole("list", { name: "Messages" }).querySelectorAll("li")).toHaveLength(3);
    });

    it("replaces a paused room with the server's state after resync", async () => {
      let paused = false;
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, {
          window: makeWindow({ paused_at_cap: paused, window_used: 3 }),
        }),
        messages: [makeMessage(1)],
      }));
      mockFetch((url) => {
        if (url === "/api/hub/rooms") return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}?`)) {
          return jsonResponse(
            detailResponse(
              makeDetail(ROOM_ID, {
                window: makeWindow({ paused_at_cap: paused, window_used: 3 }),
              }),
              [makeMessage(1)],
            ),
          );
        }
        if (url.endsWith("/read")) return new Response(null, { status: 204 });
        return jsonResponse({}, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");
      expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();

      paused = true;
      roomsStore.handleFrame({ type: "room_resync", missed: 1 });
      expect(await screen.findByRole("button", { name: "Continue" })).toBeInTheDocument();
    });

    it("drops to Room not found when the room was deleted while this client was behind", async () => {
      mockFetch((url) => {
        if (url === "/api/hub/rooms") return jsonResponse({ rooms: [] });
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}`)) return jsonResponse({}, 404);
        return jsonResponse({}, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Room not found");

      // Nothing stale remains to render: no header actions, no transcript, no footer.
      expect(screen.queryByRole("switch", { name: "Auto replies" })).toBeNull();
      expect(screen.queryByRole("list", { name: "Messages" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
      expect(roomsStore.currentRoom).toBeNull();
    });
  });

  describe("roster and lifecycle", () => {
    it("adds and removes seats from the drawer and never allows the last seat to be removed", async () => {
      const user = userEvent.setup();
      let detail = makeDetail(ROOM_ID, { roster: [SCOUT] });
      serveRoom(() => ({ room: detail, messages: [makeMessage(1)] }));
      vi.spyOn(roomsStore, "patchRoom").mockImplementation((_id, request) => {
        const roster = [...detail.roster];
        for (const id of request.add_seats ?? []) {
          const seat = CANDIDATES.find((c) => c.seat_id === id);
          if (seat !== undefined && !roster.some((s) => s.seat_id === id)) {
            roster.push({
              seat_id: seat.seat_id,
              kind: seat.kind,
              display_name: seat.display_name,
              role: seat.role,
            });
          }
        }
        detail = {
          ...detail,
          roster: roster.filter((s) => !(request.remove_seats ?? []).includes(s.seat_id)),
        };
        adopt(detail);
        return Promise.resolve(detail);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Roster (1)" }));
      const drawer = await screen.findByRole("dialog", { name: /Room roster/i });
      expect(within(drawer).getByRole("button", { name: "Remove Scout" })).toBeDisabled();
      expect(drawer).toHaveTextContent(/At least 1 active participant is required/);
      // Offline candidates are listed but can't be added.
      expect(within(drawer).getByRole("button", { name: "Add Artie" })).toBeDisabled();

      await user.click(within(drawer).getByRole("button", { name: "Add Planner" }));
      await waitFor(() =>
        expect(within(drawer).getByRole("button", { name: "Remove Planner" })).toBeEnabled(),
      );
      expect(screen.getByRole("button", { name: "Roster (2)" })).toBeInTheDocument();

      await user.click(within(drawer).getByRole("button", { name: "Remove Planner" }));
      await waitFor(() => {
        expect(within(drawer).queryByRole("button", { name: "Remove Planner" })).toBeNull();
      });
      expect(screen.getByRole("button", { name: "Roster (1)" })).toBeInTheDocument();
    });

    it("renames the room and changes its topic through Save", async () => {
      const user = userEvent.setup();
      let detail = makeDetail(ROOM_ID);
      serveRoom(() => ({ room: detail, messages: [makeMessage(1)] }));
      const patches: PatchRoomRequest[] = [];
      vi.spyOn(roomsStore, "patchRoom").mockImplementation((_id, request) => {
        patches.push(request);
        if (request.name !== undefined) {
          detail = {
            ...detail,
            name: request.name,
            topic: request.topic === "" ? null : (request.topic ?? null),
          };
        }
        adopt(detail);
        return Promise.resolve(detail);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Roster (2)" }));
      await screen.findByRole("dialog", { name: /Room roster/i });

      const nameField = screen.getByLabelText("Room name");
      await user.clear(nameField);
      await user.type(nameField, "{Enter}");
      expect(screen.getByRole("alert")).toHaveTextContent("Room name is required.");
      expect(patches).toEqual([]);

      await user.type(nameField, "Design Sync");
      await user.clear(screen.getByLabelText("Topic (optional)"));
      await user.click(screen.getByRole("button", { name: "Save" }));

      await waitFor(() => {
        expect(patches).toEqual([{ name: "Design Sync", topic: "" }]);
      });
      expect(
        await screen.findByRole("heading", { level: 1, name: "Design Sync" }),
      ).toBeInTheDocument();
      expect(roomsStore.currentRoom?.topic).toBeNull();
    });

    it("keeps unsaved name and topic edits when the room updates live while the drawer is open", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({ room: makeDetail(ROOM_ID), messages: [makeMessage(1)] }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Roster (2)" }));
      const drawer = await screen.findByRole("dialog", { name: /Room roster/i });
      await user.clear(within(drawer).getByLabelText("Room name"));
      await user.type(within(drawer).getByLabelText("Room name"), "Draft name");
      await user.clear(within(drawer).getByLabelText("Topic (optional)"));
      await user.type(within(drawer).getByLabelText("Topic (optional)"), "Draft topic");

      // A message arrives, a seat is added, and a turn starts: none of these touch the form.
      roomsStore.handleFrame({
        type: "room_message",
        room_id: ROOM_ID,
        message: makeMessage(2),
        unread_count: 0,
      });
      await tick();
      roomsStore.handleFrame(turnFrame({ active_turn: SCOUT_TYPING }));
      await tick();
      adopt(makeDetail(ROOM_ID, { roster: [SCOUT], active_turn: SCOUT_TYPING }));

      expect(within(drawer).getByLabelText("Room name")).toHaveValue("Draft name");
      expect(within(drawer).getByLabelText("Topic (optional)")).toHaveValue("Draft topic");
    });

    it("discards unsaved name and topic edits when the drawer is closed without saving", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, { topic: "Saved topic" }),
        messages: [makeMessage(1)],
      }));
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Roster (2)" }));
      let drawer = await screen.findByRole("dialog", { name: /Room roster/i });
      await user.type(within(drawer).getByLabelText("Room name"), " Draft");
      await user.clear(within(drawer).getByLabelText("Topic (optional)"));
      await user.type(within(drawer).getByLabelText("Topic (optional)"), "Unsaved");
      await user.keyboard("{Escape}");
      await waitFor(() => {
        expect(screen.queryByRole("dialog")).toBeNull();
      });

      await user.click(screen.getByRole("button", { name: "Roster (2)" }));
      drawer = await screen.findByRole("dialog", { name: /Room roster/i });
      expect(within(drawer).getByLabelText("Room name")).toHaveValue("Architecture Sync");
      expect(within(drawer).getByLabelText("Topic (optional)")).toHaveValue("Saved topic");
    });

    it("starts with an empty composer and no Room A state after switching rooms", async () => {
      const user = userEvent.setup();
      mockFetch((url) => {
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        if (url.endsWith("/read")) return new Response(null, { status: 204 });
        for (const id of [ROOM_ID, ROOM_B]) {
          if (url === `/api/hub/rooms/${id}?limit=200`) {
            return jsonResponse(
              detailResponse(makeDetail(id, { name: id === ROOM_B ? "Room B" : "Room A" }), [
                makeMessage(1, { room_id: id, id: `rmsg_${id}` }),
              ]),
            );
          }
        }
        return jsonResponse({}, 404);
      });
      let uploadSignal: AbortSignal | undefined;
      vi.spyOn(roomsStore, "uploadAttachment").mockImplementation((_file, _name, options) => {
        uploadSignal = options?.signal;
        return new Promise(() => {});
      });
      const postSpy = vi.spyOn(roomsStore, "postMessage").mockImplementation(() => {
        roomsStore.error = "Couldn't send the message. Hub said no.";
        return Promise.resolve(null);
      });
      const { rerender } = render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByRole("heading", { level: 1, name: "Room A" });

      // Room A: a draft, a failed post, and an upload still in flight.
      const boxA = screen.getByRole("combobox", { name: /Message Room A/ });
      await user.type(boxA, "draft for A{Enter}");
      expect(await screen.findByRole("alert")).toHaveTextContent(/Hub said no/);
      expect(boxA).toHaveValue("draft for A");
      await user.upload(
        document.querySelector<HTMLInputElement>('input[type="file"]') as HTMLInputElement,
        new File(["data"], "pending.txt", { type: "text/plain" }),
      );
      await waitFor(() => {
        expect(uploadSignal).toBeDefined();
      });
      expect(uploadSignal?.aborted).toBe(false);
      expect(screen.getByRole("list", { name: "Attached files" })).toHaveTextContent("pending.txt");

      await rerender({ room: ROOM_B, tab: "active" });
      await screen.findByRole("heading", { level: 1, name: "Room B" });

      expect(screen.getByRole("combobox", { name: /Message Room B/ })).toHaveValue("");
      expect(screen.queryByRole("alert")).toBeNull();
      expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
      expect(screen.queryByRole("button", { name: /Try again/ })).toBeNull();
      // The upload Room A started didn't ride along.
      expect(uploadSignal?.aborted).toBe(true);
      expect(postSpy).toHaveBeenCalledTimes(1);
    });

    it("archives with confirmation, then reopens", async () => {
      const user = userEvent.setup();
      let status: RoomDetail["status"] = "active";
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, {
          status,
          archived_at: status === "archived" ? "2026-11-14T11:00:00Z" : null,
        }),
        messages: [makeMessage(1)],
      }));
      vi.spyOn(roomsStore, "archiveRoom").mockImplementation(() => {
        status = "archived";
        const archived = makeDetail(ROOM_ID, { status, archived_at: "2026-11-14T11:00:00Z" });
        adopt(archived);
        return Promise.resolve(detailResponse(archived, [makeMessage(1)]));
      });
      vi.spyOn(roomsStore, "reopenRoom").mockImplementation(() => {
        status = "active";
        const reopened = makeDetail(ROOM_ID);
        adopt(reopened);
        return Promise.resolve(reopened);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Archive room" }));
      const confirm = await screen.findByRole("alertdialog");
      expect(confirm).toHaveTextContent("Architecture Sync");
      await user.click(within(confirm).getByRole("button", { name: "Archive room" }));

      await waitFor(() => expect(screen.getByText("Archived")).toBeInTheDocument());
      expect(screen.getByRole("textbox", { name: /Message/i })).toBeDisabled();
      expect(screen.getByText("This meeting room is archived and read-only.")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Archive room" })).toBeNull();

      // Header and composer both offer Reopen.
      const reopenButtons = screen.getAllByRole("button", { name: "Reopen room" });
      expect(reopenButtons).toHaveLength(2);
      await user.click(reopenButtons[0] as HTMLElement);
      await waitFor(() => expect(screen.getByRole("combobox", { name: /Message/i })).toBeEnabled());
      expect(screen.getByRole("button", { name: "Archive room" })).toBeInTheDocument();
    });

    it("deletes with confirmation and returns to the list on the matching tab", async () => {
      const user = userEvent.setup();
      serveRoom(() => ({
        room: makeDetail(ROOM_ID, { status: "archived", archived_at: "2026-11-14T11:00:00Z" }),
        messages: [makeMessage(1)],
      }));
      const deleteSpy = vi.spyOn(roomsStore, "deleteRoom").mockResolvedValue(true);
      const openPlace = vi.spyOn(router, "openPlace").mockResolvedValue(true);
      render(RoomsPlace, { room: ROOM_ID, tab: "archived" });
      await screen.findByText("Message 1");

      await user.click(screen.getByRole("button", { name: "Delete" }));
      const confirm = await screen.findByRole("alertdialog");
      expect(confirm).toHaveTextContent("permanently removes the room and its transcript");
      await user.click(within(confirm).getByRole("button", { name: "Cancel" }));
      expect(deleteSpy).not.toHaveBeenCalled();

      await user.click(screen.getByRole("button", { name: "Delete" }));
      await user.click(
        within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Delete room" }),
      );
      await waitFor(() => {
        expect(deleteSpy).toHaveBeenCalledWith(ROOM_ID);
        expect(openPlace).toHaveBeenCalledWith({ kind: "rooms", room: null, tab: "archived" });
      });
    });

    it("closes open overlays when switching rooms and aborts an in-flight upload on unmount", async () => {
      const user = userEvent.setup();
      mockFetch((url) => {
        if (url.startsWith(`/api/hub/rooms/${ROOM_ID}?`)) {
          return jsonResponse(detailResponse(makeDetail(ROOM_ID), [makeMessage(1)]));
        }
        if (url.startsWith(`/api/hub/rooms/${ROOM_B}?`)) {
          return jsonResponse(
            detailResponse(makeDetail(ROOM_B, { name: "Room B", roster: [SCOUT] }), [
              makeMessage(1, { room_id: ROOM_B, id: "rmsg_b1" }),
            ]),
          );
        }
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        return jsonResponse({}, 404);
      });
      let uploadSignal: AbortSignal | undefined;
      vi.spyOn(roomsStore, "uploadAttachment").mockImplementation((_file, _name, options) => {
        uploadSignal = options?.signal;
        return new Promise(() => {});
      });
      const { rerender, unmount } = render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      await screen.findByText("Message 1");
      await user.click(screen.getByRole("button", { name: /Roster/ }));
      expect(await screen.findByRole("dialog", { name: /Room roster/i })).toBeInTheDocument();

      await rerender({ room: ROOM_B, tab: "active" });
      expect(await screen.findByRole("heading", { level: 1, name: "Room B" })).toBeInTheDocument();
      expect(screen.queryByRole("dialog", { name: /Room roster/i })).toBeNull();

      const input = document.querySelector<HTMLInputElement>('input[type="file"]');
      await user.upload(
        input as HTMLInputElement,
        new File(["data"], "pending.txt", { type: "text/plain" }),
      );
      expect(uploadSignal?.aborted).toBe(false);

      unmount();
      expect(uploadSignal?.aborted).toBe(true);
      expect(roomsStore.viewingRoomId).toBeNull();
    });
  });

  describe("minutes and capture notes (PR 2)", () => {
    const divider = (seq: number, sharedPath: string): RoomMessage =>
      makeMessage(seq, {
        kind: "system",
        seat_id: null,
        author_name: "System",
        seat_kind: null,
        content: `Notes captured — saved to \`${sharedPath}\`.`,
      });

    const meeting1: RoomMeetingRecord = {
      id: "rmtg_01jcv8m9000001",
      start_seq: 1,
      end_seq: 2,
      divider_seq: 3,
      shared_path: "team/minutes/2026-11-14-architecture-sync.md",
      inbox_ref: "scout/user/min-1",
      created_at: "2026-11-14T10:06:00Z",
      updated_at: "2026-11-14T10:06:00Z",
    };

    const meeting2: RoomMeetingRecord = {
      id: "rmtg_01jcv8m9000002",
      start_seq: 4,
      end_seq: 5,
      divider_seq: 6,
      shared_path: "team/minutes/2026-11-14-architecture-sync-2.md",
      inbox_ref: "scout/user/min-2",
      created_at: "2026-11-14T10:20:00Z",
      updated_at: "2026-11-14T10:20:00Z",
    };

    it("captures notes on an active room, disables Capture notes when caught up, and opens divider & earlier meeting files", async () => {
      const user = userEvent.setup();
      const before: RoomDetailResponse = {
        room: makeDetail(ROOM_ID, {
          last_seq: 5,
          last_read_seq: 5,
          last_captured_seq: 3,
          meetings: [meeting1],
          minutes: {
            shared_path: meeting1.shared_path,
            archived_at_seq: 3,
            inbox_ref: meeting1.inbox_ref,
            updated_at: meeting1.updated_at,
          },
        }),
        messages: [
          makeMessage(1),
          makeMessage(2),
          divider(3, meeting1.shared_path),
          makeMessage(4),
          makeMessage(5),
        ],
        minutes_markdown: "# Slice 1",
      };
      const after: RoomDetailResponse = {
        room: makeDetail(ROOM_ID, {
          last_seq: 6,
          last_read_seq: 6,
          last_captured_seq: 6,
          meetings: [meeting1, meeting2],
          minutes: {
            shared_path: meeting2.shared_path,
            archived_at_seq: 6,
            inbox_ref: meeting2.inbox_ref,
            updated_at: meeting2.updated_at,
          },
        }),
        messages: [
          makeMessage(1),
          makeMessage(2),
          divider(3, meeting1.shared_path),
          makeMessage(4),
          makeMessage(5),
          divider(6, meeting2.shared_path),
        ],
        minutes_markdown: "# Slice 2",
      };

      const captureRequests: Record<string, unknown>[] = [];
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
          return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
        }
        if (
          url === `/api/hub/rooms/${ROOM_ID}?limit=200` &&
          (!init?.method || init.method === "GET")
        ) {
          return jsonResponse(before);
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/capture-notes` && init?.method === "POST") {
          captureRequests.push(body(init));
          return jsonResponse(after);
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
        if (url === "/api/hub/rooms/candidates") return jsonResponse({ candidates: CANDIDATES });
        return jsonResponse({ error: "not found" }, 404);
      });
      const openPanel = vi.spyOn(router, "openPanel").mockResolvedValue(true);
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      const captureBtn = await screen.findByRole("button", { name: "Capture notes" });
      expect(captureBtn).toBeEnabled();

      // An active room starts collapsed; the card and its file link are present.
      const toggle = screen.getByRole("button", { name: "Meeting minutes" });
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      await user.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      await waitFor(() => expect(screen.getByText("Slice 1")).toBeVisible());

      // The divider's inline Open notes button opens that slice in the file panel.
      const openNotesBefore = screen.getAllByRole("button", { name: "Open notes" });
      expect(openNotesBefore).toHaveLength(1);
      await user.click(openNotesBefore[0] as HTMLElement);
      expect(openPanel).toHaveBeenCalledWith({
        kind: "file",
        path: "minutes/2026-11-14-architecture-sync.md",
        agent: null,
      });

      // Capture notes: one POST with mode "new"; the room adopts the answer.
      await user.click(captureBtn);
      await waitFor(() => {
        expect(captureRequests).toEqual([{ mode: "new" }]);
        expect(screen.getByRole("button", { name: "Capture notes" })).toBeDisabled();
      });
      expect(roomsStore.currentRoom?.meetings).toEqual([meeting1, meeting2]);
      expect(roomsStore.messages.map((m) => m.seq)).toEqual([1, 2, 3, 4, 5, 6]);
      expect(screen.getByRole("button", { name: "Archive room" })).toBeEnabled();
      await waitFor(() => expect(screen.getByText("Slice 2")).toBeVisible());

      // Both dividers now carry Open notes, and the earlier slice is listed.
      expect(screen.getAllByRole("button", { name: "Open notes" })).toHaveLength(2);
      const earlierList = screen.getByRole("list", { name: "Earlier captured notes" });
      expect(earlierList).toHaveTextContent("2026-11-14-architecture-sync.md");
      expect(earlierList).not.toHaveTextContent("architecture-sync-2.md");
      await user.click(screen.getByRole("button", { name: "2026-11-14-architecture-sync.md" }));
      expect(openPanel).toHaveBeenLastCalledWith({
        kind: "file",
        path: "minutes/2026-11-14-architecture-sync.md",
        agent: null,
      });

      // The latest slice opens through Open minutes file.
      await user.click(screen.getByRole("button", { name: "Open minutes file" }));
      expect(openPanel).toHaveBeenLastCalledWith({
        kind: "file",
        path: "minutes/2026-11-14-architecture-sync-2.md",
        agent: null,
      });
    });

    it("expands the minutes card on an archived room, keeps it collapsed on an active one, and shows no card without minutes", async () => {
      const user = userEvent.setup();
      const archived = makeDetail(ROOM_ID, {
        status: "archived",
        archived_at: "2026-11-14T10:30:00Z",
        last_captured_seq: 2,
        minutes: {
          shared_path: "team/minutes/2026-11-14-architecture-sync.md",
          archived_at_seq: 2,
          inbox_ref: null,
          updated_at: "2026-11-14T10:30:00Z",
        },
      });
      let showMinutes = true;
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
          return jsonResponse({
            rooms: [makeSummary(ROOM_ID, showMinutes ? { status: "archived" } : {})],
          });
        }
        if (
          url === `/api/hub/rooms/${ROOM_ID}?limit=200` &&
          (!init?.method || init.method === "GET")
        ) {
          const room = showMinutes
            ? archived
            : makeDetail(ROOM_ID, {
                last_seq: 3,
                last_read_seq: 3,
                meetings: [meeting1],
                last_captured_seq: 3,
                minutes: {
                  shared_path: meeting1.shared_path,
                  archived_at_seq: 3,
                  inbox_ref: meeting1.inbox_ref,
                  updated_at: meeting1.updated_at,
                },
              });
          const messages = showMinutes
            ? [makeMessage(1), makeMessage(2)]
            : [makeMessage(1), makeMessage(2), divider(3, meeting1.shared_path)];
          return jsonResponse({
            ...detailResponse(room, messages),
            minutes_markdown: "# Architecture Sync\n\nSummary body.",
          });
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
        return jsonResponse({ error: "not found" }, 404);
      });
      const openPanel = vi.spyOn(router, "openPanel").mockResolvedValue(true);
      const { unmount } = render(RoomsPlace, { room: ROOM_ID, tab: "archived" });

      // Archived: expanded by default, no Capture notes button.
      const toggle = await screen.findByRole("button", { name: "Meeting minutes" });
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      expect(screen.queryByRole("button", { name: "Capture notes" })).toBeNull();
      await user.click(screen.getByRole("button", { name: "Open minutes file" }));
      expect(openPanel).toHaveBeenCalledWith({
        kind: "file",
        path: "minutes/2026-11-14-architecture-sync.md",
        agent: null,
      });
      await user.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      unmount();
      resetRoomsStore();

      // Active with one earlier capture: collapsed until clicked; Capture notes disabled (caught up).
      showMinutes = false;
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });
      const activeToggle = await screen.findByRole("button", { name: "Meeting minutes" });
      expect(activeToggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.getByRole("button", { name: "Capture notes" })).toBeDisabled();
      expect(screen.queryByRole("list", { name: "Earlier captured notes" })).toBeNull();
    });

    it("surfaces a failed capture as a dismissible banner and re-enables the button", async () => {
      const user = userEvent.setup();
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
          return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
        }
        if (
          url === `/api/hub/rooms/${ROOM_ID}?limit=200` &&
          (!init?.method || init.method === "GET")
        ) {
          return jsonResponse(detailResponse(makeDetail(ROOM_ID), [makeMessage(1)]));
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/capture-notes` && init?.method === "POST") {
          return jsonResponse(
            { error: "no new messages to capture since last meeting notes" },
            409,
          );
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
        return jsonResponse({ error: "not found" }, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "active" });

      const captureBtn = await screen.findByRole("button", { name: "Capture notes" });
      await user.click(captureBtn);
      await waitFor(() => {
        expect(screen.getAllByRole("alert").length).toBeGreaterThan(0);
      });
      expect(screen.getAllByRole("alert").at(-1)).toHaveTextContent(
        /no new messages to capture since last meeting notes/i,
      );
      expect(screen.getByRole("button", { name: "Capture notes" })).toBeEnabled();

      await user.click(screen.getByRole("button", { name: "Dismiss" }));
      await waitFor(() => {
        expect(screen.queryByRole("alert")).toBeNull();
      });
      expect(roomsStore.error).toBeNull();

      // No minutes were written, so there is still no card.
      expect(screen.queryByRole("button", { name: "Meeting minutes" })).toBeNull();
    });

    it("omits the collapsible toggle when minutes_markdown is null but a minutes file path exists", async () => {
      const archivedWithMissingCache = makeDetail(ROOM_ID, {
        status: "archived",
        archived_at: "2026-11-14T10:15:00Z",
        last_seq: 2,
        last_read_seq: 2,
        last_captured_seq: 2,
        meetings: [meeting1],
        minutes: {
          shared_path: meeting1.shared_path,
          archived_at_seq: 2,
          inbox_ref: meeting1.inbox_ref,
          updated_at: meeting1.updated_at,
        },
      });
      mockFetch((url, init) => {
        if (url === "/api/hub/rooms" && (!init?.method || init.method === "GET")) {
          return jsonResponse({ rooms: [makeSummary(ROOM_ID, { status: "archived" })] });
        }
        if (
          url === `/api/hub/rooms/${ROOM_ID}?limit=200` &&
          (!init?.method || init.method === "GET")
        ) {
          return jsonResponse(
            detailResponse(archivedWithMissingCache, [makeMessage(1), makeMessage(2)]),
          );
        }
        if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
        return jsonResponse({ error: "not found" }, 404);
      });
      render(RoomsPlace, { room: ROOM_ID, tab: "archived" });

      expect(await screen.findByRole("button", { name: "Open minutes file" })).toBeInTheDocument();
      // No body is rendered when minutes_markdown is null, so there must be no dangling aria-controls toggle.
      expect(screen.queryByRole("button", { name: "Meeting minutes" })).toBeNull();
      expect(screen.getByText("Meeting minutes")).toBeInTheDocument();
    });
  });
});

describe("RoomsPlace (PR 3)", () => {
  const SLOANE: RoomSeat = {
    seat_id: "a2a:ventures/sloane",
    kind: "sibling_a2a",
    display_name: "Sloane",
    role: "Ventures CEO",
    instance: "ventures",
  };
  const WEATHER: RoomSeat = {
    seat_id: "a2a:weather-bot",
    kind: "external_a2a",
    display_name: "Weather Bot",
    role: null,
  };
  const A2A_CANDIDATES: RoomRosterCandidate[] = [
    ...CANDIDATES,
    { ...SLOANE, online: true },
    {
      seat_id: "a2a:ventures/holly",
      kind: "sibling_a2a",
      display_name: "Holly",
      role: "Safety",
      instance: "ventures",
      online: false,
    },
    { ...WEATHER, online: true },
    {
      seat_id: "a2a:research-assistant",
      kind: "external_a2a",
      display_name: "Research Assistant",
      role: "Papers",
      online: false,
    },
  ];

  function mixedDetail(overrides: Partial<RoomDetail> = {}): RoomDetail {
    return makeDetail(ROOM_ID, {
      roster: [SCOUT, SLOANE, WEATHER],
      historical_participants: [SCOUT.seat_id, SLOANE.seat_id, WEATHER.seat_id],
      ...overrides,
    });
  }

  function mixedMessages(): RoomMessage[] {
    return [
      makeMessage(1),
      makeMessage(2, {
        seat_id: SLOANE.seat_id,
        author_name: "Sloane",
        seat_kind: "sibling_a2a",
        content: "From the ventures hub",
      }),
      makeMessage(3, {
        seat_id: WEATHER.seat_id,
        author_name: "Weather Bot",
        seat_kind: "external_a2a",
        content: "Sunny, 72",
      }),
    ];
  }

  it("pins and unpins an active room through PATCH /api/hub/rooms/{id} with { pinned }", async () => {
    const user = userEvent.setup();
    let detail = makeDetail(ROOM_ID, { pinned: false });
    const patches: { url: string; method: string | undefined; body: unknown }[] = [];
    mockFetch((url, init) => {
      if (url === `/api/hub/rooms/${ROOM_ID}` && init?.method === "PATCH") {
        patches.push({ url, method: init.method, body: body(init) });
        if (typeof body(init).pinned === "boolean") {
          detail = { ...detail, pinned: body(init).pinned === true };
        }
        return jsonResponse(detail);
      }
      if (url === `/api/hub/rooms/${ROOM_ID}?limit=200`) {
        return jsonResponse(detailResponse(detail, [makeMessage(1)]));
      }
      if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
      if (url === "/api/hub/rooms/candidates") {
        return jsonResponse({ candidates: CANDIDATES });
      }
      return jsonResponse({ error: "not found" }, 404);
    });
    render(RoomsPlace, { room: ROOM_ID, tab: "active" });
    await screen.findByText("Message 1");

    const pin = screen.getByRole("button", { name: "Pin" });
    expect(pin).toHaveAttribute("aria-pressed", "false");
    await user.click(pin);
    const unpin = await screen.findByRole("button", { name: "Unpin" });
    expect(unpin).toHaveAttribute("aria-pressed", "true");
    expect(patches).toEqual([
      { url: `/api/hub/rooms/${ROOM_ID}`, method: "PATCH", body: { pinned: true } },
    ]);
    expect(roomsStore.pinnedRooms.map((room) => room.id)).toEqual([ROOM_ID]);
    expect(screen.queryByRole("alert")).toBeNull();

    await user.click(unpin);
    await screen.findByRole("button", { name: "Pin" });
    expect(patches[1]?.body).toEqual({ pinned: false });
    expect(roomsStore.pinnedRooms).toEqual([]);
  });

  it("offers no Pin button on an archived room", async () => {
    serveRoom(() => ({
      room: makeDetail(ROOM_ID, {
        status: "archived",
        archived_at: "2026-11-14T11:00:00Z",
        pinned: true,
      }),
      messages: [makeMessage(1)],
    }));
    render(RoomsPlace, { room: ROOM_ID, tab: "archived" });
    await screen.findByText("Message 1");
    expect(screen.queryByRole("button", { name: "Pin" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Unpin" })).toBeNull();
  });

  it("badges sibling and external seats on roster chips, message authors, and mentions, and notes the external seat", async () => {
    const user = userEvent.setup();
    mockFetch((url, init) => {
      if (
        url === `/api/hub/rooms/${ROOM_ID}?limit=200` &&
        (!init?.method || init.method === "GET")
      ) {
        return jsonResponse(detailResponse(mixedDetail(), mixedMessages()));
      }
      if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
      if (url === "/api/hub/rooms/candidates") {
        return jsonResponse({ candidates: A2A_CANDIDATES });
      }
      return jsonResponse({ error: "not found" }, 404);
    });
    render(RoomsPlace, { room: ROOM_ID, tab: "active" });
    await screen.findByText("Sunny, 72");

    // Roster chips: the sibling wears its hub instance, the external seat wears EXT A2A.
    const chips = screen.getByRole("list", { name: "Room participants" });
    const sloaneChip = within(chips)
      .getByText(/Sloane/, { selector: ".roster-name, .room-seat-name" })
      .closest("li");
    expect(sloaneChip).toHaveTextContent("ventures");
    const weatherChip = within(chips)
      .getByText(/Weather Bot/, { selector: ".roster-name, .room-seat-name" })
      .closest("li");
    expect(weatherChip).toHaveTextContent("EXT A2A");
    expect(
      within(chips).getByText(/Scout/, { selector: ".roster-name, .room-seat-name" }).closest("li"),
    ).not.toHaveTextContent("EXT A2A");

    // An external seat is called out once, above the transcript, outside it.
    expect(screen.getByRole("note")).toHaveTextContent(/external agent/i);

    // Message authors carry the same badges; a local author carries none.
    const author = (name: string): HTMLElement =>
      screen.getByText(name, { selector: ".room-agent-author" });
    expect(author("Sloane").closest("header")).toHaveTextContent("ventures");
    expect(author("Weather Bot").closest("header")).toHaveTextContent("EXT A2A");
    expect(author("Scout").closest("header")).not.toHaveTextContent("EXT A2A");

    // Composer mentions: leaf-slug tokens, badged by kind.
    const box = screen.getByRole("combobox", { name: /Message Architecture Sync/ });
    await user.type(box, "@");
    const listbox = await screen.findByRole("listbox", { name: /Mention participant/i });
    expect(within(listbox).getByRole("option", { name: /@sloane/ })).toHaveTextContent("ventures");
    expect(within(listbox).getByRole("option", { name: /@weather-bot/ })).toHaveTextContent(
      "EXT A2A",
    );
    expect(within(listbox).getByRole("option", { name: /@scout/ })).not.toHaveTextContent(
      "EXT A2A",
    );
    await user.click(within(listbox).getByRole("option", { name: /@sloane/ }));
    expect(box).toHaveValue("@sloane ");

    // The roster drawer badges seated and addable seats alike, online or not.
    await user.click(screen.getByRole("button", { name: "Roster (3)" }));
    const drawer = await screen.findByRole("dialog", { name: /Room roster/i });
    const seated = within(drawer).getByRole("region", { name: "Active roster" });
    expect(
      within(seated)
        .getByText(/Sloane/, { selector: ".roster-name, .room-seat-name" })
        .closest("li"),
    ).toHaveTextContent("ventures");
    expect(
      within(seated)
        .getByText(/Weather Bot/, { selector: ".roster-name, .room-seat-name" })
        .closest("li"),
    ).toHaveTextContent("EXT A2A");
    const addable = within(drawer).getByRole("region", { name: "Add participants" });
    expect(
      within(addable)
        .getByText(/Holly/, { selector: ".roster-name, .room-seat-name" })
        .closest("li"),
    ).toHaveTextContent("ventures");
    expect(
      within(addable)
        .getByText(/Holly/, { selector: ".roster-name, .room-seat-name" })
        .closest("li"),
    ).toHaveTextContent("offline");
    expect(
      within(addable)
        .getByText(/Research Assistant/, { selector: ".roster-name, .room-seat-name" })
        .closest("li"),
    ).toHaveTextContent("EXT A2A");
    expect(within(addable).getByRole("button", { name: "Add Holly" })).toBeDisabled();
    await user.click(within(drawer).getByRole("button", { name: "Done" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /Room roster/i })).toBeNull();
    });
  });

  it("badges sibling and external candidates in New room, with a clean loading state while they load", async () => {
    const user = userEvent.setup();
    let resolveCandidates: ((res: Response) => void) | undefined;
    let candidatesDelay = true;
    mockFetch((url) => {
      if (url === "/api/hub/rooms") return jsonResponse({ rooms: [] });
      if (url === "/api/hub/rooms/candidates") {
        if (candidatesDelay) {
          return new Promise<Response>((resolve) => {
            resolveCandidates = resolve;
          });
        }
        return jsonResponse({ candidates: A2A_CANDIDATES });
      }
      return jsonResponse({ error: "not found" }, 404);
    });
    render(RoomsPlace, { room: null, tab: "active" });
    expect(await screen.findByText("No active meeting rooms")).toBeInTheDocument();
    await user.click(screen.getAllByRole("button", { name: "New room" })[0] as HTMLElement);

    // The dialog opens at once; the picker says it's loading rather than "nothing available".
    const dialog = await screen.findByRole("dialog", { name: "New room" });
    expect(within(dialog).getByRole("status")).toHaveTextContent(/Loading participants/i);
    expect(dialog).not.toHaveTextContent(/No running agents available/i);

    resolveCandidates?.(jsonResponse({ candidates: A2A_CANDIDATES }));
    const sloaneRow = await within(dialog).findByRole("checkbox", { name: /Sloane/ });
    expect(sloaneRow.closest("label")).toHaveTextContent("ventures");
    expect(sloaneRow.closest("label")).not.toHaveTextContent("offline");
    const weatherRow = within(dialog).getByRole("checkbox", { name: /Weather Bot/ });
    expect(weatherRow.closest("label")).toHaveTextContent("EXT A2A");
    const hollyRow = within(dialog).getByRole("checkbox", { name: /Holly/ });
    expect(hollyRow.closest("label")).toHaveTextContent("ventures");
    expect(hollyRow.closest("label")).toHaveTextContent("offline");
    expect(hollyRow).toBeDisabled();
    expect(
      within(dialog)
        .getByRole("checkbox", { name: /Research Assistant/ })
        .closest("label"),
    ).toHaveTextContent("EXT A2A");
    // A local seat wears no badge.
    expect(
      within(dialog).getByRole("checkbox", { name: /Scout/ }).closest("label"),
    ).not.toHaveTextContent("EXT A2A");
    expect(within(dialog).queryByRole("status")).toBeNull();
    // A new room is not pinned unless the user says so.
    expect(within(dialog).getByRole("switch", { name: "Pin to sidebar" })).toHaveAttribute(
      "aria-checked",
      "false",
    );

    // The roster drawer loads its candidates the same way.
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    candidatesDelay = false;
    mockFetch((url) => {
      if (url === "/api/hub/rooms/candidates") {
        return new Promise<Response>((resolve) => {
          resolveCandidates = resolve;
        });
      }
      if (url === `/api/hub/rooms/${ROOM_ID}?limit=200`) {
        return jsonResponse(detailResponse(mixedDetail(), mixedMessages()));
      }
      if (url === `/api/hub/rooms/${ROOM_ID}/read`) return new Response(null, { status: 204 });
      if (url === "/api/hub/rooms") return jsonResponse({ rooms: [makeSummary(ROOM_ID)] });
      return jsonResponse({ error: "not found" }, 404);
    });
    roomsStore.candidates = [];
    await router.openPlace({ kind: "rooms", room: ROOM_ID, tab: "active" });
    const { unmount } = render(RoomsPlace, { room: ROOM_ID, tab: "active" });
    await screen.findByText("Sunny, 72");
    await user.click(screen.getByRole("button", { name: "Roster (3)" }));
    const drawer = await screen.findByRole("dialog", { name: /Room roster/i });
    expect(within(drawer).getByRole("status")).toHaveTextContent(/Loading participants/i);
    expect(drawer).not.toHaveTextContent(/All eligible agents are already on this roster/);
    resolveCandidates?.(jsonResponse({ candidates: A2A_CANDIDATES }));
    await waitFor(() => {
      expect(within(drawer).queryByRole("status")).toBeNull();
    });
    unmount();
  });
});
