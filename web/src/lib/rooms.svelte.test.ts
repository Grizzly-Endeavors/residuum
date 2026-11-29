import { afterEach, describe, expect, it, vi, type Mock } from "vitest";
import { waitFor } from "../test/wait";
import { RoomsStore, type RoomTurnStateSnapshot } from "./rooms.svelte";
import type {
  RoomDetail,
  RoomDetailResponse,
  RoomMeetingRecord,
  RoomMessage,
  RoomRosterCandidate,
  RoomSeat,
  RoomSummary,
} from "./hub-types";

function jsonResponse(body: unknown, status = 200): Response {
  return Response.json(body, { status });
}

const ROOM = "room_01jcv8k9m2p4q7";
const OTHER = "room_01jcv8k9m2p4q8";

const SEAT_SCOUT: RoomSeat = {
  seat_id: "agent:scout",
  kind: "local",
  display_name: "Scout",
  role: "Researcher",
};

const SEAT_ANALYST: RoomSeat = {
  seat_id: "agent:analyst",
  kind: "local",
  display_name: "Analyst",
  role: "Data analyst",
};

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
    roster: [SEAT_SCOUT, SEAT_ANALYST],
    last_seq: 2,
    unread_count: 0,
    paused_at_cap: false,
    minutes_shared_path: null,
    pinned: false,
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
    roster: [SEAT_SCOUT, SEAT_ANALYST],
    historical_participants: ["agent:scout", "agent:analyst"],
    last_seq: 2,
    last_read_seq: 2,
    unread_count: 0,
    window: {
      roster_size_at_start: 2,
      window_cap: 3,
      window_used: 1,
      per_seat_used: { "agent:scout": 1 },
      queued_seats: [],
      paused_at_cap: false,
      evaluated_seq: 2,
      selector_error: null,
    },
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
    room_id: ROOM,
    kind: "agent",
    seat_id: "agent:scout",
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

/** The JSON body a mocked request sent. */
function sentBody(init: RequestInit | undefined): Record<string, unknown> {
  return JSON.parse(typeof init?.body === "string" ? init.body : "{}") as Record<string, unknown>;
}

const ACTIVE_TURN = {
  seat_id: "agent:analyst",
  display_name: "Analyst",
  seat_kind: "local",
  started_at: "2026-11-14T10:10:00Z",
  tool_status: "Reading workspace",
} as const;

/** A turn-state snapshot with a live turn, for seeding state a resync must clear. */
const LIVE_TURN = {
  activeTurn: ACTIVE_TURN,
  queuedSeatIds: ["agent:scout"],
  pausedAtCap: false,
  windowUsed: 1,
  windowCap: 3,
  selectorError: null,
} satisfies RoomTurnStateSnapshot;

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("RoomsStore", () => {
  it("loads the room list and derives active, archived, and unread totals", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (url === "/api/hub/rooms") {
          return Promise.resolve(
            jsonResponse({
              rooms: [
                makeSummary(ROOM, { updated_at: "2026-11-14T12:00:00Z", unread_count: 2 }),
                makeSummary(OTHER, {
                  name: "Retrospective",
                  status: "archived",
                  archived_at: "2026-11-14T09:00:00Z",
                  updated_at: "2026-11-14T09:00:00Z",
                  unread_count: 5,
                }),
              ],
            }),
          );
        }
        return Promise.resolve(new Response("not found", { status: 404 }));
      }),
    );

    const store = new RoomsStore();
    await store.refreshList();

    expect(store.rooms.map((r) => r.id)).toEqual([ROOM, OTHER]);
    expect(store.activeRooms.map((r) => r.id)).toEqual([ROOM]);
    expect(store.archivedRooms.map((r) => r.id)).toEqual([OTHER]);
    // Archived rooms never count toward the badge.
    expect(store.unreadTotal).toBe(2);
    expect(store.loaded).toBe(true);
    expect(store.error).toBeNull();
  });

  it("loads eligible local roster candidates", async () => {
    const candidates: RoomRosterCandidate[] = [
      {
        seat_id: "agent:scout",
        kind: "local",
        display_name: "Scout",
        role: "Researcher",
        online: true,
      },
    ];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) =>
        url === "/api/hub/rooms/candidates"
          ? Promise.resolve(jsonResponse({ candidates }))
          : Promise.resolve(new Response("not found", { status: 404 })),
      ),
    );

    const store = new RoomsStore();
    await store.refreshCandidates();
    expect(store.candidates).toEqual(candidates);
  });

  it("an older, slower refreshCandidates() never overwrites a newer one", async () => {
    const slow: RoomRosterCandidate[] = [
      {
        seat_id: "a2a:slow/agent",
        kind: "sibling_a2a",
        display_name: "Slow",
        role: null,
        instance: "slow",
        online: true,
      },
    ];
    const fast: RoomRosterCandidate[] = [
      {
        seat_id: "agent:scout",
        kind: "local",
        display_name: "Scout",
        role: "Researcher",
        online: true,
      },
    ];
    let releaseSlow: (() => void) | undefined;
    const slowGate = new Promise<void>((resolve) => {
      releaseSlow = resolve;
    });
    let call = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (url !== "/api/hub/rooms/candidates") {
          return Promise.resolve(new Response("not found", { status: 404 }));
        }
        call += 1;
        if (call === 1) {
          return slowGate.then(() => jsonResponse({ candidates: slow }));
        }
        return Promise.resolve(jsonResponse({ candidates: fast }));
      }),
    );

    const store = new RoomsStore();
    const older = store.refreshCandidates();
    // The newer call starts (and here finishes) while the older one is still in flight.
    const newer = store.refreshCandidates();
    await newer;
    expect(store.candidates).toEqual(fast);
    expect(store.candidatesLoading).toBe(false);

    // The older response lands last: it must not overwrite the newer result
    // nor flip any loading state.
    releaseSlow?.();
    await older;
    expect(store.candidates).toEqual(fast);
    expect(store.candidatesLoading).toBe(false);
    expect(store.error).toBeNull();
  });

  it("an older refreshCandidates() cannot clear the loading flag of a newer in-flight call", async () => {
    let releaseFirst: (() => void) | undefined;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    let releaseSecond: (() => void) | undefined;
    const secondGate = new Promise<void>((resolve) => {
      releaseSecond = resolve;
    });
    let call = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (url !== "/api/hub/rooms/candidates") {
          return Promise.resolve(new Response("not found", { status: 404 }));
        }
        call += 1;
        const gate = call === 1 ? firstGate : secondGate;
        return gate.then(() => jsonResponse({ candidates: [] }));
      }),
    );

    const store = new RoomsStore();
    const older = store.refreshCandidates();
    const newer = store.refreshCandidates();
    expect(store.candidatesLoading).toBe(true);

    // The older call finishes first while the newer one is still loading.
    releaseFirst?.();
    await older;
    expect(store.candidatesLoading).toBe(true);

    releaseSecond?.();
    await newer;
    expect(store.candidatesLoading).toBe(false);
  });

  it("opens a room and loads older messages", async () => {
    const fetchMock = vi.fn((url: string) => {
      if (url === `/api/hub/rooms/${ROOM}?limit=200`) {
        return Promise.resolve(
          jsonResponse(
            detailResponse(makeDetail(ROOM, { last_seq: 5 }), [
              makeMessage(3),
              makeMessage(4),
              makeMessage(5),
            ]),
          ),
        );
      }
      if (url === `/api/hub/rooms/${ROOM}?limit=200&before_seq=3`) {
        return Promise.resolve(
          jsonResponse(
            detailResponse(makeDetail(ROOM, { last_seq: 5 }), [makeMessage(1), makeMessage(2)]),
          ),
        );
      }
      return Promise.resolve(new Response("not found", { status: 404 }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    await store.openRoom(ROOM);
    expect(store.currentRoom?.id).toBe(ROOM);
    expect(store.messages.map((m) => m.seq)).toEqual([3, 4, 5]);
    expect(store.hasMoreMessages).toBe(true);

    await store.loadOlderMessages();
    expect(store.messages.map((m) => m.seq)).toEqual([1, 2, 3, 4, 5]);
    expect(store.hasMoreMessages).toBe(false);
  });

  it("handles room_updated frame by upserting summary and updating currentRoom", () => {
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { name: "Old Name" })];
    store.currentRoom = makeDetail(ROOM, { name: "Old Name" });
    store.setViewingRoom(ROOM);

    store.handleFrame({
      type: "room_updated",
      room: makeSummary(ROOM, {
        name: "Updated Name",
        routing_mode: "auto",
        paused_at_cap: true,
        unread_count: 2,
        last_seq: 4,
        updated_at: "2026-11-14T12:30:00Z",
      }),
    });

    expect(store.rooms[0]?.name).toBe("Updated Name");
    expect(store.currentRoom.name).toBe("Updated Name");
    expect(store.currentRoom.routing_mode).toBe("auto");
    expect(store.currentRoom.window.paused_at_cap).toBe(true);
    // Viewing the room keeps its unread at zero; the summary follows the server's count otherwise.
    expect(store.rooms[0]?.unread_count).toBe(0);
  });

  it("handles room_message frame: increments unread when not viewing and auto-marks read when viewing", async () => {
    const fetchMock = vi.fn(() => Promise.resolve(new Response(null, { status: 204 })));
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { last_seq: 1 }), makeSummary(OTHER, { last_seq: 1 })];
    store.currentRoom = makeDetail(ROOM, { last_seq: 1, last_read_seq: 1 });
    store.messages = [makeMessage(1)];
    store.setViewingRoom(ROOM);

    store.handleFrame({
      type: "room_message",
      room_id: OTHER,
      message: makeMessage(2, { room_id: OTHER }),
      unread_count: 1,
    });
    expect(store.rooms.find((r) => r.id === OTHER)?.unread_count).toBe(1);
    expect(fetchMock).not.toHaveBeenCalled();

    store.handleFrame({
      type: "room_message",
      room_id: ROOM,
      message: makeMessage(2),
      unread_count: 1,
    });
    expect(store.messages.map((m) => m.seq)).toEqual([1, 2]);
    expect(store.rooms.find((r) => r.id === ROOM)?.unread_count).toBe(0);
    expect(store.currentRoom.last_read_seq).toBe(2);

    await Promise.resolve();
    expect(fetchMock).toHaveBeenCalledWith(
      `/api/hub/rooms/${ROOM}/read`,
      expect.objectContaining({ method: "POST", body: JSON.stringify({ seq: 2 }) }),
    );
  });

  it("handles room_turn_state frame across currentRoom, rooms list, and turnStates", () => {
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM)];
    store.currentRoom = makeDetail(ROOM);
    store.setViewingRoom(ROOM);

    store.handleFrame({
      type: "room_turn_state",
      room_id: ROOM,
      active_turn: ACTIVE_TURN,
      queued_seat_ids: ["agent:scout"],
      paused_at_cap: true,
      window_used: 3,
      window_cap: 3,
      selector_error: "provider rejected speaker selection: Input blocked.",
    });

    expect(store.currentRoom.active_turn?.display_name).toBe("Analyst");
    expect(store.currentRoom.window.queued_seats).toEqual(["agent:scout"]);
    expect(store.currentRoom.window.paused_at_cap).toBe(true);
    expect(store.currentRoom.window.window_used).toBe(3);
    expect(store.turnStates[ROOM]).toEqual({
      activeTurn: ACTIVE_TURN,
      queuedSeatIds: ["agent:scout"],
      pausedAtCap: true,
      windowUsed: 3,
      windowCap: 3,
      selectorError: "provider rejected speaker selection: Input blocked.",
    });
    expect(store.currentTurn.activeTurn?.seat_id).toBe("agent:analyst");
    expect(store.rooms[0]?.paused_at_cap).toBe(true);

    store.dismissSelectorError(ROOM);
    expect(store.currentRoom.window.selector_error).toBeNull();
    expect(store.turnStates[ROOM]?.selectorError).toBeNull();
  });

  it("handles room_deleted frame by removing list, detail, turn state, and error", () => {
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM), makeSummary(OTHER)];
    store.currentRoom = makeDetail(ROOM);
    store.messages = [makeMessage(1)];
    store.turnStates = { [ROOM]: { ...LIVE_TURN } };
    store.errors = { [ROOM]: { roomId: ROOM, message: "x", details: "y", seatId: null } };
    store.setViewingRoom(ROOM);

    store.handleFrame({ type: "room_deleted", room_id: ROOM });

    expect(store.rooms.map((r) => r.id)).toEqual([OTHER]);
    expect(store.currentRoom).toBeNull();
    expect(store.messages).toEqual([]);
    expect(store.turnStates[ROOM]).toBeUndefined();
    expect(store.errors[ROOM]).toBeUndefined();
    expect(store.viewingRoomId).toBeNull();
  });

  it("creates with mentions routing by default and supports patch, post, stop, continue, archive, reopen, and delete", async () => {
    const detail = makeDetail(ROOM);
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === `/api/hub/rooms/${ROOM}?limit=200` && (!init?.method || init.method === "GET")) {
        return Promise.resolve(jsonResponse(detailResponse(detail, [makeMessage(1)])));
      }
      if (url === "/api/hub/rooms" && init?.method === "POST") {
        return Promise.resolve(jsonResponse(detailResponse(detail, []), 201));
      }
      if (url === `/api/hub/rooms/${ROOM}` && init?.method === "PATCH") {
        return Promise.resolve(jsonResponse({ ...detail, routing_mode: "auto" }));
      }
      if (url === `/api/hub/rooms/${ROOM}/messages` && init?.method === "POST") {
        return Promise.resolve(
          jsonResponse(
            makeMessage(2, { kind: "owner", seat_id: null, author_name: "Owner", seat_kind: null }),
            202,
          ),
        );
      }
      if (url === `/api/hub/rooms/${ROOM}/continue` && init?.method === "POST") {
        return Promise.resolve(jsonResponse(detail, 202));
      }
      if (url === `/api/hub/rooms/${ROOM}/stop` && init?.method === "POST") {
        return Promise.resolve(jsonResponse({ ...detail, active_turn: null }));
      }
      if (url === `/api/hub/rooms/${ROOM}/archive` && init?.method === "POST") {
        return Promise.resolve(
          jsonResponse(detailResponse({ ...detail, status: "archived" }, [makeMessage(1)])),
        );
      }
      if (url === `/api/hub/rooms/${ROOM}/reopen` && init?.method === "POST") {
        return Promise.resolve(jsonResponse({ ...detail, status: "active" }));
      }
      if (url === `/api/hub/rooms/${ROOM}` && init?.method === "DELETE") {
        return Promise.resolve(new Response(null, { status: 204 }));
      }
      return Promise.resolve(new Response("unexpected", { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    const created = await store.createRoom({
      name: "Architecture Sync",
      topic: "API review",
      seat_ids: ["agent:scout", "agent:analyst"],
    });
    expect(created?.room.id).toBe(ROOM);
    const sent = fetchMock.mock.calls[0]?.[1]?.body;
    expect(typeof sent === "string" ? JSON.parse(sent) : null).toEqual({
      name: "Architecture Sync",
      topic: "API review",
      seat_ids: ["agent:scout", "agent:analyst"],
      routing_mode: "mentions_only",
      // PR 3: a create that does not say pins nothing.
      pinned: false,
    });
    expect(store.rooms[0]?.routing_mode).toBe("mentions_only");
    expect(store.currentRoom).toBeNull();

    await store.openRoom(ROOM);
    expect(store.currentRoom?.id).toBe(ROOM);

    expect((await store.patchRoom(ROOM, { routing_mode: "auto" }))?.routing_mode).toBe("auto");

    const posted = await store.postMessage(ROOM, "Hello team", []);
    expect(posted?.seq).toBe(2);
    expect(store.messages.map((m) => m.seq)).toEqual([1, 2]);

    expect(await store.continueRoom(ROOM)).not.toBeNull();
    expect(await store.stopRoom(ROOM)).not.toBeNull();

    expect((await store.archiveRoom(ROOM))?.room.status).toBe("archived");
    expect((await store.reopenRoom(ROOM))?.status).toBe("active");

    expect(await store.deleteRoom(ROOM)).toBe(true);
    expect(store.rooms).toEqual([]);
    expect(store.currentRoom).toBeNull();
  });

  it("keeps currentRoom null on list-view patchRoom/archiveRoom so a later openRoom loads messages", async () => {
    const detail = makeDetail(ROOM);
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        if (url === `/api/hub/rooms/${ROOM}` && init?.method === "PATCH") {
          return Promise.resolve(jsonResponse({ ...detail, name: "Renamed" }));
        }
        if (url === `/api/hub/rooms/${ROOM}/archive` && init?.method === "POST") {
          return Promise.resolve(
            jsonResponse(
              detailResponse({ ...detail, status: "archived" }, [makeMessage(1), makeMessage(2)]),
            ),
          );
        }
        if (url === `/api/hub/rooms/${ROOM}?limit=200`) {
          return Promise.resolve(
            jsonResponse(
              detailResponse({ ...detail, status: "archived" }, [makeMessage(1), makeMessage(2)]),
            ),
          );
        }
        return Promise.resolve(new Response("unexpected", { status: 500 }));
      }),
    );

    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM)];

    await store.patchRoom(ROOM, { name: "Renamed" });
    expect(store.currentRoom).toBeNull();
    expect(store.rooms[0]?.name).toBe("Renamed");

    await store.archiveRoom(ROOM);
    expect(store.currentRoom).toBeNull();
    expect(store.messages).toEqual([]);
    expect(store.rooms[0]?.status).toBe("archived");

    await store.openRoom(ROOM);
    expect(store.messages.map((m) => m.seq)).toEqual([1, 2]);
  });

  it("discards stale B response on rapid openRoom(A) -> openRoom(B) -> openRoom(A)", async () => {
    const deferred: Record<string, Array<(res: Response) => void>> = { [ROOM]: [], [OTHER]: [] };
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (url: string) =>
          new Promise<Response>((resolve) => {
            if (url === `/api/hub/rooms/${ROOM}?limit=200`) deferred[ROOM]?.push(resolve);
            else if (url === `/api/hub/rooms/${OTHER}?limit=200`) deferred[OTHER]?.push(resolve);
            else resolve(new Response(null, { status: 204 }));
          }),
      ),
    );

    const store = new RoomsStore();
    const firstA = store.openRoom(ROOM);
    const secondB = store.openRoom(OTHER);
    const thirdA = store.openRoom(ROOM);

    deferred[ROOM]?.[1]?.(
      jsonResponse(
        detailResponse(makeDetail(ROOM, { name: "Room A" }), [makeMessage(1, { content: "A1" })]),
      ),
    );
    await thirdA;
    deferred[OTHER]?.[0]?.(
      jsonResponse(
        detailResponse(makeDetail(OTHER, { name: "Room B" }), [
          makeMessage(1, { room_id: OTHER, content: "B1" }),
        ]),
      ),
    );
    deferred[ROOM]?.[0]?.(jsonResponse(detailResponse(makeDetail(ROOM, { name: "Stale A" }), [])));
    expect(await secondB).toBeNull();
    expect(await firstA).toBeNull();

    expect(store.viewingRoomId).toBe(ROOM);
    expect(store.currentRoom?.name).toBe("Room A");
    expect(store.messages.map((m) => m.content)).toEqual(["A1"]);
  });

  it("preserves a live WS room_message arriving while openRoom is in flight", async () => {
    let resolveFetch!: (res: Response) => void;
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        if (url === `/api/hub/rooms/${ROOM}?limit=200`) {
          return new Promise<Response>((resolve) => {
            resolveFetch = resolve;
          });
        }
        if (url === `/api/hub/rooms/${ROOM}/read` && init?.method === "POST") {
          return Promise.resolve(new Response(null, { status: 204 }));
        }
        return Promise.resolve(new Response("unexpected", { status: 500 }));
      }),
    );

    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { last_seq: 2, unread_count: 1 })];

    const opening = store.openRoom(ROOM);
    store.handleFrame({
      type: "room_message",
      room_id: ROOM,
      message: makeMessage(3, { content: "Live msg" }),
      unread_count: 1,
    });
    expect(store.messages.map((m) => m.seq)).toEqual([3]);

    resolveFetch(
      jsonResponse(
        detailResponse(makeDetail(ROOM, { last_seq: 2, last_read_seq: 1, unread_count: 1 }), [
          makeMessage(1),
          makeMessage(2),
        ]),
      ),
    );
    await opening;

    expect(store.messages.map((m) => m.seq)).toEqual([1, 2, 3]);
    expect(store.currentRoom?.last_seq).toBe(3);
    expect(store.currentRoom?.unread_count).toBe(0);
  });

  it("keeps unread_count monotonic when an out-of-order markRead follows a newer message", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(new Response(null, { status: 204 }))),
    );

    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { last_seq: 5, unread_count: 1 })];
    store.currentRoom = makeDetail(ROOM, { last_seq: 5, last_read_seq: 4, unread_count: 1 });
    store.setViewingRoom(ROOM);

    store.handleFrame({
      type: "room_message",
      room_id: ROOM,
      message: makeMessage(6),
      unread_count: 1,
    });
    expect(store.rooms[0]?.unread_count).toBe(0);

    await store.markRead(ROOM, 5);
    expect(store.rooms[0]?.unread_count).toBe(0);
    expect(store.currentRoom.last_read_seq).toBe(6);
  });

  it("clears room state and discards in-flight openRoom when setViewingRoom(null) is called", async () => {
    let resolveFetch!: (res: Response) => void;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        () =>
          new Promise<Response>((resolve) => {
            resolveFetch = resolve;
          }),
      ),
    );

    const store = new RoomsStore();
    const opening = store.openRoom(ROOM);
    expect(store.loading).toBe(true);

    store.setViewingRoom(null);
    expect(store.viewingRoomId).toBeNull();
    expect(store.currentRoom).toBeNull();
    expect(store.messages).toEqual([]);
    expect(store.loading).toBe(false);

    resolveFetch(jsonResponse(detailResponse(makeDetail(ROOM), [makeMessage(1)])));
    expect(await opening).toBeNull();
    expect(store.currentRoom).toBeNull();
  });

  describe("room_resync (Bear Problem #7)", () => {
    function serverWith(
      details: Record<string, RoomDetail>,
      summaries: RoomSummary[],
    ): Mock<(url: string) => Promise<Response>> {
      return vi.fn((url: string) => {
        if (url === "/api/hub/rooms") return Promise.resolve(jsonResponse({ rooms: summaries }));
        const match = /^\/api\/hub\/rooms\/([^?]+)/.exec(url);
        if (match?.[1] !== undefined && details[match[1]] !== undefined) {
          const room = details[match[1]];
          if (room === undefined) {
            return Promise.resolve(new Response("not found", { status: 404 }));
          }
          return Promise.resolve(
            jsonResponse(
              detailResponse(room, room.last_seq > 0 ? [makeMessage(room.last_seq)] : []),
            ),
          );
        }
        return Promise.resolve(new Response("not found", { status: 404 }));
      });
    }

    it("refetches the list and the open room on a room_resync frame, replacing a stale turn with server state", async () => {
      const idle = makeDetail(ROOM, {
        last_seq: 3,
        last_read_seq: 3,
        updated_at: "2026-11-14T12:00:00Z",
      });
      const busy = makeDetail(OTHER, {
        last_seq: 1,
        active_turn: ACTIVE_TURN,
        window: { ...makeDetail(OTHER).window, paused_at_cap: true, queued_seats: ["agent:scout"] },
      });
      const summaries = [
        makeSummary(ROOM, { last_seq: 3, unread_count: 0, updated_at: "2026-11-14T12:00:00Z" }),
        makeSummary(OTHER, {
          last_seq: 1,
          paused_at_cap: true,
          updated_at: "2026-11-14T11:00:00Z",
        }),
      ];
      const fetchMock = serverWith({ [ROOM]: idle, [OTHER]: busy }, summaries);
      vi.stubGlobal("fetch", fetchMock);

      const store = new RoomsStore();
      store.rooms = [makeSummary(ROOM)];
      store.currentRoom = makeDetail(ROOM, {
        active_turn: ACTIVE_TURN,
        window: {
          ...makeDetail(ROOM).window,
          paused_at_cap: true,
          queued_seats: ["agent:scout", "agent:analyst"],
          selector_error: "provider rejected speaker selection",
          window_used: 3,
        },
      });
      store.messages = [makeMessage(1)];
      store.setViewingRoom(ROOM);
      // This client missed the turn ending: it still shows a live turn, a queue, and a cap pause.
      store.handleFrame({
        type: "room_turn_state",
        room_id: ROOM,
        active_turn: ACTIVE_TURN,
        queued_seat_ids: ["agent:scout", "agent:analyst"],
        paused_at_cap: true,
        window_used: 3,
        window_cap: 3,
        selector_error: "provider rejected speaker selection",
      });
      expect(store.currentRoom.active_turn).not.toBeNull();

      store.handleFrame({ type: "room_resync", missed: 4 });
      await waitFor(() => {
        expect(store.resyncing).toBe(false);
      });

      // Both refetches happened: the list, then the open room's detail.
      expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([
        "/api/hub/rooms",
        `/api/hub/rooms/${ROOM}?limit=200`,
      ]);
      // The stale turn is gone; every turn field is the server's.
      expect(store.currentRoom.active_turn).toBeNull();
      expect(store.currentRoom.window.paused_at_cap).toBe(false);
      expect(store.currentRoom.window.queued_seats).toEqual([]);
      expect(store.currentRoom.window.selector_error).toBeNull();
      expect(store.turnStates[ROOM]).toEqual({
        activeTurn: null,
        queuedSeatIds: [],
        pausedAtCap: false,
        windowUsed: 1,
        windowCap: 3,
        selectorError: null,
      });
      expect(store.currentTurn.activeTurn).toBeNull();
      // The missed message came in; the page already loaded was kept.
      expect(store.messages.map((m) => m.seq)).toEqual([1, 3]);
      expect(store.rooms.map((r) => r.id)).toEqual([ROOM, OTHER]);
      expect(store.error).toBeNull();
    });

    it("on reconnect, resync() alone does the same and drops state for rooms the server no longer lists", async () => {
      const gone = "room_01jcv8k9m2p4q9";
      const fetchMock = serverWith({ [ROOM]: makeDetail(ROOM) }, [makeSummary(ROOM)]);
      vi.stubGlobal("fetch", fetchMock);

      const store = new RoomsStore();
      store.rooms = [makeSummary(ROOM), makeSummary(gone)];
      store.turnStates = { [gone]: { ...LIVE_TURN } };
      store.errors = {
        [gone]: { roomId: gone, message: "old", details: "", seatId: null },
        [ROOM]: { roomId: ROOM, message: "kept", details: "", seatId: null },
      };
      store.setViewingRoom(ROOM);

      await store.resync();

      expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([
        "/api/hub/rooms",
        `/api/hub/rooms/${ROOM}?limit=200`,
      ]);
      expect(store.rooms.map((r) => r.id)).toEqual([ROOM]);
      expect(store.turnStates[gone]).toBeUndefined();
      expect(store.errors[gone]).toBeUndefined();
      expect(store.errors[ROOM]?.message).toBe("kept");
      expect(store.resyncing).toBe(false);
    });

    it("with no room open, resync() refetches only the list and idles every turn it can no longer vouch for", async () => {
      const fetchMock = serverWith({}, [makeSummary(OTHER, { paused_at_cap: true })]);
      vi.stubGlobal("fetch", fetchMock);

      const store = new RoomsStore();
      store.rooms = [makeSummary(OTHER)];
      store.handleFrame({
        type: "room_turn_state",
        room_id: OTHER,
        active_turn: ACTIVE_TURN,
        queued_seat_ids: [],
        paused_at_cap: true,
        window_used: 2,
        window_cap: 3,
        selector_error: null,
      });
      expect(store.turnStates[OTHER]?.activeTurn).not.toBeNull();

      await store.resync();

      expect(fetchMock.mock.calls.map((c) => c[0])).toEqual(["/api/hub/rooms"]);
      expect(store.turnStates[OTHER]).toEqual({
        activeTurn: null,
        queuedSeatIds: [],
        pausedAtCap: true,
        windowUsed: 0,
        windowCap: 0,
        selectorError: null,
      });
    });

    it("refreshes paused_at_cap from the list and clears a deleted open room on 404", async () => {
      const fetchMock = serverWith({}, [makeSummary(OTHER, { paused_at_cap: true })]);
      vi.stubGlobal("fetch", fetchMock);

      const store = new RoomsStore();
      store.rooms = [makeSummary(ROOM), makeSummary(OTHER, { paused_at_cap: false })];
      store.currentRoom = makeDetail(ROOM);
      store.messages = [makeMessage(1)];
      store.turnStates = {
        [OTHER]: { ...LIVE_TURN, activeTurn: null, pausedAtCap: false },
      };
      store.errors = {
        [ROOM]: { roomId: ROOM, message: "stale", details: "", seatId: null },
      };
      store.setViewingRoom(ROOM);

      await store.resync();

      expect(store.turnStates[OTHER]?.pausedAtCap).toBe(true);
      expect(store.currentRoom).toBeNull();
      expect(store.messages).toEqual([]);
      expect(store.errors[ROOM]).toBeUndefined();
      expect(store.error).toContain("That meeting room no longer exists.");
    });

    it("keeps turn states, error banners, and the list error when the list refetch fails", async () => {
      const detail = makeDetail(ROOM);
      vi.stubGlobal(
        "fetch",
        vi.fn((url: string) => {
          if (url === "/api/hub/rooms") {
            return Promise.resolve(new Response("boom", { status: 500 }));
          }
          if (url.startsWith(`/api/hub/rooms/${ROOM}`)) {
            return Promise.resolve(jsonResponse(detailResponse(detail, [makeMessage(1)])));
          }
          return Promise.resolve(new Response("not found", { status: 404 }));
        }),
      );
      const store = new RoomsStore();
      store.rooms = [makeSummary(ROOM), makeSummary(OTHER)];
      store.currentRoom = detail;
      // ROOM is open, so its own refetch vouches for it; OTHER's live turn can't be judged off a failed list.
      store.turnStates = { [ROOM]: { ...LIVE_TURN, activeTurn: null }, [OTHER]: { ...LIVE_TURN } };
      const banner = { roomId: ROOM, message: "kept", details: "", seatId: null };
      store.errors = { [ROOM]: banner };
      store.setViewingRoom(ROOM);

      await store.resync();

      expect(store.turnStates[OTHER]).toEqual({ ...LIVE_TURN });
      expect(store.turnStates[ROOM]).toEqual({
        activeTurn: null,
        queuedSeatIds: [],
        pausedAtCap: false,
        windowUsed: 1,
        windowCap: 3,
        selectorError: null,
      });
      expect(store.rooms.map((r) => r.id)).toEqual([ROOM, OTHER]);
      expect(store.errors[ROOM]).toEqual(banner);
      expect(store.error).toContain("Couldn't load meeting rooms.");
      expect(store.resyncing).toBe(false);
    });

    it("reports a failed resync through error without throwing", async () => {
      vi.stubGlobal(
        "fetch",
        vi.fn(() => Promise.resolve(new Response("boom", { status: 500 }))),
      );
      const store = new RoomsStore();

      await expect(store.resync()).resolves.toBeUndefined();

      expect(store.error).not.toBeNull();
      expect(store.resyncing).toBe(false);
    });
  });

  describe("room_error (Bear Problem #8)", () => {
    it("records the error per room for a banner and never writes it into the transcript", () => {
      const store = new RoomsStore();
      store.rooms = [makeSummary(ROOM)];
      store.currentRoom = makeDetail(ROOM, { last_seq: 2, last_read_seq: 2 });
      store.messages = [makeMessage(1), makeMessage(2)];
      store.setViewingRoom(ROOM);
      const before = JSON.stringify(store.messages);

      store.handleFrame({
        type: "room_error",
        room_id: ROOM,
        message: "Scout couldn't take its turn.",
        details: "provider rejected speaker selection: Input blocked.",
        seat_id: "agent:scout",
      });

      expect(store.errors[ROOM]).toEqual({
        roomId: ROOM,
        message: "Scout couldn't take its turn.",
        details: "provider rejected speaker selection: Input blocked.",
        seatId: "agent:scout",
      });
      expect(store.currentError?.message).toBe("Scout couldn't take its turn.");
      // The transcript is untouched, as is the sequence state.
      expect(JSON.stringify(store.messages)).toBe(before);
      expect(store.currentRoom.last_seq).toBe(2);
      expect(store.rooms[0]?.unread_count).toBe(0);
    });

    it("dismissRoomError clears one room's error and leaves others", () => {
      const store = new RoomsStore();
      store.handleFrame({
        type: "room_error",
        room_id: ROOM,
        message: "a",
        details: "A",
        seat_id: null,
      });
      store.handleFrame({
        type: "room_error",
        room_id: OTHER,
        message: "b",
        details: "B",
        seat_id: null,
      });

      store.dismissRoomError(ROOM);

      expect(store.errors[ROOM]).toBeUndefined();
      expect(store.errors[OTHER]?.message).toBe("b");
      // Dismissing a room with no error is a no-op.
      store.dismissRoomError(ROOM);
      expect(Object.keys(store.errors)).toEqual([OTHER]);
    });

    it("keeps only the latest error per room and clears it when a new turn starts or the owner posts", async () => {
      vi.stubGlobal(
        "fetch",
        vi.fn(() => Promise.resolve(jsonResponse(makeMessage(3, { kind: "owner" }), 202))),
      );
      const store = new RoomsStore();
      store.currentRoom = makeDetail(ROOM);
      store.setViewingRoom(ROOM);

      store.handleFrame({
        type: "room_error",
        room_id: ROOM,
        message: "first",
        details: "1",
        seat_id: "agent:scout",
      });
      store.handleFrame({
        type: "room_error",
        room_id: ROOM,
        message: "second",
        details: "2",
        seat_id: "agent:analyst",
      });
      expect(store.errors[ROOM]?.message).toBe("second");

      // A turn ending doesn't clear it; the banner stays until it's dealt with.
      store.handleFrame({
        type: "room_turn_state",
        room_id: ROOM,
        active_turn: null,
        queued_seat_ids: [],
        paused_at_cap: false,
        window_used: 1,
        window_cap: 3,
        selector_error: null,
      });
      expect(store.errors[ROOM]?.message).toBe("second");

      // The owner posting again clears it.
      await store.postMessage(ROOM, "try again");
      expect(store.errors[ROOM]).toBeUndefined();

      store.handleFrame({
        type: "room_error",
        room_id: ROOM,
        message: "third",
        details: "3",
        seat_id: null,
      });
      store.handleFrame({
        type: "room_turn_state",
        room_id: ROOM,
        active_turn: ACTIVE_TURN,
        queued_seat_ids: [],
        paused_at_cap: false,
        window_used: 1,
        window_cap: 3,
        selector_error: null,
      });
      expect(store.errors[ROOM]).toBeUndefined();
    });
  });

  it("captureNotes posts mode='new', updates room detail/messages/minutes, and handles 409 errors", async () => {
    const id = "room_01jcv8k9m2p4q7";
    const capturedMeeting = {
      id: "rmtg_01jcv8m9000001",
      start_seq: 1,
      end_seq: 2,
      divider_seq: 3,
      shared_path: "team/minutes/2026-11-14-architecture-sync.md",
      inbox_ref: "scout/user/min-1",
      created_at: "2026-11-14T10:06:00Z",
      updated_at: "2026-11-14T10:06:00Z",
    };
    const dividerMsg = makeMessage(3, {
      kind: "system",
      seat_id: null,
      author_name: "System",
      seat_kind: null,
      content: "Notes captured — saved to `team/minutes/2026-11-14-architecture-sync.md`.",
    });
    let failNext = false;
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === `/api/hub/rooms/${id}?limit=200` && (!init?.method || init.method === "GET")) {
        return Promise.resolve(
          jsonResponse(detailResponse(makeDetail(id), [makeMessage(1), makeMessage(2)])),
        );
      }
      if (url === `/api/hub/rooms/${id}/capture-notes` && init?.method === "POST") {
        if (failNext) {
          return Promise.resolve(jsonResponse({ error: "no new messages to capture" }, 409));
        }
        return Promise.resolve(
          jsonResponse({
            room: makeDetail(id, {
              last_seq: 3,
              last_read_seq: 3,
              last_captured_seq: 3,
              meetings: [capturedMeeting],
              minutes: {
                shared_path: capturedMeeting.shared_path,
                archived_at_seq: 3,
                inbox_ref: capturedMeeting.inbox_ref,
                updated_at: "2026-11-14T10:06:00Z",
              },
            }),
            messages: [makeMessage(1), makeMessage(2), dividerMsg],
            minutes_markdown: "# Meeting Minutes\n\n## Summary\nCaptured slice 1.",
          } satisfies RoomDetailResponse),
        );
      }
      return Promise.resolve(new Response("unexpected", { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    await store.openRoom(id);
    expect(store.minutesMarkdown).toBeNull();

    const ok = await store.captureNotes(id);
    expect(ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      `/api/hub/rooms/${id}/capture-notes`,
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ mode: "new" }),
      }),
    );
    expect(store.currentRoom?.meetings).toEqual([capturedMeeting]);
    expect(store.currentRoom?.last_captured_seq).toBe(3);
    expect(store.messages.map((m) => m.seq)).toEqual([1, 2, 3]);
    expect(store.minutesMarkdown).toContain("Captured slice 1.");
    expect(store.rooms[0]?.minutes_shared_path).toBe(capturedMeeting.shared_path);

    failNext = true;
    const failed = await store.captureNotes(id);
    expect(failed).toBe(false);
    expect(store.error).toMatch(/no new messages to capture/i);
    // The failed call leaves the last good state alone.
    expect(store.minutesMarkdown).toContain("Captured slice 1.");
  });

  it("room_updated changing minutes_shared_path refreshes the open room's detail and minutesMarkdown", async () => {
    const id = "room_01jcv8k9m2p4q7";
    const fetched = detailResponse(makeDetail(id), [makeMessage(1)]);
    const captured = detailResponse(
      makeDetail(id, {
        last_seq: 2,
        minutes: {
          shared_path: "team/minutes/2026-11-14-architecture-sync.md",
          archived_at_seq: 2,
          inbox_ref: null,
          updated_at: "2026-11-14T10:06:00Z",
        },
      }),
      [makeMessage(1), makeMessage(2)],
    );
    captured.minutes_markdown = "# Captured elsewhere";
    let serveCaptured = false;
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === `/api/hub/rooms/${id}?limit=200` && (!init?.method || init.method === "GET")) {
        return Promise.resolve(jsonResponse(serveCaptured ? captured : fetched));
      }
      return Promise.resolve(new Response("unexpected", { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    await store.openRoom(id);
    expect(store.minutesMarkdown).toBeNull();

    // A frame that doesn't touch the minutes path must not refetch.
    store.handleFrame({
      type: "room_updated",
      room: makeSummary(id, { name: "Renamed" }),
    });
    expect(store.currentRoom?.name).toBe("Renamed");
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // Another client captured notes: the summary's minutes path changed.
    serveCaptured = true;
    store.handleFrame({
      type: "room_updated",
      room: makeSummary(id, {
        last_seq: 2,
        minutes_shared_path: "team/minutes/2026-11-14-architecture-sync.md",
      }),
    });
    await waitFor(() => {
      expect(store.minutesMarkdown).toBe("# Captured elsewhere");
    });
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(store.currentRoom?.minutes.shared_path).toBe(
      "team/minutes/2026-11-14-architecture-sync.md",
    );
  });

  it("discards a stale in-flight openRoom response when captureNotes finishes first", async () => {
    const id = "room_01jcv8k9m2p4q7";
    const initial = detailResponse(makeDetail(id, { last_seq: 1 }), [makeMessage(1)]);
    const meeting: RoomMeetingRecord = {
      id: "rmtg_01jcv8k9m2p4q7",
      start_seq: 1,
      end_seq: 1,
      divider_seq: 2,
      shared_path: "team/minutes/2026-11-14-architecture-sync.md",
      inbox_ref: "atlas/user/20261114_meeting_minutes_architecture_sync",
      created_at: "2026-11-14T10:05:00Z",
      updated_at: "2026-11-14T10:05:00Z",
    };
    const captured = detailResponse(
      makeDetail(id, {
        last_seq: 2,
        last_captured_seq: 2,
        meetings: [meeting],
        minutes: {
          shared_path: meeting.shared_path,
          archived_at_seq: 2,
          inbox_ref: meeting.inbox_ref,
          updated_at: meeting.updated_at,
        },
      }),
      [
        makeMessage(1),
        makeMessage(2, {
          kind: "system",
          seat_id: null,
          author_name: "System",
          seat_kind: null,
          content: `Notes captured — saved to \`${meeting.shared_path}\`.`,
        }),
      ],
    );
    captured.minutes_markdown = "# Captured notes";

    const staleOpen = Promise.withResolvers<Response>();
    let openCalls = 0;
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === `/api/hub/rooms/${id}?limit=200` && (!init?.method || init.method === "GET")) {
        openCalls += 1;
        if (openCalls === 1) return Promise.resolve(jsonResponse(initial));
        return staleOpen.promise;
      }
      if (url === `/api/hub/rooms/${id}/capture-notes` && init?.method === "POST") {
        return Promise.resolve(jsonResponse(captured));
      }
      return Promise.resolve(new Response("unexpected", { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);

    const store = new RoomsStore();
    await store.openRoom(id);
    // Start a slow refresh (e.g. reconnect resync) while the user clicks Capture notes.
    const slowOpen = store.openRoom(id);
    expect(store.loading).toBe(true);

    const ok = await store.captureNotes(id);
    expect(ok).toBe(true);
    expect(store.loading).toBe(false);
    expect(store.currentRoom?.meetings).toEqual([meeting]);
    expect(store.minutesMarkdown).toBe("# Captured notes");

    // Now the stale openRoom resolves with pre-capture state.
    staleOpen.resolve(jsonResponse(initial));
    expect(await slowOpen).toBeNull();

    // The newer capture state must stay intact.
    expect(store.loading).toBe(false);
    expect(store.currentRoom?.meetings).toEqual([meeting]);
    expect(store.currentRoom?.last_captured_seq).toBe(2);
    expect(store.minutesMarkdown).toBe("# Captured notes");
  });
});

describe("RoomsStore pinned rooms (PR 3)", () => {
  const PINNED = "room_01jcv8k9m2p4r1";
  const PINNED_ARCHIVED = "room_01jcv8k9m2p4r2";
  const OTHER_PINNED = "room_01jcv8k9m2p4r3";

  function pinnedList(): RoomSummary[] {
    return [
      makeSummary(OTHER, { name: "zeta planning", pinned: true }),
      makeSummary(ROOM, { name: "Architecture Sync", pinned: false }),
      makeSummary(PINNED, { name: "alpha sync", pinned: true, unread_count: 2 }),
      makeSummary(OTHER_PINNED, { name: "Alpha Sync", pinned: true }),
      // An archived room leaves the rail even while it stays pinned.
      makeSummary(PINNED_ARCHIVED, {
        name: "aaa archived",
        status: "archived",
        archived_at: "2026-11-14T09:00:00Z",
        pinned: true,
        unread_count: 9,
      }),
    ];
  }

  it("pinnedRooms lists active pinned rooms only, by name then id", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) =>
        url === "/api/hub/rooms"
          ? Promise.resolve(jsonResponse({ rooms: pinnedList() }))
          : Promise.resolve(new Response("not found", { status: 404 })),
      ),
    );
    const store = new RoomsStore();
    expect(store.pinnedRooms).toEqual([]);
    await store.refreshList();

    // "alpha sync" and "Alpha Sync" are the same name: the id breaks the tie.
    expect(store.pinnedRooms.map((room) => room.id)).toEqual([PINNED, OTHER_PINNED, OTHER]);
    // `rooms` keeps its newest-first order; the Rail re-sorts its own copy.
    expect(store.rooms.map((room) => room.id)).toContain(ROOM);
  });

  it("setPinned PATCHes { pinned }, folds the answer, and leaves the list-view detail closed", async () => {
    const detail = makeDetail(ROOM, { pinned: false });
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === `/api/hub/rooms/${ROOM}` && init?.method === "PATCH") {
        return Promise.resolve(jsonResponse({ ...detail, ...sentBody(init) }));
      }
      return Promise.resolve(new Response("unexpected", { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM)];

    expect(await store.setPinned(ROOM, true)).toMatchObject({ pinned: true });
    expect(fetchMock).toHaveBeenCalledWith(
      `/api/hub/rooms/${ROOM}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ pinned: true }) }),
    );
    expect(store.pinnedRooms.map((room) => room.id)).toEqual([ROOM]);
    expect(store.currentRoom).toBeNull();

    expect(await store.setPinned(ROOM, false)).toMatchObject({ pinned: false });
    expect(store.pinnedRooms).toEqual([]);
    expect(store.error).toBeNull();
  });

  it("setPinned supersedes an in-flight open so its stale answer can't undo the pin", async () => {
    let resolveOpen: ((res: Response) => void) | undefined;
    const detail = makeDetail(ROOM, { pinned: false });
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit): Promise<Response> => {
        if (url === `/api/hub/rooms/${ROOM}?limit=200`) {
          return new Promise<Response>((resolve) => {
            resolveOpen = resolve;
          });
        }
        if (url === `/api/hub/rooms/${ROOM}` && init?.method === "PATCH") {
          return Promise.resolve(jsonResponse({ ...detail, ...sentBody(init) }));
        }
        return Promise.resolve(new Response("unexpected", { status: 500 }));
      }),
    );
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM)];

    const opening = store.openRoom(ROOM);
    expect(store.loading).toBe(true);
    expect(await store.setPinned(ROOM, true)).toMatchObject({ pinned: true });
    expect(store.loading).toBe(false);
    expect(store.currentRoom?.pinned).toBe(true);

    resolveOpen?.(jsonResponse(detailResponse(makeDetail(ROOM, { pinned: false }), [])));
    expect(await opening).toBeNull();
    expect(store.currentRoom?.pinned).toBe(true);
    expect(store.pinnedRooms.map((room) => room.id)).toEqual([ROOM]);
  });

  it("reports a failed setPinned and keeps the previous pin state", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse({ error: "down" }, 503))),
    );
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { pinned: true })];

    expect(await store.setPinned(ROOM, false)).toBeNull();
    expect(store.pinnedRooms.map((room) => room.id)).toEqual([ROOM]);
    expect(store.error).toMatch(/pin the meeting room/i);
  });

  it("folds `pinned` from a room_updated frame into the list and the open room", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) =>
        url === `/api/hub/rooms/${ROOM}?limit=200`
          ? Promise.resolve(jsonResponse(detailResponse(makeDetail(ROOM), [])))
          : Promise.resolve(new Response("not found", { status: 404 })),
      ),
    );
    const store = new RoomsStore();
    store.rooms = [makeSummary(ROOM, { pinned: false })];
    await store.openRoom(ROOM);
    expect(store.currentRoom?.pinned).toBe(false);

    store.handleFrame({ type: "room_updated", room: makeSummary(ROOM, { pinned: true }) });
    expect(store.currentRoom?.pinned).toBe(true);
    expect(store.pinnedRooms.map((room) => room.id)).toEqual([ROOM]);

    // Pinned on another screen, then archived: it leaves the rail at once.
    store.handleFrame({
      type: "room_updated",
      room: makeSummary(ROOM, { pinned: true, status: "archived" }),
    });
    expect(store.pinnedRooms).toEqual([]);
    expect(store.currentRoom?.status).toBe("archived");
  });
});
