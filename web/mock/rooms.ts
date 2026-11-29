// The hub's `/api/hub/rooms*` routes, mirroring `crates/hub/src/http/rooms.rs`:
// method, path, body, and status code for status code.
//
// PR 3: rooms carry `pinned`, and the candidate list offers sibling and
// external A2A seats beside the local agents (fixed stand-ins; the mock runs no
// A2A peers). Capture notes and archive write canned minutes; no model runs. The mock stores rooms but runs no seats: a post is stored and
// answered, and nothing replies unless a scenario says a seat would.
import type {
  CreateRoomRequest,
  MarkRoomReadRequest,
  PatchRoomRequest,
  PostRoomMessageRequest,
  RoomAttachment,
  RoomDetail,
  RoomDetailResponse,
  RoomListResponse,
  RoomMeetingRecord,
  RoomMessage,
  RoomRosterCandidate,
  RoomSeat,
  RoomStatus,
  RoomSummary,
} from "../src/lib/hub-types";
import { Buffer } from "node:buffer";
import { json, readBody, readJsonObject } from "./http";
import { decodedParam, type Route, type RouteContext } from "./routes";
import type { MockHub } from "./state";

interface MockRoom {
  detail: RoomDetail;
  messages: RoomMessage[];
  /** Attachments by id, with the bytes the GET route serves. */
  attachments: Map<string, RoomAttachment & { bytes: Buffer }>;
  /** The latest minutes as markdown, as the real hub serves from `team/minutes/`. */
  minutesMarkdown: string | null;
}

const roomsByHub = new WeakMap<MockHub, Map<string, MockRoom>>();

/** The most messages `GET /api/hub/rooms/{id}` returns without `limit`; `limit` caps at it too. */
const DEFAULT_LIMIT = 200;

function storeFor(hub: MockHub): Map<string, MockRoom> {
  let map = roomsByHub.get(hub);
  if (map === undefined) {
    map = new Map();
    roomsByHub.set(hub, map);
  }
  return map;
}

/** `^room_[a-z0-9]{8,32}$`, the backend's room-id rule. */
const ROOM_ID = /^room_[a-z0-9]{8,32}$/;

function summaryOf(detail: RoomDetail): RoomSummary {
  return {
    id: detail.id,
    name: detail.name,
    topic: detail.topic,
    status: detail.status,
    routing_mode: detail.routing_mode,
    created_at: detail.created_at,
    updated_at: detail.updated_at,
    archived_at: detail.archived_at,
    roster: detail.roster.map((seat) => ({ ...seat })),
    last_seq: detail.last_seq,
    unread_count: detail.unread_count,
    paused_at_cap: detail.window.paused_at_cap,
    minutes_shared_path: detail.minutes.shared_path,
    pinned: detail.pinned,
  };
}

/** The mock's fixed A2A peers: two on a sibling hub, two outside the house. */
const A2A_CANDIDATES: RoomRosterCandidate[] = [
  {
    seat_id: "a2a:ventures/sloane",
    kind: "sibling_a2a",
    display_name: "Sloane",
    role: "Ventures CEO",
    instance: "ventures",
    online: true,
  },
  {
    seat_id: "a2a:ventures/holly",
    kind: "sibling_a2a",
    display_name: "Holly",
    role: "Customer safety",
    instance: "ventures",
    online: false,
  },
  {
    seat_id: "a2a:weather-bot",
    kind: "external_a2a",
    display_name: "Weather Bot",
    role: "Forecasts on request",
    online: true,
  },
  {
    seat_id: "a2a:research-assistant",
    kind: "external_a2a",
    display_name: "Research Assistant",
    role: "Paper search",
    online: false,
  },
];

function candidatesOf(hub: MockHub): RoomRosterCandidate[] {
  return [
    ...[...hub.agents.values()].map((agent) => ({
      seat_id: `agent:${agent.name}`,
      kind: "local" as const,
      display_name: agent.displayName,
      role: agent.role,
      online: agent.runState === "running",
    })),
    ...A2A_CANDIDATES,
  ];
}

function seatFromId(hub: MockHub, seatId: string): RoomSeat {
  const candidate = candidatesOf(hub).find((c) => c.seat_id === seatId);
  if (candidate !== undefined) {
    return {
      seat_id: candidate.seat_id,
      kind: candidate.kind,
      display_name: candidate.display_name,
      role: candidate.role,
      ...(candidate.instance === undefined ? {} : { instance: candidate.instance }),
    };
  }
  // An id the candidate list doesn't know still seats, with its kind read off
  // the id: `a2a:<instance>/<agent>` is a sibling, `a2a:<name>` external.
  if (seatId.startsWith("a2a:")) {
    const slug = seatId.slice("a2a:".length);
    const slash = slug.indexOf("/");
    const instance = slash > 0 ? slug.slice(0, slash) : undefined;
    return {
      seat_id: seatId,
      kind: instance === undefined ? "external_a2a" : "sibling_a2a",
      display_name: (slash > 0 ? slug.slice(slash + 1) : slug) || slug,
      role: null,
      ...(instance === undefined ? {} : { instance }),
    };
  }
  return {
    seat_id: seatId,
    kind: "local",
    display_name: seatId.replace(/^agent:/, ""),
    role: null,
  };
}

function responseOf(entry: MockRoom): RoomDetailResponse {
  const response: RoomDetailResponse = {
    room: entry.detail,
    messages: entry.messages,
    minutes_markdown: entry.minutesMarkdown,
  };
  return response;
}

/** The highest message `seq` already covered by notes: whichever watermark is newer. */
function capturedWatermark(detail: RoomDetail): number {
  return Math.max(detail.last_captured_seq, detail.minutes.archived_at_seq);
}

function minutesPath(name: string, id: string, now: string, index: number): string {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
  const suffix = index > 1 ? `-${String(index)}` : "";
  return `team/minutes/${now.slice(0, 10)}-${slug || id}${suffix}.md`;
}

interface MinutesRange {
  start_seq: number;
  end_seq: number;
  /** `null` for the final slice an archive writes; it adds no divider. */
  divider_seq: number | null;
  summary: string;
}

/** Append one notes slice to a room's `meetings`, minutes metadata, and markdown. */
function writeMinutes(ctx: RouteContext, entry: MockRoom, range: MinutesRange): string {
  const now = ctx.hub.env.clock.iso();
  const index = entry.detail.meetings.length + 1;
  const inboxRef = `${entry.detail.id}/user/minutes-${String(index)}`;
  const sharedPath = minutesPath(entry.detail.name, entry.detail.id, now, index);
  const meeting: RoomMeetingRecord = {
    id: `rmtg_${String(index).padStart(8, "0")}`,
    start_seq: range.start_seq,
    end_seq: range.end_seq,
    divider_seq: range.divider_seq,
    shared_path: sharedPath,
    inbox_ref: inboxRef,
    created_at: now,
    updated_at: now,
  };
  entry.detail.meetings.push(meeting);
  entry.detail.minutes = {
    shared_path: sharedPath,
    archived_at_seq: range.divider_seq ?? range.end_seq,
    inbox_ref: inboxRef,
    updated_at: now,
  };
  entry.minutesMarkdown = `# Meeting Minutes: ${entry.detail.name}\n\n## Summary\n\n${range.summary}\n\n## Decisions\n\n- None recorded.\n\n## Action Items\n\n- Follow up on open items.\n`;
  return sharedPath;
}

const MIME_TYPES: Readonly<Record<string, string>> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  pdf: "application/pdf",
  txt: "text/plain",
  md: "text/markdown",
};

/** The mock's staged uploads carry no type; infer one from the filename. */
function mimeTypeOf(name: string): string {
  return MIME_TYPES[name.split(".").pop()?.toLowerCase() ?? ""] ?? "application/octet-stream";
}

function notFound(ctx: RouteContext, id: string): void {
  json(ctx.res, 404, { error: `room '${id}' not found` });
}

function findRoom(ctx: RouteContext): MockRoom | null {
  const entry = storeFor(ctx.hub).get(decodedParam(ctx, 0));
  if (entry === undefined) notFound(ctx, decodedParam(ctx, 0));
  return entry ?? null;
}

function listRooms({ res, hub }: RouteContext): void {
  const rooms = [...storeFor(hub).values()]
    .map((entry) => summaryOf(entry.detail))
    .sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  json(res, 200, { rooms } satisfies RoomListResponse);
}

function listCandidates({ res, hub }: RouteContext): void {
  json(res, 200, { candidates: candidatesOf(hub) });
}

/** `POST /api/hub/rooms` → 201 with the new room's detail and its empty transcript. */
async function createRoom(ctx: RouteContext): Promise<void> {
  const { req, res, hub } = ctx;
  const body = (await readJsonObject(req)) as unknown as Partial<CreateRoomRequest> | null;
  const name = typeof body?.name === "string" ? body.name.trim() : "";
  if (name === "" || name.length > 120) {
    json(res, 400, { error: "room name must be 1 to 120 characters" });
    return;
  }
  const seatIds = Array.isArray(body?.seat_ids) ? body.seat_ids : [];
  if (seatIds.length === 0) {
    json(res, 400, { error: "a room needs at least 1 participant" });
    return;
  }
  const store = storeFor(hub);
  let id = `room_${String(store.size + 1).padStart(8, "0")}`;
  while (store.has(id)) id = `room_${id.slice(5)}0`.slice(0, 37);
  const now = hub.env.clock.iso();
  const roster = seatIds.map((seatId) => seatFromId(hub, seatId));
  const detail: RoomDetail = {
    id,
    name,
    topic: body?.topic ?? null,
    status: "active",
    routing_mode: body?.routing_mode ?? "mentions_only",
    created_at: now,
    updated_at: now,
    archived_at: null,
    roster,
    historical_participants: roster.map((seat) => seat.seat_id),
    last_seq: 0,
    last_read_seq: 0,
    unread_count: 0,
    window: {
      roster_size_at_start: roster.length,
      window_cap: Math.ceil(1.5 * Math.max(1, roster.length)),
      window_used: 0,
      per_seat_used: {},
      queued_seats: [],
      paused_at_cap: false,
      evaluated_seq: 0,
      selector_error: null,
    },
    active_turn: null,
    minutes: { shared_path: null, archived_at_seq: 0, inbox_ref: null, updated_at: null },
    meetings: [],
    last_captured_seq: 0,
    pinned: body?.pinned === true,
  };
  const entry: MockRoom = {
    detail,
    messages: [],
    attachments: new Map(),
    minutesMarkdown: null,
  };
  store.set(id, entry);
  json(res, 201, responseOf(entry));
}

/** `GET /api/hub/rooms/{id}?limit=&before_seq=` → the detail and the newest `limit` messages. */
function getRoom(ctx: RouteContext): void {
  const entry = findRoom(ctx);
  if (entry === null) return;
  const rawLimit = ctx.query.get("limit");
  if (rawLimit !== null && Number(rawLimit) === 0) {
    json(ctx.res, 400, { error: "limit must be at least 1" });
    return;
  }
  const limit = Math.min(DEFAULT_LIMIT, Math.max(1, Number(rawLimit ?? DEFAULT_LIMIT)));
  const beforeSeq = Number(ctx.query.get("before_seq") ?? Number.POSITIVE_INFINITY);
  const slice = entry.messages.filter((m) => m.seq < beforeSeq).slice(-limit);
  json(ctx.res, 200, {
    room: entry.detail,
    messages: slice,
    minutes_markdown: entry.minutesMarkdown,
  } satisfies RoomDetailResponse);
}

/** `PATCH /api/hub/rooms/{id}` → 200 with the updated detail. */
async function patchRoom(ctx: RouteContext): Promise<void> {
  const entry = findRoom(ctx);
  if (entry === null) return;
  const body = (await readJsonObject(ctx.req)) as unknown as PatchRoomRequest | null;
  if (body !== null) {
    if (body.name !== undefined) entry.detail.name = body.name;
    if (body.topic !== undefined) entry.detail.topic = body.topic.trim() === "" ? null : body.topic;
    if (body.routing_mode !== undefined) entry.detail.routing_mode = body.routing_mode;
    if (typeof body.pinned === "boolean") entry.detail.pinned = body.pinned;
    if (Array.isArray(body.remove_seats)) {
      const removed = new Set(body.remove_seats);
      const next = entry.detail.roster.filter((seat) => !removed.has(seat.seat_id));
      if (next.length === 0) {
        json(ctx.res, 400, { error: "an active room must keep at least 1 participant" });
        return;
      }
      entry.detail.roster = next;
    }
    if (Array.isArray(body.add_seats)) {
      const existing = new Set(entry.detail.roster.map((seat) => seat.seat_id));
      for (const seatId of body.add_seats) {
        if (!existing.has(seatId)) {
          entry.detail.roster.push(seatFromId(ctx.hub, seatId));
          existing.add(seatId);
        }
        if (!entry.detail.historical_participants.includes(seatId)) {
          entry.detail.historical_participants.push(seatId);
        }
      }
    }
    entry.detail.updated_at = ctx.hub.env.clock.iso();
  }
  json(ctx.res, 200, entry.detail);
}

/** `POST /api/hub/rooms/{id}/read` → 204. */
async function markRead(ctx: RouteContext): Promise<void> {
  const entry = findRoom(ctx);
  if (entry === null) return;
  const body = (await readJsonObject(ctx.req)) as unknown as MarkRoomReadRequest | null;
  if (body === null || typeof body.seq !== "number") {
    json(ctx.res, 400, { error: "seq is required" });
    return;
  }
  entry.detail.last_read_seq = Math.max(
    entry.detail.last_read_seq,
    Math.min(body.seq, entry.detail.last_seq),
  );
  entry.detail.unread_count = entry.messages.filter(
    (m) => m.kind === "agent" && m.seq > entry.detail.last_read_seq,
  ).length;
  ctx.res.writeHead(204).end();
}

/** `POST /api/hub/rooms/{id}/messages` → 202 with the stored owner message; 409 when archived. */
async function postMessage(ctx: RouteContext): Promise<void> {
  const id = decodedParam(ctx, 0);
  if (!ROOM_ID.test(id)) {
    json(ctx.res, 400, { error: `invalid room id '${id}'` });
    return;
  }
  const entry = findRoom(ctx);
  if (entry === null) return;
  const body = (await readJsonObject(ctx.req)) as unknown as PostRoomMessageRequest | null;
  const content = typeof body?.content === "string" ? body.content : "";
  const uploadIds = Array.isArray(body?.upload_ids) ? body.upload_ids : [];
  if (content.trim() === "" && uploadIds.length === 0) {
    json(ctx.res, 400, { error: "message content or attachments required" });
    return;
  }
  if (entry.detail.status === "archived") {
    json(ctx.res, 409, { error: "cannot post to an archived room; reopen it first" });
    return;
  }
  const uploads = ctx.hub.hubState.uploads;
  const attachments: RoomAttachment[] = [];
  for (const uploadId of new Set(uploadIds)) {
    const upload = uploads.get(uploadId);
    if (upload === undefined) {
      json(ctx.res, 400, {
        error: `upload '${uploadId}' is not available; attach the file again`,
      });
      return;
    }
    const att: RoomAttachment & { bytes: Buffer } = {
      id: upload.id,
      filename: upload.filename,
      mime_type: mimeTypeOf(upload.filename),
      size: upload.bytes.byteLength,
      url: `/api/hub/rooms/${id}/attachments/${upload.id}`,
      bytes: upload.bytes,
    };
    entry.attachments.set(att.id, att);
    attachments.push(att);
    uploads.delete(uploadId);
  }
  const seq = entry.detail.last_seq + 1;
  const now = ctx.hub.env.clock.iso();
  const message: RoomMessage = {
    seq,
    id: `rmsg_${String(seq).padStart(12, "0")}`,
    room_id: id,
    kind: "owner",
    seat_id: null,
    author_name: "Owner",
    seat_kind: null,
    content,
    attachments: attachments.map((att) => ({
      id: att.id,
      filename: att.filename,
      mime_type: att.mime_type,
      size: att.size,
      url: att.url,
    })),
    timestamp: now,
  };
  entry.messages.push(message);
  entry.detail.last_seq = seq;
  entry.detail.last_read_seq = seq;
  entry.detail.unread_count = 0;
  entry.detail.updated_at = now;
  json(ctx.res, 202, message);
}

/** `POST /api/hub/rooms/{id}/continue` → 202 with the detail; 409 when the window isn't paused. */
function continueRoom(ctx: RouteContext): void {
  const entry = findRoom(ctx);
  if (entry === null) return;
  if (!entry.detail.window.paused_at_cap) {
    json(ctx.res, 409, { error: "the turn window isn't paused" });
    return;
  }
  const window = entry.detail.window;
  window.roster_size_at_start = entry.detail.roster.length;
  window.window_cap = Math.ceil(1.5 * Math.max(1, window.roster_size_at_start));
  window.window_used = 0;
  window.per_seat_used = {};
  window.paused_at_cap = false;
  entry.detail.updated_at = ctx.hub.env.clock.iso();
  json(ctx.res, 202, entry.detail);
}

/** `POST /api/hub/rooms/{id}/stop` → 200 with the detail; idempotent. */
function stopRoom(ctx: RouteContext): void {
  const entry = findRoom(ctx);
  if (entry === null) return;
  entry.detail.active_turn = null;
  entry.detail.window.queued_seats = [];
  entry.detail.updated_at = ctx.hub.env.clock.iso();
  json(ctx.res, 200, entry.detail);
}

function setStatus(ctx: RouteContext, entry: MockRoom, status: RoomStatus): void {
  const now = ctx.hub.env.clock.iso();
  entry.detail.status = status;
  entry.detail.archived_at = status === "archived" ? now : null;
  entry.detail.active_turn = null;
  entry.detail.window.queued_seats = [];
  entry.detail.updated_at = now;
}

/**
 * `POST /api/hub/rooms/{id}/capture-notes` → 200 with the detail, transcript, and minutes.
 * A `409` answers an archived room or one with nothing new since the last notes.
 */
async function captureRoomNotes(ctx: RouteContext): Promise<void> {
  const { req, res } = ctx;
  const entry = findRoom(ctx);
  if (entry === null) return;
  // An empty body is `{}`; anything that isn't a JSON object is a bad request.
  const raw = (await readBody(req)).trim();
  let mode: unknown = undefined;
  if (raw !== "") {
    try {
      const body: unknown = JSON.parse(raw);
      if (typeof body !== "object" || body === null || Array.isArray(body)) throw new Error();
      mode = (body as { mode?: unknown }).mode;
    } catch {
      json(res, 400, { error: "invalid JSON body" });
      return;
    }
  }
  if (mode !== undefined && mode !== "new") {
    const shown = typeof mode === "string" ? mode : JSON.stringify(mode);
    json(res, 400, { error: `unknown capture mode '${shown}'` });
    return;
  }
  if (entry.detail.status === "archived") {
    json(res, 409, { error: "cannot capture notes on an archived room" });
    return;
  }
  const watermark = capturedWatermark(entry.detail);
  if (entry.detail.last_seq <= watermark) {
    json(res, 409, { error: "no new messages to capture since last meeting notes" });
    return;
  }
  const endSeq = entry.detail.last_seq;
  const dividerSeq = endSeq + 1;
  const now = ctx.hub.env.clock.iso();
  const sharedPath = writeMinutes(ctx, entry, {
    start_seq: watermark + 1,
    end_seq: endSeq,
    divider_seq: dividerSeq,
    summary: `Captured notes covering messages ${String(watermark + 1)} to ${String(endSeq)}.`,
  });
  entry.messages.push({
    seq: dividerSeq,
    id: `rmsg_${String(dividerSeq).padStart(12, "0")}`,
    room_id: entry.detail.id,
    kind: "system",
    seat_id: null,
    author_name: "System",
    seat_kind: null,
    content: `Notes captured — saved to \`${sharedPath}\`.`,
    attachments: [],
    timestamp: now,
  });
  entry.detail.last_seq = dividerSeq;
  entry.detail.last_read_seq = dividerSeq;
  entry.detail.unread_count = 0;
  entry.detail.last_captured_seq = dividerSeq;
  entry.detail.updated_at = now;
  json(res, 200, responseOf(entry));
}

/**
 * `POST /api/hub/rooms/{id}/archive` → 200 with detail, transcript, and minutes; idempotent.
 * Archiving writes notes for anything said since the last capture and leaves
 * the existing minutes alone when the room is already caught up.
 */
function archiveRoom(ctx: RouteContext): void {
  const entry = findRoom(ctx);
  if (entry === null) return;
  const watermark = capturedWatermark(entry.detail);
  if (entry.detail.last_seq > watermark) {
    writeMinutes(ctx, entry, {
      start_seq: watermark + 1,
      end_seq: entry.detail.last_seq,
      divider_seq: null,
      summary: `Final notes covering messages ${String(watermark + 1)} to ${String(entry.detail.last_seq)}.`,
    });
  }
  setStatus(ctx, entry, "archived");
  json(ctx.res, 200, responseOf(entry));
}

/** `POST /api/hub/rooms/{id}/reopen` → 200 with the detail; idempotent. */
function reopenRoom(ctx: RouteContext): void {
  const entry = findRoom(ctx);
  if (entry === null) return;
  setStatus(ctx, entry, "active");
  json(ctx.res, 200, entry.detail);
}

/** `DELETE /api/hub/rooms/{id}` → 204. */
function deleteRoom(ctx: RouteContext): void {
  const id = decodedParam(ctx, 0);
  if (!storeFor(ctx.hub).delete(id)) {
    notFound(ctx, id);
    return;
  }
  ctx.res.writeHead(204).end();
}

/** `GET /api/hub/rooms/{id}/attachments/{att_id}` → the bytes; 404 unless the transcript names it. */
function getAttachment(ctx: RouteContext): void {
  const id = decodedParam(ctx, 0);
  const entry = storeFor(ctx.hub).get(id);
  if (entry === undefined) {
    notFound(ctx, id);
    return;
  }
  const attId = decodedParam(ctx, 1);
  const named = entry.messages.some((m) => m.attachments.some((att) => att.id === attId));
  const att = named ? entry.attachments.get(attId) : undefined;
  if (att === undefined) {
    json(ctx.res, 404, { error: "attachment not found" });
    return;
  }
  const headers = {
    "Content-Type": att.mime_type,
    "Content-Length": String(att.size),
    "Cache-Control": "private, max-age=31536000, immutable",
    "X-Content-Type-Options": "nosniff",
  };
  ctx.res.writeHead(200, headers).end(Buffer.from(att.bytes));
}

export const roomsRoutes: readonly Route[] = [
  { method: "GET", pattern: "/api/hub/rooms", handler: listRooms },
  { method: "POST", pattern: "/api/hub/rooms", handler: createRoom },
  { method: "GET", pattern: "/api/hub/rooms/candidates", handler: listCandidates },
  {
    method: "GET",
    pattern: /^\/api\/hub\/rooms\/([^/]+)\/attachments\/([^/]+)$/,
    handler: getAttachment,
  },
  { method: "GET", pattern: /^\/api\/hub\/rooms\/([^/]+)$/, handler: getRoom },
  { method: "PATCH", pattern: /^\/api\/hub\/rooms\/([^/]+)$/, handler: patchRoom },
  { method: "DELETE", pattern: /^\/api\/hub\/rooms\/([^/]+)$/, handler: deleteRoom },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/read$/, handler: markRead },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/messages$/, handler: postMessage },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/continue$/, handler: continueRoom },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/stop$/, handler: stopRoom },
  {
    method: "POST",
    pattern: /^\/api\/hub\/rooms\/([^/]+)\/capture-notes$/,
    handler: captureRoomNotes,
  },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/archive$/, handler: archiveRoom },
  { method: "POST", pattern: /^\/api\/hub\/rooms\/([^/]+)\/reopen$/, handler: reopenRoom },
];
