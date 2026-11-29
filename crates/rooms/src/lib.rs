//! Multi-agent meeting rooms: wire types, validation, mention and budget
//! math, on-disk persistence (`<hub_dir>/rooms/<room_id>/`), the turn
//! coordinator, the System 1 speaker selector, the local and A2A participant
//! drivers, and the agent room view.

#[cfg(test)]
#[path = "../../core/src/testing/crypto.rs"]
mod crypto;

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
    A2aRoomDriver, LocalRoomFlushRequest, LocalRoomTurnRequest, RoomParticipantBridge,
    RoomTurnOutput,
};
pub use selector::{PickSource, SelectorOutcome, SpeakerSelector, SystemOneSpeakerSelector};
pub use service::{LocalRoomAgentInfo, RoomEvent, RoomService, RoomServiceError};
pub use store::{NewRoomMessage, RoomLoadError, RoomStore, RoomStoreError};
/// Address prefix of the conversation session a meeting room runs in on a
/// local agent: `external-room-<room_id>`.
pub const ROOM_SESSION_PREFIX: &str = "external-room-";

/// Whether `address` is the session a meeting room runs in. Surfaces that
/// keep meeting rooms from a workbench page use it to recognize those
/// sessions wherever an address can be named.
#[must_use]
pub fn is_room_session_address(address: &str) -> bool {
    address
        .strip_prefix(ROOM_SESSION_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
}

pub use types::{
    CaptureRoomNotesMode, CaptureRoomNotesRequest, CreateRoomRequest, MAX_ROOM_NAME_CHARS,
    MAX_SEAT_TURNS_PER_WINDOW, MarkRoomReadRequest, PatchRoomRequest, PostRoomMessageRequest,
    RoomActiveTurn, RoomAttachment, RoomCandidatesResponse, RoomDetail, RoomDetailResponse, RoomId,
    RoomListResponse, RoomMeetingRecord, RoomMessage, RoomMessageKind, RoomMinutesMeta, RoomRecord,
    RoomRosterCandidate, RoomRoutingMode, RoomSeat, RoomSeatKind, RoomServiceLimits, RoomStatus,
    RoomSummary, RoomValidationError, RoomWindowState, generate_meeting_id, generate_room_id,
    validate_meeting_id, validate_room_id, validate_room_name, window_cap_for_roster,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_session_addresses_are_recognized_by_prefix_only() {
        assert!(is_room_session_address("external-room-room_01jcv8k9m2p4q7"));
        assert!(is_room_session_address("external-room-anything"));
        assert!(!is_room_session_address("external-room-"), "no room id");
        assert!(!is_room_session_address("spawned-external-room-x"));
        assert!(!is_room_session_address("external-room"));
        assert!(!is_room_session_address(""));
    }
}
