//! Generates TypeScript type definitions from Rust protocol types via ts-rs.
//!
//! Running `cargo test` produces `.ts` files in `web/src/lib/generated/`.
//! These files are committed to git so the frontend can import them directly.
//! `RESIDUUM_TS_EXPORT_DIR` writes them somewhere else instead, which is how
//! `scripts/export-generated-types.sh` exports into a scratch directory for
//! `scripts/check-generated-types.sh` and `scripts/update-generated-types.sh`.

#![expect(
    clippy::tests_outside_test_module,
    reason = "integration tests live in tests/ directory, not inside #[cfg(test)] modules"
)]

use ts_rs::TS;

use residuum::background::team::{
    A2aVisibility, Actor, AgentErrorKind, AgentLastError, AgentState, AgentSummary,
    CreateAgentRequest, DeleteOutcome,
};
use residuum::checkpoints::{
    CheckpointDetail, CheckpointPage, RepoKind, RepoStats, RestoreOutcome, UndoOutcome,
};
use residuum::hub::mail::{
    MailAttachment, MailMessage, MailReplyResponse, MailSeen, MailSendResponse, MailSender,
    MailThread, MailThreadPage, MailThreadSummary,
};
use residuum::hub::overview::{AgentOverview, OverviewResponse};
use residuum::hub::push::{
    PatchPushDeviceRequest, PushDevice, PushDeviceList, PushDeviceResponse, PushEvent, PushFailure,
    PushKeyResponse, PushPayload, PushPreferences, PushPreferencesPatch, PushTestResult,
    PutPushDeviceRequest, WebPushSubscription, WebPushSubscriptionKeys,
};
use residuum::hub::team_events::{
    TeamEvent, TeamEventKind, TeamEventLevel, TeamEventPage, TeamEventPlace, TeamEventTarget,
};
use residuum::hub::types::{
    AgentActivity, AgentListResponse, AgentPatch, DeletedAgent, DeletedAgentListResponse,
    HubClientMessage, HubEvent, HubSocketFrame, NoticeLevel, RestoreAgentRequest,
};
use residuum::inference::{ImageData, MessageAttachment};
use residuum::interfaces::teams::setup_types::{
    AtkStatus, CleanupFailure, CleanupRequest, CleanupResult, CreatedResources, LogLine, LogStream,
    SetupError, SetupResult, SignInPrompt, SuggestedEndpointSource, TeamsSetupForm, TeamsSetupJob,
    TeamsSetupPhase, TeamsSetupPrereqs, TeamsSetupRedirect, TeamsSetupStart, TeamsSetupState,
    ToolStatus,
};
use residuum::pairing::types::{
    CreatePairingRequestBody, DeviceInfo, DeviceListResponse, HandoffBody, PairLinkResponse,
    PairedResponse, PairingPollResponse, PairingRequestCreated, PairingRequestStatus,
    PairingStateResponse, PendingPairingInfo, PollPairingBody, RecoveryCodeBody,
    RecoveryCodesResponse, RedeemTokenBody, WorkbenchHandoffResponse,
};
use residuum::protocol::{
    ActionInfo, ClientMessage, PulseInfo, ServerMessage, SessionListResponse, WorkbenchInfo,
};
use residuum::remote_access::status::{
    CertificateInfo, InstanceInfo, JoinProgress, JoinState, PendingJoinInfo, PinInfo,
    RemoteAccessState, RemoteAccessStatus, RemoteHosts, SiblingInfo,
};
use residuum::rooms::{
    CaptureRoomNotesMode, CaptureRoomNotesRequest, CreateRoomRequest, MarkRoomReadRequest,
    PatchRoomRequest, PostRoomMessageRequest, RoomActiveTurn, RoomAttachment,
    RoomCandidatesResponse, RoomDetail, RoomDetailResponse, RoomId, RoomListResponse,
    RoomMeetingRecord, RoomMessage, RoomMessageKind, RoomMinutesMeta, RoomRecord,
    RoomRosterCandidate, RoomRoutingMode, RoomSeat, RoomSeatKind, RoomStatus, RoomSummary,
    RoomWindowState,
};
use residuum_net::workbench::ArtifactSummary;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "exports all protocol types sequentially into TypeScript"
)]
fn export_protocol_types() {
    let out_dir = std::env::var("RESIDUUM_TS_EXPORT_DIR")
        .unwrap_or_else(|_| "web/src/lib/generated".to_owned());
    let cfg = ts_rs::Config::new().with_out_dir(&out_dir);

    // Ensure the output directory exists
    std::fs::create_dir_all(&out_dir).unwrap();

    // Export each type — dependencies are exported transitively
    ClientMessage::export_all(&cfg).unwrap();
    ServerMessage::export_all(&cfg).unwrap();
    ImageData::export_all(&cfg).unwrap();
    MessageAttachment::export_all(&cfg).unwrap();
    // HTTP response type for `GET /api/sessions` (its `SessionSummary`
    // items are also carried by the `session_started` frame).
    SessionListResponse::export_all(&cfg).unwrap();
    // HTTP response items for `GET /api/team/workbench/artifacts`.
    ArtifactSummary::export_all(&cfg).unwrap();
    // `GET /api/team/workbench/info` (its relay origins are exported with it).
    WorkbenchInfo::export_all(&cfg).unwrap();
    // The checkpoints API: `GET /api/checkpoints` (its `CheckpointSummary`
    // items and `CheckpointTrigger` are exported with it), `GET
    // /api/checkpoints/{id}` (its `ChangedPath`/`ChangeKind` are exported
    // with it), `GET /api/checkpoints/stats`, and the `POST
    // .../restore`/`.../undo` responses. `RepoKind` is the `repo` query
    // parameter/request-body field every checkpoints route takes.
    CheckpointPage::export_all(&cfg).unwrap();
    CheckpointDetail::export_all(&cfg).unwrap();
    RepoStats::export_all(&cfg).unwrap();
    RestoreOutcome::export_all(&cfg).unwrap();
    UndoOutcome::export_all(&cfg).unwrap();
    RepoKind::export_all(&cfg).unwrap();
    // `GET /api/scheduled/pulses` and `GET /api/scheduled/actions`.
    PulseInfo::export_all(&cfg).unwrap();
    ActionInfo::export_all(&cfg).unwrap();

    // The hub API: `AgentSummary` (with `AgentState`, `AgentLastError` and
    // `A2aVisibility`) is the item of `GET /api/hub/agents` and the
    // `agent` of the hub WebSocket's frames; `CreateAgentRequest` and
    // `AgentPatch` are the bodies of `POST /api/hub/agents` and `PATCH
    // /api/hub/agents/{name}`; `DeleteOutcome` answers the `DELETE`;
    // `DeletedAgent` is the item of `GET /api/hub/agents/deleted` and
    // `RestoreAgentRequest` the body of `POST /api/hub/agents/restore`;
    // `AgentActivity` is the `busy`/`busy_since`/`unread` set of
    // `agent_activity` and the snapshot's `activity` map.
    AgentSummary::export_all(&cfg).unwrap();
    AgentState::export_all(&cfg).unwrap();
    AgentLastError::export_all(&cfg).unwrap();
    A2aVisibility::export_all(&cfg).unwrap();
    CreateAgentRequest::export_all(&cfg).unwrap();
    AgentPatch::export_all(&cfg).unwrap();
    DeleteOutcome::export_all(&cfg).unwrap();
    DeletedAgent::export_all(&cfg).unwrap();
    RestoreAgentRequest::export_all(&cfg).unwrap();
    AgentActivity::export_all(&cfg).unwrap();
    AgentErrorKind::export_all(&cfg).unwrap();
    // The hub's list envelopes: `GET /api/hub/agents` and `GET
    // /api/hub/agents/deleted`.
    AgentListResponse::export_all(&cfg).unwrap();
    DeletedAgentListResponse::export_all(&cfg).unwrap();
    // The hub WebSocket: `HubEvent` is every frame the hub forwards from
    // its bus (with `Actor`, `NoticeLevel` and `HubNoticeKind`),
    // `HubSocketFrame` the two it sends on its own (`hub_boot` and
    // `agents_snapshot`), and `HubClientMessage` the one message a client
    // sends. The team change frames are the agent protocol's
    // `ServerMessage` variants. The client message is exported under this
    // name so it doesn't collide with the agent protocol's `ClientMessage`.
    HubEvent::export_all(&cfg).unwrap();
    HubSocketFrame::export_all(&cfg).unwrap();
    HubClientMessage::export_all(&cfg).unwrap();
    Actor::export_all(&cfg).unwrap();
    NoticeLevel::export_all(&cfg).unwrap();

    // Mail: `MailThreadPage` (with its `MailThreadSummary` items) answers
    // `GET /api/hub/mail/threads`, `MailThread` (with its `MailMessage`,
    // `MailSender`, `MailSeen` and `MailAttachment` parts) answers
    // `GET /api/hub/mail/threads/{ref}`, `MailSendResponse` answers
    // `POST /api/hub/mail/send`, and `MailReplyResponse` answers
    // `POST /api/hub/mail/threads/{ref}/reply`.
    MailThreadPage::export_all(&cfg).unwrap();
    MailThreadSummary::export_all(&cfg).unwrap();
    MailThread::export_all(&cfg).unwrap();
    MailMessage::export_all(&cfg).unwrap();
    MailSender::export_all(&cfg).unwrap();
    MailSeen::export_all(&cfg).unwrap();
    MailAttachment::export_all(&cfg).unwrap();
    MailSendResponse::export_all(&cfg).unwrap();
    MailReplyResponse::export_all(&cfg).unwrap();

    // Device pairing: `PairingStateResponse` answers `GET
    // /api/hub/pairing/state`; `CreatePairingRequestBody` and
    // `PairingRequestCreated` are the body and answer of `POST
    // /api/hub/pairing/requests`; `PollPairingBody` and
    // `PairingPollResponse` (with `PairingRequestStatus`) those of `POST
    // .../requests/poll`; `RedeemTokenBody`, `RecoveryCodeBody` and
    // `HandoffBody` are the bodies of the routes that pair with a token, a
    // recovery code and a workbench handoff, all answered by
    // `PairedResponse`. `DeviceListResponse` (with its `DeviceInfo` and
    // `PendingPairingInfo` items) answers `GET /api/hub/devices`,
    // `PairLinkResponse` `POST /api/hub/remote-access/pair-link`,
    // `RecoveryCodesResponse` `POST /api/hub/devices/recovery-codes`, and
    // `WorkbenchHandoffResponse` `POST /api/hub/devices/workbench-handoff`.
    PairingStateResponse::export_all(&cfg).unwrap();
    CreatePairingRequestBody::export_all(&cfg).unwrap();
    PairingRequestCreated::export_all(&cfg).unwrap();
    PollPairingBody::export_all(&cfg).unwrap();
    PairingPollResponse::export_all(&cfg).unwrap();
    PairingRequestStatus::export_all(&cfg).unwrap();
    RedeemTokenBody::export_all(&cfg).unwrap();
    RecoveryCodeBody::export_all(&cfg).unwrap();
    HandoffBody::export_all(&cfg).unwrap();
    PairedResponse::export_all(&cfg).unwrap();
    DeviceListResponse::export_all(&cfg).unwrap();
    DeviceInfo::export_all(&cfg).unwrap();
    PendingPairingInfo::export_all(&cfg).unwrap();
    PairLinkResponse::export_all(&cfg).unwrap();
    RecoveryCodesResponse::export_all(&cfg).unwrap();
    WorkbenchHandoffResponse::export_all(&cfg).unwrap();

    // Remote access: `RemoteAccessStatus` (with its `RemoteAccessState`,
    // `RemoteHosts`, `CertificateInfo`, `PinInfo`, `InstanceInfo`,
    // `SiblingInfo`, `PendingJoinInfo` and `JoinProgress` parts) answers `GET
    // /api/hub/remote-access/status`.
    RemoteAccessStatus::export_all(&cfg).unwrap();
    RemoteAccessState::export_all(&cfg).unwrap();
    RemoteHosts::export_all(&cfg).unwrap();
    CertificateInfo::export_all(&cfg).unwrap();
    PinInfo::export_all(&cfg).unwrap();
    InstanceInfo::export_all(&cfg).unwrap();
    SiblingInfo::export_all(&cfg).unwrap();
    PendingJoinInfo::export_all(&cfg).unwrap();
    JoinState::export_all(&cfg).unwrap();
    JoinProgress::export_all(&cfg).unwrap();

    // Web Push: `PushKeyResponse` answers `GET /api/hub/push/key`,
    // `PushDeviceList` answers `GET /api/hub/push/devices` (with its
    // `PushDevice` items, their `PushPreferences` and `PushFailure`),
    // `PutPushDeviceRequest` is the body of `PUT /api/hub/push/devices`
    // (with the browser's `WebPushSubscription` and its keys, and a
    // `PushPreferencesPatch`), `PatchPushDeviceRequest` the body of
    // `PATCH /api/hub/push/devices/{id}`, `PushDeviceResponse` the answer
    // of both, and `PushTestResult` the answer of `POST
    // /api/hub/push/devices/{id}/test`. `PushPayload` (with `PushEvent`)
    // is the JSON the service worker decrypts from a push message.
    PushKeyResponse::export_all(&cfg).unwrap();
    PushDeviceList::export_all(&cfg).unwrap();
    PushDevice::export_all(&cfg).unwrap();
    PushPreferences::export_all(&cfg).unwrap();
    PushPreferencesPatch::export_all(&cfg).unwrap();
    PushFailure::export_all(&cfg).unwrap();
    PutPushDeviceRequest::export_all(&cfg).unwrap();
    PatchPushDeviceRequest::export_all(&cfg).unwrap();
    WebPushSubscription::export_all(&cfg).unwrap();
    WebPushSubscriptionKeys::export_all(&cfg).unwrap();
    PushDeviceResponse::export_all(&cfg).unwrap();
    PushTestResult::export_all(&cfg).unwrap();
    PushPayload::export_all(&cfg).unwrap();
    PushEvent::export_all(&cfg).unwrap();

    // The team event log: `TeamEventPage` (with its `TeamEvent` items and
    // their `TeamEventKind`, `TeamEventLevel` and `TeamEventTarget`)
    // answers `GET /api/hub/events`, and `TeamEvent` is the `event` of the
    // hub WebSocket's `team_event` frame. `TeamEventPlace` is the `place`
    // of an `agent_place` target.
    TeamEventPage::export_all(&cfg).unwrap();
    TeamEvent::export_all(&cfg).unwrap();
    TeamEventKind::export_all(&cfg).unwrap();
    TeamEventLevel::export_all(&cfg).unwrap();
    TeamEventTarget::export_all(&cfg).unwrap();
    TeamEventPlace::export_all(&cfg).unwrap();

    // The team overview: `OverviewResponse` (with its `AgentOverview`
    // items and what they hold) answers `GET /api/hub/overview`, and
    // `AgentOverview` is the `overview` of the hub WebSocket's
    // `agent_overview` frame.
    OverviewResponse::export_all(&cfg).unwrap();
    AgentOverview::export_all(&cfg).unwrap();

    // Microsoft Teams setup wizard via Agents Toolkit.
    ToolStatus::export_all(&cfg).unwrap();
    AtkStatus::export_all(&cfg).unwrap();
    SuggestedEndpointSource::export_all(&cfg).unwrap();
    TeamsSetupPrereqs::export_all(&cfg).unwrap();
    TeamsSetupForm::export_all(&cfg).unwrap();
    TeamsSetupStart::export_all(&cfg).unwrap();
    TeamsSetupPhase::export_all(&cfg).unwrap();
    TeamsSetupState::export_all(&cfg).unwrap();
    LogStream::export_all(&cfg).unwrap();
    LogLine::export_all(&cfg).unwrap();
    SignInPrompt::export_all(&cfg).unwrap();
    SetupError::export_all(&cfg).unwrap();
    CreatedResources::export_all(&cfg).unwrap();
    SetupResult::export_all(&cfg).unwrap();
    TeamsSetupJob::export_all(&cfg).unwrap();
    TeamsSetupRedirect::export_all(&cfg).unwrap();
    CleanupRequest::export_all(&cfg).unwrap();
    CleanupFailure::export_all(&cfg).unwrap();
    CleanupResult::export_all(&cfg).unwrap();

    // Meeting rooms (`/api/hub/rooms/*`): `RoomListResponse` (with its
    // `RoomSummary` items) answers `GET /api/hub/rooms`, `RoomDetailResponse`
    // (with `RoomDetail`, its `RoomRecord` window state, `RoomMessage`s and
    // their `RoomAttachment`s) answers `GET /api/hub/rooms/{id}`,
    // `RoomCandidatesResponse` answers `GET /api/hub/rooms/candidates`, and
    // the request bodies are `CreateRoomRequest`, `PatchRoomRequest`,
    // `PostRoomMessageRequest` and `MarkRoomReadRequest`. `RoomId`,
    // `RoomStatus`, `RoomRoutingMode`, `RoomSeatKind`, `RoomSeat` and
    // `RoomMessageKind` ride along on the hub WebSocket's `room_*` frames
    // (exported with `HubSocketFrame`), as does `RoomActiveTurn`. Captured
    // notes ride on `RoomSummary`, `RoomDetail` and `RoomRecord` as
    // `RoomMinutesMeta` and `RoomMeetingRecord`, and the body of
    // `POST /api/hub/rooms/{id}/capture-notes` is `CaptureRoomNotesRequest`.
    RoomListResponse::export_all(&cfg).unwrap();
    RoomDetailResponse::export_all(&cfg).unwrap();
    RoomCandidatesResponse::export_all(&cfg).unwrap();
    CreateRoomRequest::export_all(&cfg).unwrap();
    PatchRoomRequest::export_all(&cfg).unwrap();
    PostRoomMessageRequest::export_all(&cfg).unwrap();
    MarkRoomReadRequest::export_all(&cfg).unwrap();
    RoomId::export_all(&cfg).unwrap();
    RoomStatus::export_all(&cfg).unwrap();
    RoomRoutingMode::export_all(&cfg).unwrap();
    RoomSeatKind::export_all(&cfg).unwrap();
    RoomSeat::export_all(&cfg).unwrap();
    RoomWindowState::export_all(&cfg).unwrap();
    RoomRecord::export_all(&cfg).unwrap();
    RoomSummary::export_all(&cfg).unwrap();
    RoomActiveTurn::export_all(&cfg).unwrap();
    RoomDetail::export_all(&cfg).unwrap();
    RoomMessageKind::export_all(&cfg).unwrap();
    RoomAttachment::export_all(&cfg).unwrap();
    RoomMessage::export_all(&cfg).unwrap();
    RoomRosterCandidate::export_all(&cfg).unwrap();
    RoomMinutesMeta::export_all(&cfg).unwrap();
    RoomMeetingRecord::export_all(&cfg).unwrap();
    CaptureRoomNotesMode::export_all(&cfg).unwrap();
    CaptureRoomNotesRequest::export_all(&cfg).unwrap();

    // Verify the generated files exist
    assert!(
        std::path::Path::new(&out_dir)
            .join("ClientMessage.ts")
            .exists(),
        "ClientMessage.ts should be generated"
    );
    assert!(
        std::path::Path::new(&out_dir)
            .join("ServerMessage.ts")
            .exists(),
        "ServerMessage.ts should be generated"
    );
    assert!(
        std::path::Path::new(&out_dir)
            .join("ImageAttachment.ts")
            .exists(),
        "ImageAttachment.ts should be generated (renamed from ImageData)"
    );
    assert!(
        std::path::Path::new(&out_dir)
            .join("TeamsSetupJob.ts")
            .exists(),
        "TeamsSetupJob.ts should be generated"
    );
    assert!(
        std::path::Path::new(&out_dir)
            .join("TeamsSetupPrereqs.ts")
            .exists(),
        "TeamsSetupPrereqs.ts should be generated"
    );
    assert!(
        std::path::Path::new(&out_dir)
            .join("RoomDetailResponse.ts")
            .exists(),
        "RoomDetailResponse.ts should be generated"
    );
    for room_type in [
        "RoomId",
        "RoomStatus",
        "RoomRoutingMode",
        "RoomSeatKind",
        "RoomSeat",
        "RoomWindowState",
        "RoomRecord",
        "RoomSummary",
        "RoomActiveTurn",
        "RoomDetail",
        "RoomMessageKind",
        "RoomAttachment",
        "RoomMessage",
        "RoomRosterCandidate",
        "RoomMinutesMeta",
        "RoomMeetingRecord",
        "CaptureRoomNotesMode",
        "CaptureRoomNotesRequest",
        "RoomListResponse",
        "RoomCandidatesResponse",
        "CreateRoomRequest",
        "PatchRoomRequest",
        "MarkRoomReadRequest",
        "PostRoomMessageRequest",
        "RoomDetailResponse",
    ] {
        let path = std::path::Path::new(&out_dir).join(format!("{room_type}.ts"));
        assert!(path.exists(), "{} should be generated", path.display());
    }
    // Meeting Rooms PR 3: seats may be sibling hubs (`sibling_a2a`, with an
    // `instance` slug) or external A2A agents (`external_a2a`), and rooms
    // and seats carry `pinned` / `instance`. The decision-model flag is
    // deliberately not part of the wire contract.
    let generated = |file: &str| {
        std::fs::read_to_string(std::path::Path::new(&out_dir).join(file))
            .unwrap_or_else(|e| panic!("failed to read {file}: {e}"))
    };
    let seat_kind = generated("RoomSeatKind.ts");
    for variant in ["\"sibling_a2a\"", "\"external_a2a\""] {
        assert!(
            seat_kind.contains(variant),
            "RoomSeatKind.ts should offer {variant}: {seat_kind}"
        );
    }
    for (file, needle) in [
        ("RoomSeat.ts", "instance"),
        ("RoomRosterCandidate.ts", "instance"),
        ("RoomSummary.ts", "pinned"),
        ("RoomDetail.ts", "pinned"),
        ("CreateRoomRequest.ts", "pinned"),
        ("PatchRoomRequest.ts", "pinned"),
    ] {
        let source = generated(file);
        assert!(
            source.contains(needle),
            "{file} should carry `{needle}`: {source}"
        );
    }
    for room_type in [
        "RoomSeatKind",
        "RoomSeat",
        "RoomRosterCandidate",
        "RoomSummary",
        "RoomDetail",
        "CreateRoomRequest",
        "PatchRoomRequest",
        "RoomListResponse",
        "RoomCandidatesResponse",
        "RoomDetailResponse",
    ] {
        let source = generated(&format!("{room_type}.ts"));
        assert!(
            !source.contains("decision_model_active"),
            "{room_type}.ts must not expose decision_model_active: {source}"
        );
    }
    // Minutes are `RoomMinutesMeta` on the room types; no standalone
    // `RoomMinutes*` / `CaptureNotesRequest` response type exists.
    for absent in ["RoomMinutes", "CaptureNotesRequest", "RoomMinutesResponse"] {
        let path = std::path::Path::new(&out_dir).join(format!("{absent}.ts"));
        assert!(
            !path.exists(),
            "no standalone {} type is exported: {}",
            absent,
            path.display()
        );
    }
}
