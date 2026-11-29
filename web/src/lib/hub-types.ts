// ── Hub types ────────────────────────────────────────────────────────
//
// Shapes for the hub API and `/api/hub/ws`. The backend exports the agent
// shapes, the list envelopes and every hub WebSocket frame through ts-rs
// (`crates/hub/src/types.rs`); they are re-exported from `generated/`. Only the
// status and stop-all bodies, which the backend builds inline, are
// hand-written here, and `HubServerMessage` joins the generated frame types.

import type { ServerMessage } from "./generated/ServerMessage";
import type { AgentSummary } from "./generated/AgentSummary";
import type { HubEvent } from "./generated/HubEvent";
import type { HubSocketFrame } from "./generated/HubSocketFrame";

export type { A2aVisibility } from "./generated/A2aVisibility";
export type { Actor } from "./generated/Actor";
export type { AgentActivity } from "./generated/AgentActivity";
export type { AgentErrorKind } from "./generated/AgentErrorKind";
export type { AgentLastError } from "./generated/AgentLastError";
export type { AgentListResponse } from "./generated/AgentListResponse";
export type { AgentOverview } from "./generated/AgentOverview";
export type { AgentPatch } from "./generated/AgentPatch";
export type { AgentState } from "./generated/AgentState";
export type { AgentSummary } from "./generated/AgentSummary";
export type { CreateAgentRequest } from "./generated/CreateAgentRequest";
export type { DeleteOutcome } from "./generated/DeleteOutcome";
export type { DeletedAgent } from "./generated/DeletedAgent";
export type { DeletedAgentListResponse } from "./generated/DeletedAgentListResponse";
export type { HubClientMessage } from "./generated/HubClientMessage";
export type { HubEvent } from "./generated/HubEvent";
export type { HubNoticeKind } from "./generated/HubNoticeKind";
export type { HubSocketFrame } from "./generated/HubSocketFrame";
export type { LastMessage } from "./generated/LastMessage";
export type { LastMessageRole } from "./generated/LastMessageRole";
export type { LiveSession } from "./generated/LiveSession";
export type { MailAttachment } from "./generated/MailAttachment";
export type { MailMessage } from "./generated/MailMessage";
export type { MailReplyResponse } from "./generated/MailReplyResponse";
export type { MailSeen } from "./generated/MailSeen";
export type { MailSendResponse } from "./generated/MailSendResponse";
export type { MailSender } from "./generated/MailSender";
export type { MailThread } from "./generated/MailThread";
export type { MailThreadPage } from "./generated/MailThreadPage";
export type { MailThreadSummary } from "./generated/MailThreadSummary";
export type { NoticeLevel } from "./generated/NoticeLevel";
export type { OutboundProblem } from "./generated/OutboundProblem";
export type { OverviewResponse } from "./generated/OverviewResponse";
export type { PushDevice } from "./generated/PushDevice";
export type { PushPreferences } from "./generated/PushPreferences";
export type { PushPreferencesPatch } from "./generated/PushPreferencesPatch";
export type { PushTestResult } from "./generated/PushTestResult";
export type { WebPushSubscription } from "./generated/WebPushSubscription";
export type { RestoreAgentRequest } from "./generated/RestoreAgentRequest";
export type { CaptureRoomNotesMode } from "./generated/CaptureRoomNotesMode";
export type { CaptureRoomNotesRequest } from "./generated/CaptureRoomNotesRequest";
export type { CreateRoomRequest } from "./generated/CreateRoomRequest";
export type { MarkRoomReadRequest } from "./generated/MarkRoomReadRequest";
export type { PatchRoomRequest } from "./generated/PatchRoomRequest";
export type { PostRoomMessageRequest } from "./generated/PostRoomMessageRequest";
export type { RoomActiveTurn } from "./generated/RoomActiveTurn";
export type { RoomAttachment } from "./generated/RoomAttachment";
export type { RoomCandidatesResponse } from "./generated/RoomCandidatesResponse";
export type { RoomDetail } from "./generated/RoomDetail";
export type { RoomDetailResponse } from "./generated/RoomDetailResponse";
export type { RoomId } from "./generated/RoomId";
export type { RoomListResponse } from "./generated/RoomListResponse";
export type { RoomMeetingRecord } from "./generated/RoomMeetingRecord";
export type { RoomMinutesMeta } from "./generated/RoomMinutesMeta";
export type { RoomMessage } from "./generated/RoomMessage";
export type { RoomMessageKind } from "./generated/RoomMessageKind";
export type { RoomRecord } from "./generated/RoomRecord";
export type { RoomRosterCandidate } from "./generated/RoomRosterCandidate";
export type { RoomRoutingMode } from "./generated/RoomRoutingMode";
export type { RoomSeat } from "./generated/RoomSeat";
export type { RoomSeatKind } from "./generated/RoomSeatKind";
export type { RoomStatus } from "./generated/RoomStatus";
export type { RoomSummary } from "./generated/RoomSummary";
export type { RoomWindowState } from "./generated/RoomWindowState";
export type { SessionSubscriptionKind } from "./generated/SessionSubscriptionKind";
export type { SystemOneOutage } from "./generated/SystemOneOutage";
export type { SystemOneOutageKind } from "./generated/SystemOneOutageKind";
export type { SystemOneStatus } from "./generated/SystemOneStatus";
export type { TeamEvent } from "./generated/TeamEvent";
export type { TeamEventKind } from "./generated/TeamEventKind";
export type { TeamEventLevel } from "./generated/TeamEventLevel";
export type { TeamEventPage } from "./generated/TeamEventPage";
export type { TeamEventPlace } from "./generated/TeamEventPlace";
export type { TeamEventTarget } from "./generated/TeamEventTarget";
export type { TimePrecision } from "./generated/TimePrecision";
export type { UpcomingKind } from "./generated/UpcomingKind";
export type { UpcomingRun } from "./generated/UpcomingRun";

/** `GET /api/hub/status`. */
export interface HubStatusResponse {
  version: string;
  uptime_secs: number;
  /** Same shape as the cloud status response. */
  tunnel: unknown;
  /** How many agents are in each state. */
  agents: { starting: number; running: number; stopped: number; failed: number };
}

/** One agent `POST /api/hub/stop-all` could not stop. */
export interface StopAllFailure {
  name: string;
  error: string;
}

/** `POST /api/hub/stop-all`: `200` when `failed` is empty, `500` with the same body otherwise. */
export interface StopAllResponse {
  stopped: AgentSummary[];
  failed: StopAllFailure[];
}

/** The team change frames, which the hub sends with the agent protocol's shapes. */
export type HubWorkspaceFrame = Extract<
  ServerMessage,
  { type: "workspace_changed" | "workspace_resync" | "workspace_watch_unavailable" }
>;

/** Server-to-client frames on `/api/hub/ws`. */
export type HubServerMessage = HubSocketFrame | HubEvent | HubWorkspaceFrame;

/** The Inbox's folders (`GET /api/hub/mail/threads?folder=`): what arrived, what the user sent, and what was set aside. */
export type MailFolder = "inbox" | "sent" | "archived";

/** Which file tree a workspace call addresses: an agent's, or the shared team's. */
export type WorkspaceScope = "agent" | "team";
