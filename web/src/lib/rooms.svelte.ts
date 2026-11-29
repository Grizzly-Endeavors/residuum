// ── Meeting rooms (Svelte 5 runes) ──────────────────────────────────
//
// Multi-agent meeting rooms via `/api/hub/rooms/*` and live hub WebSocket
// frames. `hub.svelte.ts` calls `resync()` when the socket (re)connects and
// routes every room frame into `handleFrame`:
//
//   room_updated     a room's summary changed (rename, roster, unread, archive)
//   room_message     one message was appended to a transcript
//   room_turn_state  a room's live turn window changed
//   room_deleted     a room is gone
//   room_error       something a seat's turn needed failed; shown as a banner
//   room_resync      this client fell behind and must refetch (Bear #7)
//
// Failures never enter the transcript: they live in `errors` until dismissed
// or the room's next turn starts (Bear #8).

import {
  ApiError,
  archiveRoom as apiArchiveRoom,
  captureRoomNotes as apiCaptureRoomNotes,
  continueRoom as apiContinueRoom,
  createRoom as apiCreateRoom,
  deleteRoom as apiDeleteRoom,
  fetchRoom,
  fetchRoomCandidates,
  fetchRooms,
  markRoomRead as apiMarkRoomRead,
  patchRoom as apiPatchRoom,
  postRoomMessage as apiPostRoomMessage,
  reopenRoom as apiReopenRoom,
  stopRoom as apiStopRoom,
  uploadFile,
  type UploadedFile,
} from "./api";
import { userErrorMessage } from "./errors";
import type {
  CreateRoomRequest,
  HubServerMessage,
  PatchRoomRequest,
  RoomActiveTurn,
  RoomDetail,
  RoomDetailResponse,
  RoomMessage,
  RoomRosterCandidate,
  RoomSummary,
} from "./hub-types";

const DEFAULT_PAGE_SIZE = 200;

/** The newest transcript slice `openRoom` and `resync` ask for. */
const RESYNC_PAGE_SIZE = DEFAULT_PAGE_SIZE;

/** A `room_error` frame, kept until dismissed or the room's next turn starts. */
export interface RoomErrorNotice {
  roomId: string;
  /** Plain-language explanation for the banner. */
  message: string;
  /** The underlying cause, for a tooltip or expanded view. */
  details: string;
  /** The seat whose turn failed, or null when the room itself failed. */
  seatId: string | null;
}

/** What a create form sends when it doesn't care about routing or pinning. */
export type NewRoomRequest = Omit<CreateRoomRequest, "routing_mode" | "pinned"> & {
  routing_mode?: CreateRoomRequest["routing_mode"];
  pinned?: boolean;
};

export interface RoomTurnStateSnapshot {
  activeTurn: RoomActiveTurn | null;
  queuedSeatIds: string[];
  pausedAtCap: boolean;
  windowUsed: number;
  windowCap: number;
  selectorError: string | null;
}

const IDLE_TURN: RoomTurnStateSnapshot = Object.freeze({
  activeTurn: null,
  queuedSeatIds: [],
  pausedAtCap: false,
  windowUsed: 0,
  windowCap: 0,
  selectorError: null,
}) as RoomTurnStateSnapshot;

function byUpdatedDesc(a: RoomSummary, b: RoomSummary): number {
  if (a.updated_at === b.updated_at) {
    if (a.id === b.id) return 0;
    return a.id < b.id ? -1 : 1;
  }
  return a.updated_at > b.updated_at ? -1 : 1;
}

/**
 * Pinned rooms read in a stable order that doesn't jump as they get messages:
 * by name with `localeCompare`, then by id when two names match.
 */
function byPinnedName(a: RoomSummary, b: RoomSummary): number {
  const byName = a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
  if (byName !== 0) return byName;
  return a.id < b.id ? -1 : 1;
}

function summaryFromDetail(detail: RoomDetail): RoomSummary {
  return {
    id: detail.id,
    name: detail.name,
    topic: detail.topic,
    status: detail.status,
    routing_mode: detail.routing_mode,
    created_at: detail.created_at,
    updated_at: detail.updated_at,
    archived_at: detail.archived_at,
    roster: detail.roster,
    last_seq: detail.last_seq,
    unread_count: detail.unread_count,
    paused_at_cap: detail.window.paused_at_cap,
    minutes_shared_path: detail.minutes.shared_path,
    pinned: detail.pinned,
  };
}

function mergeSortedMessages(
  existing: readonly RoomMessage[],
  incoming: readonly RoomMessage[],
): RoomMessage[] {
  const bySeq: Record<number, RoomMessage> = {};
  for (const msg of existing) bySeq[msg.seq] = msg;
  for (const msg of incoming) bySeq[msg.seq] = msg;
  return Object.values(bySeq).sort((a, b) => a.seq - b.seq);
}

function turnStateFromDetail(detail: RoomDetail): RoomTurnStateSnapshot {
  return {
    activeTurn: detail.active_turn,
    queuedSeatIds: [...detail.window.queued_seats],
    pausedAtCap: detail.window.paused_at_cap,
    windowUsed: detail.window.window_used,
    windowCap: detail.window.window_cap,
    selectorError: detail.window.selector_error,
  };
}

function turnStateFromFrame(
  msg: Extract<HubServerMessage, { type: "room_turn_state" }>,
): RoomTurnStateSnapshot {
  return {
    activeTurn: msg.active_turn,
    queuedSeatIds: [...msg.queued_seat_ids],
    pausedAtCap: msg.paused_at_cap,
    windowUsed: msg.window_used,
    windowCap: msg.window_cap,
    selectorError: msg.selector_error,
  } satisfies RoomTurnStateSnapshot;
}

function withoutKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  return Object.fromEntries(Object.entries(record).filter(([id]) => id !== key));
}

export class RoomsStore {
  /** All rooms (active + archived), newest update first. */
  rooms = $state<RoomSummary[]>([]);
  /** Every seat a room can take: running local agents, sibling hubs, and external A2A agents. */
  candidates = $state<RoomRosterCandidate[]>([]);
  /** Whether a candidates fetch is in flight (a remote peer can hold it for seconds). */
  candidatesLoading = $state(false);
  /** Whether the candidates have completed at least once. */
  candidatesLoaded = $state(false);
  /** The currently opened room detail, or null. */
  currentRoom = $state<RoomDetail | null>(null);
  /** Transcript slice for `currentRoom`, oldest to newest. */
  messages = $state<RoomMessage[]>([]);
  /** The open room's latest meeting minutes as markdown, or null when it has none. */
  minutesMarkdown = $state<string | null>(null);
  /** Whether the initial list has completed at least once. */
  loaded = $state(false);
  /** Whether a room detail load is currently in flight. */
  loading = $state(false);
  /** Whether older messages are currently being fetched. */
  loadingOlder = $state(false);
  /** Whether a list or open-room refetch is in flight (reconnect or `room_resync`). */
  resyncing = $state(false);
  /** Plain-language error from the last failed room operation, or null. */
  error = $state<string | null>(null);
  /** The last `room_error` per room id, for banners. Never enters the transcript. */
  errors = $state<Record<string, RoomErrorNotice>>({});
  /** Whether older transcript messages exist before `messages[0]`. */
  hasMoreMessages = $state(false);
  /** Room ID the user is currently viewing on screen (drives auto-read). */
  viewingRoomId = $state<string | null>(null);
  /** Live turn-window state per room id. */
  turnStates = $state<Record<string, RoomTurnStateSnapshot>>({});

  readonly activeRooms = $derived(this.rooms.filter((room) => room.status === "active"));
  readonly archivedRooms = $derived(this.rooms.filter((room) => room.status === "archived"));
  /**
   * The Rail's nested list: pinned rooms that are still active, by name then
   * id. An archived room leaves the list even while it stays pinned, so
   * reopening puts it straight back.
   */
  readonly pinnedRooms = $derived(
    this.rooms.filter((room) => room.status === "active" && room.pinned).sort(byPinnedName),
  );
  /** Agent messages unread across every active room; the Rail's badge. */
  readonly unreadTotal = $derived(
    this.activeRooms.reduce((sum, room) => sum + room.unread_count, 0),
  );
  /** The open room's turn state, or an idle snapshot when none is open. */
  readonly currentTurn = $derived<RoomTurnStateSnapshot>(
    this.currentRoom === null ? IDLE_TURN : (this.turnStates[this.currentRoom.id] ?? IDLE_TURN),
  );
  /** The open room's error banner, if any. */
  readonly currentError = $derived<RoomErrorNotice | null>(
    this.currentRoom === null ? null : (this.errors[this.currentRoom.id] ?? null),
  );

  private listRequest = 0;
  private openRequest = 0;
  private candidatesRequest = 0;
  private resyncRequest = 0;

  /**
   * Fetch all rooms. Never rejects, so background callers stay safe.
   * Resolves `false` when the fetch failed or a newer request superseded this one.
   */
  async refreshList(): Promise<boolean> {
    const request = ++this.listRequest;
    try {
      const response = await fetchRooms();
      if (request !== this.listRequest) return false;
      this.rooms = response.rooms
        .map((room) => (room.id === this.viewingRoomId ? { ...room, unread_count: 0 } : room))
        .sort(byUpdatedDesc);
      this.loaded = true;
      this.error = null;
      return true;
    } catch (err) {
      if (request !== this.listRequest) return false;
      this.error = userErrorMessage(err, { action: "Couldn't load meeting rooms." });
      return false;
    }
  }

  /**
   * Fetch the running local agents a room can seat. Overlapping calls race
   * (New Room and the roster both ask): only the newest may write state or
   * clear the loading flag, so a slow older response lands nowhere.
   */
  async refreshCandidates(): Promise<void> {
    const request = ++this.candidatesRequest;
    this.candidatesLoading = true;
    try {
      const response = await fetchRoomCandidates();
      if (request !== this.candidatesRequest) return;
      this.candidates = response.candidates;
      this.candidatesLoaded = true;
      this.error = null;
    } catch (err) {
      if (request !== this.candidatesRequest) return;
      this.error = userErrorMessage(err, { action: "Couldn't load eligible room participants." });
    } finally {
      if (request === this.candidatesRequest) this.candidatesLoading = false;
    }
  }

  /**
   * Recover after the socket reconnected or sent `room_resync` (Bear #7).
   * Refetches the list and the open room's detail so an `active_turn`, queue,
   * cap, or selector error this client missed is replaced by the server's
   * current state (idle clears a stale turn). Rooms that aren't open get an
   * idle snapshot, since a live turn this client never saw end can't be
   * trusted; their `paused_at_cap` comes from the list. Loaded older pages of
   * the open transcript are kept and merged. If the list refetch fails,
   * turn states and error banners are left as they are (a stale list is no
   * basis to judge them) and the list error stays visible.
   */
  async resync(): Promise<void> {
    const request = ++this.resyncRequest;
    this.resyncing = true;
    try {
      const listOk = await this.refreshList();
      if (request !== this.resyncRequest) return;
      if (listOk) {
        const known = this.rooms.map((room) => room.id);
        this.turnStates = Object.fromEntries(
          this.rooms.map((room) => [room.id, { ...IDLE_TURN, pausedAtCap: room.paused_at_cap }]),
        );
        this.errors = Object.fromEntries(
          Object.entries(this.errors).filter(([knownId]) => known.includes(knownId)),
        );
      }
      if (this.viewingRoomId === null) return;
      const id = this.viewingRoomId;
      const listError = listOk ? null : this.error;
      const open = this.openRoom(id, RESYNC_PAGE_SIZE);
      await open;
      if (request !== this.resyncRequest) return;
      // Opening the room clears `error`; a failed list refetch must stay visible.
      if (listError !== null && this.error === null) this.error = listError;
    } finally {
      if (request === this.resyncRequest) this.resyncing = false;
    }
  }

  /** Load a room's detail and the newest transcript slice. */
  async openRoom(id: string, limit = DEFAULT_PAGE_SIZE): Promise<RoomDetailResponse | null> {
    if (this.viewingRoomId !== id) {
      this.setViewingRoom(id);
    }
    const request = ++this.openRequest;
    this.loading = true;
    this.error = null;
    try {
      const prevSummary = this.rooms.find((room) => room.id === id);
      const response = await fetchRoom(id, { limit });
      if (request !== this.openRequest) return null;
      this.applyDetailResponse(response);
      this.hasMoreMessages = this.messages.length > 0 && (this.messages[0]?.seq ?? 1) > 1;
      const maxSeq = this.currentRoom?.last_seq ?? response.room.last_seq;
      if (
        this.viewingRoomId === id &&
        maxSeq > 0 &&
        (maxSeq > response.room.last_read_seq ||
          response.room.unread_count > 0 ||
          (prevSummary?.unread_count ?? 0) > 0)
      ) {
        void this.markRead(id, maxSeq);
      }
      return response;
    } catch (err) {
      if (request !== this.openRequest) return null;
      if (err instanceof ApiError && err.status === 404) {
        this.removeRoomState(id);
      }
      this.error = userErrorMessage(err, {
        action: "Couldn't open the meeting room.",
        notFound: "That meeting room no longer exists.",
      });
      return null;
    } finally {
      if (request === this.openRequest) this.loading = false;
    }
  }

  /** Page older messages strictly before the earliest currently loaded message. */
  async loadOlderMessages(limit = DEFAULT_PAGE_SIZE): Promise<RoomMessage[]> {
    const room = this.currentRoom;
    const oldestSeq = this.messages[0]?.seq;
    if (room === null || !this.hasMoreMessages || this.loadingOlder || oldestSeq === undefined) {
      return [];
    }
    if (oldestSeq <= 1) {
      this.hasMoreMessages = false;
      return [];
    }
    this.loadingOlder = true;
    this.error = null;
    try {
      const response = await fetchRoom(room.id, { limit, before_seq: oldestSeq });
      if (this.currentRoom?.id !== room.id) return [];
      const older = response.messages.filter((msg) => msg.seq < oldestSeq);
      this.messages = mergeSortedMessages(older, this.messages);
      const newOldest = this.messages[0]?.seq ?? 1;
      this.hasMoreMessages = older.length > 0 && newOldest > 1;
      return older;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't load earlier messages." });
      return [];
    } finally {
      this.loadingOlder = false;
    }
  }

  /** Create a room; seats route by `@mention` unless the form says otherwise. */
  async createRoom(request: NewRoomRequest): Promise<RoomDetailResponse | null> {
    const full: CreateRoomRequest = { routing_mode: "mentions_only", pinned: false, ...request };
    this.error = null;
    try {
      const response = await apiCreateRoom(full);
      this.supersedePendingOpen(response.room.id);
      this.applyDetailResponse(response);
      if (this.viewingRoomId === response.room.id) {
        this.hasMoreMessages = false;
      }
      return response;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't create the meeting room." });
      return null;
    }
  }

  async patchRoom(id: string, request: PatchRoomRequest): Promise<RoomDetail | null> {
    return this.sendPatch(id, request, "Couldn't update the meeting room.");
  }

  /**
   * Pin or unpin a room. Sent on its own, so it can't collide with a roster
   * or rename PATCH in flight, and folded like any other mutation answer.
   */
  async setPinned(id: string, pinned: boolean): Promise<RoomDetail | null> {
    return this.sendPatch(id, { pinned }, "Couldn't pin the meeting room.");
  }

  private async sendPatch(
    id: string,
    request: PatchRoomRequest,
    failure: string,
  ): Promise<RoomDetail | null> {
    this.error = null;
    try {
      const detail = await apiPatchRoom(id, request);
      this.supersedePendingOpen(id);
      this.applyDetail(detail);
      return detail;
    } catch (err) {
      this.error = userErrorMessage(err, { action: failure });
      return null;
    }
  }

  /** Post the owner's message; a new post also clears a stale error banner. */
  async postMessage(
    id: string,
    content: string,
    uploadIds: string[] = [],
  ): Promise<RoomMessage | null> {
    this.error = null;
    try {
      const message = await apiPostRoomMessage(id, { content, upload_ids: uploadIds });
      this.dismissRoomError(id);
      this.foldMessage(id, message, 0);
      return message;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't send the message." });
      return null;
    }
  }

  /** Stage a file through `/api/hub/uploads`; its ID rides on the next post. */
  async uploadAttachment(
    file: File | Blob,
    filename: string,
    options?: { signal?: AbortSignal },
  ): Promise<UploadedFile> {
    return uploadFile(file, filename, options);
  }

  async continueRoom(id: string): Promise<RoomDetail | null> {
    this.error = null;
    try {
      const detail = await apiContinueRoom(id);
      this.supersedePendingOpen(id);
      this.applyDetail(detail);
      return detail;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't continue the room discussion." });
      return null;
    }
  }

  async stopRoom(id: string): Promise<RoomDetail | null> {
    this.error = null;
    try {
      const detail = await apiStopRoom(id);
      this.supersedePendingOpen(id);
      this.applyDetail(detail);
      return detail;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't stop the room turn." });
      return null;
    }
  }

  /**
   * Capture notes for everything said since the last capture. Resolves `false`
   * when the hub refused (archived, nothing new) or couldn't be reached; the
   * open room keeps its previous minutes and transcript.
   */
  async captureNotes(id: string): Promise<boolean> {
    this.error = null;
    try {
      const response = await apiCaptureRoomNotes(id, { mode: "new" });
      this.supersedePendingOpen(id);
      this.applyDetailResponse(response);
      return true;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't capture the meeting notes." });
      return false;
    }
  }

  async archiveRoom(id: string): Promise<RoomDetailResponse | null> {
    this.error = null;
    try {
      const response = await apiArchiveRoom(id);
      this.supersedePendingOpen(id);
      this.applyDetailResponse(response);
      return response;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't archive the meeting room." });
      return null;
    }
  }

  async reopenRoom(id: string): Promise<RoomDetail | null> {
    this.error = null;
    try {
      const detail = await apiReopenRoom(id);
      this.supersedePendingOpen(id);
      this.applyDetail(detail);
      return detail;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't reopen the meeting room." });
      return null;
    }
  }

  async deleteRoom(id: string): Promise<boolean> {
    this.error = null;
    try {
      await apiDeleteRoom(id);
      this.removeRoomState(id);
      return true;
    } catch (err) {
      this.error = userErrorMessage(err, { action: "Couldn't delete the meeting room." });
      return false;
    }
  }

  async markRead(id: string, seq: number): Promise<void> {
    this.applyLocalRead(id, seq);
    try {
      await apiMarkRoomRead(id, seq);
    } catch {
      // Best-effort; the next frame or resync reconciles the count.
    }
  }

  /** Track which room is open in the viewport and discard stale fetches on room switch. */
  setViewingRoom(id: string | null): void {
    if (this.viewingRoomId === id) {
      if (id === null && this.currentRoom !== null) {
        this.clearOpenRoom();
      }
      return;
    }
    this.viewingRoomId = id;
    this.openRequest += 1;
    this.loading = false;
    if (id === null || this.currentRoom?.id !== id) {
      this.clearOpenRoom();
    }
  }

  /** Hide a room's speaker-selection hint until the selector fails again. */
  dismissSelectorError(id: string): void {
    const prev = this.turnStates[id];
    if (prev !== undefined) {
      this.turnStates = { ...this.turnStates, [id]: { ...prev, selectorError: null } };
    }
    if (this.currentRoom?.id === id) {
      this.currentRoom = {
        ...this.currentRoom,
        window: { ...this.currentRoom.window, selector_error: null },
      };
    }
  }

  /** Hide a room's `room_error` banner. */
  dismissRoomError(id: string): void {
    if (this.errors[id] === undefined) return;
    this.errors = withoutKey(this.errors, id);
  }

  /** Fold one live hub frame: the six room frames; every other type is ignored. */
  handleFrame(msg: HubServerMessage): void {
    switch (msg.type) {
      case "room_updated":
        this.upsertSummary(msg.room);
        if (this.currentRoom?.id === msg.room.id) {
          const unread = this.viewingRoomId === msg.room.id ? 0 : msg.room.unread_count;
          // Notes captured on another screen change the minutes path; the
          // summary can't carry the markdown, meetings, or divider, so refetch.
          const minutesChanged =
            msg.room.minutes_shared_path !== this.currentRoom.minutes.shared_path;
          this.currentRoom = {
            ...this.currentRoom,
            name: msg.room.name,
            topic: msg.room.topic,
            status: msg.room.status,
            routing_mode: msg.room.routing_mode,
            created_at: msg.room.created_at,
            updated_at: msg.room.updated_at,
            archived_at: msg.room.archived_at,
            pinned: msg.room.pinned,
            roster: msg.room.roster,
            last_seq: msg.room.last_seq,
            unread_count: unread,
            last_read_seq:
              unread === 0 ? msg.room.last_seq : Math.max(0, msg.room.last_seq - unread),
            window: { ...this.currentRoom.window, paused_at_cap: msg.room.paused_at_cap },
            minutes: {
              ...this.currentRoom.minutes,
              shared_path: msg.room.minutes_shared_path,
            },
          };
          if (minutesChanged && this.viewingRoomId === msg.room.id) void this.openRoom(msg.room.id);
        }
        break;
      case "room_message":
        this.foldMessage(msg.room_id, msg.message, msg.unread_count);
        break;
      case "room_turn_state":
        this.turnStates = { ...this.turnStates, [msg.room_id]: turnStateFromFrame(msg) };
        this.rooms = this.rooms.map((room) =>
          room.id === msg.room_id ? { ...room, paused_at_cap: msg.paused_at_cap } : room,
        );
        if (this.currentRoom?.id === msg.room_id) {
          this.currentRoom = {
            ...this.currentRoom,
            active_turn: msg.active_turn,
            window: {
              ...this.currentRoom.window,
              queued_seats: [...msg.queued_seat_ids],
              paused_at_cap: msg.paused_at_cap,
              window_used: msg.window_used,
              window_cap: msg.window_cap,
              selector_error: msg.selector_error,
            },
          };
        }
        // A turn starting means the room is working again; its last failure is history.
        if (msg.active_turn !== null) this.dismissRoomError(msg.room_id);
        break;
      case "room_deleted":
        this.removeRoomState(msg.room_id);
        break;
      case "room_error":
        this.errors = {
          ...this.errors,
          [msg.room_id]: {
            roomId: msg.room_id,
            message: msg.message,
            details: msg.details,
            seatId: msg.seat_id,
          },
        };
        break;
      case "room_resync":
        void this.resync();
        break;
      case "hub_boot":
      case "pong":
      case "agents_snapshot":
      case "agent_state":
      case "agent_stopping":
      case "agent_created":
      case "agent_restored":
      case "agent_deleted":
      case "agent_activity":
      case "notice":
      case "hub_config_reloaded":
      case "team_event":
      case "agent_overview":
      case "artifact_updated":
      case "artifact_removed":
      case "subscribed":
      case "session_frame":
      case "session_relay_lagged":
      case "system_one_status":
      case "workspace_changed":
      case "workspace_resync":
      case "workspace_watch_unavailable":
        break;
    }
  }

  private clearOpenRoom(): void {
    this.currentRoom = null;
    this.messages = [];
    this.minutesMarkdown = null;
    this.hasMoreMessages = false;
  }

  /**
   * Drop any earlier in-flight `openRoom` for the currently viewed room so its
   * stale response cannot overwrite a fresher mutation answer.
   */
  private supersedePendingOpen(roomId: string): void {
    if (this.viewingRoomId !== roomId) return;
    this.openRequest += 1;
    this.loading = false;
  }

  /** Adopt a detail+messages answer. The open room keeps pages it already loaded. */
  private applyDetailResponse(response: RoomDetailResponse): void {
    this.turnStates = {
      ...this.turnStates,
      [response.room.id]: turnStateFromDetail(response.room),
    };
    if (this.viewingRoomId !== response.room.id) {
      this.upsertSummary(summaryFromDetail(response.room));
      return;
    }
    const mergedMessages = mergeSortedMessages(this.messages, response.messages);
    const newestMsg = mergedMessages.at(-1);
    const maxSeq = Math.max(response.room.last_seq, newestMsg?.seq ?? 0);
    const updatedAt =
      newestMsg !== undefined && newestMsg.timestamp > response.room.updated_at
        ? newestMsg.timestamp
        : response.room.updated_at;
    const detail: RoomDetail = { ...response.room, last_seq: maxSeq, updated_at: updatedAt };
    this.currentRoom = detail;
    this.messages = mergedMessages;
    this.minutesMarkdown = response.minutes_markdown;
    this.upsertSummary(summaryFromDetail(detail));
  }

  /**
   * Adopt a detail-only answer (patch, stop, continue, reopen). A mutation
   * that lands while the viewed room is still loading is adopted too: it
   * superseded that load, so nothing else was going to fill the view.
   */
  private applyDetail(detail: RoomDetail): void {
    if (
      this.viewingRoomId === detail.id &&
      (this.currentRoom?.id === detail.id || this.currentRoom === null)
    ) {
      this.currentRoom = detail;
    }
    this.turnStates = { ...this.turnStates, [detail.id]: turnStateFromDetail(detail) };
    this.upsertSummary(summaryFromDetail(detail));
  }

  private upsertSummary(summary: RoomSummary): void {
    const viewing = this.viewingRoomId === summary.id;
    const normalized = viewing ? { ...summary, unread_count: 0 } : summary;
    this.rooms = [...this.rooms.filter((r) => r.id !== summary.id), normalized].sort(byUpdatedDesc);
  }

  private foldMessage(roomId: string, message: RoomMessage, serverUnreadCount: number): void {
    const viewing = this.viewingRoomId === roomId;
    const effectiveUnread = viewing ? 0 : serverUnreadCount;

    if (viewing || this.currentRoom?.id === roomId) {
      this.messages = mergeSortedMessages(this.messages, [message]);
    }
    if (this.currentRoom?.id === roomId) {
      const nextLastSeq = Math.max(this.currentRoom.last_seq, message.seq);
      const nextReadSeq = viewing
        ? Math.max(this.currentRoom.last_read_seq, message.seq)
        : Math.max(0, nextLastSeq - effectiveUnread);
      this.currentRoom = {
        ...this.currentRoom,
        last_seq: nextLastSeq,
        last_read_seq: nextReadSeq,
        unread_count: effectiveUnread,
        updated_at: message.timestamp,
      };
    }

    this.rooms = this.rooms
      .map((room) => {
        if (room.id !== roomId) return room;
        return {
          ...room,
          last_seq: Math.max(room.last_seq, message.seq),
          unread_count: effectiveUnread,
          updated_at: message.timestamp,
        };
      })
      .sort(byUpdatedDesc);

    if (viewing && serverUnreadCount > 0) {
      void this.markRead(roomId, message.seq);
    }
  }

  private applyLocalRead(roomId: string, seq: number): void {
    this.rooms = this.rooms.map((room) => {
      if (room.id !== roomId) return room;
      const clamped = Math.min(seq, room.last_seq);
      return {
        ...room,
        unread_count: Math.min(room.unread_count, Math.max(0, room.last_seq - clamped)),
      };
    });
    if (this.currentRoom?.id === roomId) {
      const clamped = Math.min(seq, this.currentRoom.last_seq);
      const nextRead = Math.max(this.currentRoom.last_read_seq, clamped);
      this.currentRoom = {
        ...this.currentRoom,
        last_read_seq: nextRead,
        unread_count: Math.min(
          this.currentRoom.unread_count,
          Math.max(0, this.currentRoom.last_seq - nextRead),
        ),
      };
    }
  }

  private removeRoomState(roomId: string): void {
    this.rooms = this.rooms.filter((room) => room.id !== roomId);
    if (roomId in this.turnStates) this.turnStates = withoutKey(this.turnStates, roomId);
    if (roomId in this.errors) this.errors = withoutKey(this.errors, roomId);
    if (this.currentRoom?.id === roomId) this.clearOpenRoom();
    if (this.viewingRoomId === roomId) {
      this.viewingRoomId = null;
      this.openRequest += 1;
      this.loading = false;
      this.clearOpenRoom();
    }
  }
}

export const roomsStore = new RoomsStore();
