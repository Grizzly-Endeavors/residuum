//! Multi-agent meeting rooms (PR 1: local hub seats only): wire types,
//! validation, mention and budget math, on-disk persistence
//! (`<hub_dir>/rooms/<room_id>/`), the turn coordinator, the System 1 speaker
//! selector, and the agent room view.

pub mod agent_view;
pub mod mentions;
pub mod participants;
pub mod selector;
pub mod service;
pub mod store;
pub mod types;

pub use agent_view::{RoomAgentView, RoomReadResult};
pub use mentions::{parse_agent_baton_mentions, parse_owner_mentions};
pub use participants::{
    LocalRoomFlushRequest, LocalRoomTurnRequest, RoomParticipantBridge, RoomTurnOutput,
};
pub use selector::{PickSource, SelectorOutcome, SpeakerSelector, SystemOneSpeakerSelector};
pub use service::{LocalRoomAgentInfo, RoomEvent, RoomService, RoomServiceError};
pub use store::{NewRoomMessage, RoomLoadError, RoomStore, RoomStoreError};
pub use types::{
    CreateRoomRequest, MAX_ROOM_NAME_CHARS, MAX_SEAT_TURNS_PER_WINDOW, MarkRoomReadRequest,
    PatchRoomRequest, PostRoomMessageRequest, RoomActiveTurn, RoomAttachment,
    RoomCandidatesResponse, RoomDetail, RoomDetailResponse, RoomId, RoomListResponse, RoomMessage,
    RoomMessageKind, RoomRecord, RoomRosterCandidate, RoomRoutingMode, RoomSeat, RoomSeatKind,
    RoomServiceLimits, RoomStatus, RoomSummary, RoomValidationError, RoomWindowState,
    generate_room_id, validate_room_id, validate_room_name, window_cap_for_roster,
};
