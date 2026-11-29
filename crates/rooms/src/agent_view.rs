//! Per-agent room view: implements [`RoomRoster`] for the `<ROOMS>` prompt
//! block and the participant-scoped lookup `room_read` uses.

use std::fmt::Write as _;
use std::sync::Arc;

use residuum_agent::RoomRoster;

use crate::service::{RoomService, RoomServiceError};
use crate::types::{RoomMeetingRecord, RoomMessage, RoomRecord, RoomSeat, RoomStatus, RoomSummary};

/// Most rooms the `<ROOMS>` block lists before it summarizes the rest.
pub(crate) const MAX_PROMPT_ROOMS: usize = 20;

/// Transcript slice returned to a participating agent by `room_read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomReadResult {
    /// Room summary header.
    pub room: RoomSummary,
    /// Active roster seats.
    pub roster: Vec<RoomSeat>,
    /// Recent transcript messages, oldest-to-newest.
    pub messages: Vec<RoomMessage>,
    /// Latest meeting notes for the room, when it has any.
    pub minutes_markdown: Option<String>,
    /// Every captured notes slice, oldest first.
    pub meetings: Vec<RoomMeetingRecord>,
}

/// Agent-scoped handle over [`RoomService`].
#[derive(Clone)]
pub struct RoomAgentView {
    agent_name: String,
    seat_id: String,
    service: Arc<RoomService>,
}

impl RoomAgentView {
    pub(crate) fn new(agent_name: impl Into<String>, service: Arc<RoomService>) -> Self {
        let agent_name = agent_name.into();
        let seat_id = format!("agent:{agent_name}");
        Self {
            agent_name,
            seat_id,
            service,
        }
    }

    /// List all active and archived rooms this agent participates in (or
    /// previously participated in), sorted by `updated_at` descending.
    pub async fn list_for_agent(&self) -> Vec<RoomSummary> {
        self.service
            .store()
            .list_records()
            .await
            .iter()
            .filter(|rec| rec.is_participant(&self.seat_id))
            .map(RoomSummary::from_record)
            .collect()
    }

    /// Read a room's summary and recent transcript if this agent is on its
    /// roster or in its `historical_participants`.
    ///
    /// # Errors
    /// Returns [`RoomServiceError::AccessDenied`] if the agent is not a
    /// participant, or [`RoomServiceError::NotFound`] / validation / store
    /// errors.
    pub async fn read_for_agent(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<RoomReadResult, RoomServiceError> {
        let record = self.service.store().get_record(room_id).await?;
        if !record.is_participant(&self.seat_id) {
            return Err(RoomServiceError::AccessDenied(format!(
                "agent '{}' is not a participant in room '{room_id}'",
                self.agent_name
            )));
        }
        let clamped = limit.clamp(1, 200);
        let store = self.service.store();
        let messages = store.read_messages(room_id, clamped, None).await?;
        let minutes_markdown = store.read_minutes(room_id).await?;
        Ok(RoomReadResult {
            room: RoomSummary::from_record(&record),
            roster: record.roster,
            messages,
            minutes_markdown,
            meetings: record.meetings,
        })
    }
}

/// Order rooms for the prompt block: active before archived, then by name,
/// then id. Nothing here changes as messages arrive, so the block (and the
/// provider's cached prompt prefix behind it) stays stable between structural
/// changes (Bear's review, Bug #3).
pub(crate) fn sort_for_prompt(rooms: &mut [RoomRecord]) {
    rooms.sort_by(|a, b| {
        let a_active = a.status == RoomStatus::Active;
        let b_active = b.status == RoomStatus::Active;
        b_active
            .cmp(&a_active)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Build the `<ROOMS>` block body for `rooms` (already participant-filtered).
pub(crate) fn render_prompt_block(rooms: &[RoomRecord]) -> String {
    let shown = rooms.len().min(MAX_PROMPT_ROOMS);
    let mut block = "Rooms you participate in (call room_read with a room id to read its \
                     transcript before speaking in it):"
        .to_owned();
    for room in rooms.get(..shown).unwrap_or_default() {
        let status = match room.status {
            RoomStatus::Active => "active",
            RoomStatus::Archived => "archived",
        };
        let count = room.roster.len();
        let noun = if count == 1 {
            "participant"
        } else {
            "participants"
        };
        _ = write!(
            block,
            "\n- \"{}\" (id: {}, {status}, {count} {noun})",
            room.name, room.id
        );
    }
    let hidden = rooms.len() - shown;
    if hidden > 0 {
        _ = write!(
            block,
            "\n... and {hidden} more rooms (call room_read to list all)"
        );
    }
    block
}

impl RoomRoster for RoomAgentView {
    fn prompt_block(&self) -> Option<String> {
        let mut rooms: Vec<RoomRecord> = self
            .service
            .snapshot_records()
            .into_iter()
            .filter(|rec| rec.is_participant(&self.seat_id))
            .collect();
        if rooms.is_empty() {
            return None;
        }
        sort_for_prompt(&mut rooms);
        Some(render_prompt_block(&rooms))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::Utc;

    use super::*;
    use crate::service::RoomService;
    use crate::types::{
        RoomId, RoomMeetingRecord, RoomMinutesMeta, RoomRoutingMode, RoomSeatKind, RoomStatus,
        RoomWindowState,
    };
    use residuum_workspace::testing::{StaticMailboxDirectory, TeamHub};

    fn record(
        name: &str,
        id: &str,
        status: RoomStatus,
        seats: usize,
        updated_ago_secs: i64,
    ) -> RoomRecord {
        let now = Utc::now();
        RoomRecord {
            id: RoomId::parse(id).unwrap(),
            name: name.to_owned(),
            topic: None,
            status,
            routing_mode: RoomRoutingMode::MentionsOnly,
            created_at: now,
            updated_at: now - chrono::Duration::seconds(updated_ago_secs),
            archived_at: None,
            roster: (0..seats)
                .map(|i| RoomSeat {
                    seat_id: format!("agent:s{i}"),
                    kind: RoomSeatKind::Local,
                    display_name: format!("S{i}"),
                    role: None,
                    instance: None,
                })
                .collect(),
            historical_participants: Vec::new(),
            last_seq: 9,
            last_read_seq: 0,
            unread_count: 4,
            last_seen_seq: BTreeMap::new(),
            window: RoomWindowState::fresh(seats, 2),
            minutes: RoomMinutesMeta::default(),
            meetings: Vec::new(),
            last_captured_seq: 0,
            pinned: false,
        }
    }

    #[test]
    fn prompt_block_is_static_bounded_and_deterministic() {
        let mut rooms = vec![
            record("Zeta", "room_01jcv8k9m2p4q7", RoomStatus::Active, 1, 1),
            record("Alpha", "room_01jcv8k9m2p4r0", RoomStatus::Archived, 2, 0),
            record("Beta", "room_01jcv8k9m2p4r1", RoomStatus::Active, 3, 99),
        ];
        sort_for_prompt(&mut rooms);
        let block = render_prompt_block(&rooms);
        assert_eq!(
            block,
            "Rooms you participate in (call room_read with a room id to read its transcript before speaking in it):\
\n- \"Beta\" (id: room_01jcv8k9m2p4r1, active, 3 participants)\
\n- \"Zeta\" (id: room_01jcv8k9m2p4q7, active, 1 participant)\
\n- \"Alpha\" (id: room_01jcv8k9m2p4r0, archived, 2 participants)"
        );
        for volatile in [
            "ago",
            "just now",
            "no messages yet",
            "minutes at",
            "last message",
        ] {
            assert!(
                !block.contains(volatile),
                "{volatile:?} must not appear: {block}"
            );
        }
    }

    #[test]
    fn prompt_block_caps_at_twenty_rooms_with_a_static_overflow_note() {
        let mut rooms: Vec<RoomRecord> = (0..25)
            .map(|i| {
                record(
                    &format!("Room {i:02}"),
                    &format!("room_{i:014}"),
                    RoomStatus::Active,
                    1,
                    i,
                )
            })
            .collect();
        rooms.reverse();
        sort_for_prompt(&mut rooms);
        let block = render_prompt_block(&rooms);
        assert_eq!(block.matches("\n- \"Room").count(), 20, "{block}");
        assert!(
            block.ends_with("\n... and 5 more rooms (call room_read to list all)"),
            "{block}"
        );
        assert!(block.contains("\"Room 00\"") && block.contains("\"Room 19\""));
        assert!(!block.contains("\"Room 20\""));
    }

    /// Unwrap a `Result` in a test without `unwrap`/`expect`.
    fn must<T, E: std::fmt::Debug>(outcome: Result<T, E>) -> T {
        match outcome {
            Ok(value) => value,
            Err(err) => panic!("unexpected error: {err:?}"),
        }
    }

    #[tokio::test]
    async fn read_for_agent_returns_minutes_and_meetings_but_prompt_block_stays_static() {
        use crate::store::RoomStore;
        use crate::types::RoomMessageKind;
        use residuum_inference::system_one::SystemOneService;

        let temp = must(tempfile::tempdir());
        let hub = TeamHub::new();
        let mailboxes = Arc::new(StaticMailboxDirectory::for_team_hub(&hub, &["s0"]));
        let store = must(RoomStore::open_empty_sync(temp.path().join("rooms")));
        let room_id = seed_room(&store).await;
        let service = RoomService::new_empty_sync(
            store,
            SystemOneService::new(None),
            hub.coordinator,
            mailboxes,
        );
        assert!(
            !room_id.is_empty() && room_id.starts_with("room_"),
            "a room was created"
        );
        assert!(
            !room_id.is_empty() && room_id.starts_with("room_"),
            "a room was created"
        );
        must(
            service
                .store()
                .append_message(
                    &room_id,
                    crate::store::NewRoomMessage {
                        kind: RoomMessageKind::Owner,
                        seat_id: None,
                        author_name: "Owner".to_owned(),
                        seat_kind: None,
                        content: "hello".to_owned(),
                        attachments: Vec::new(),
                        timestamp: None,
                    },
                )
                .await,
        );
        must(
            service
                .store()
                .write_minutes(&room_id, "# Meeting Minutes: Kitchen Table")
                .await,
        );

        let meeting = RoomMeetingRecord {
            id: "rmtg_00000000000001".to_owned(),
            start_seq: 1,
            end_seq: 1,
            divider_seq: None,
            shared_path: "team/minutes/2026-11-28-kitchen-table.md".to_owned(),
            inbox_ref: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        // Route through the service once so its snapshot holds the room.
        must(service.mark_read(&room_id, 0).await);
        let before = service.agent_view("s0").prompt_block();
        let (_, ()) = must(
            service
                .store()
                .update_record(&room_id, |rec| {
                    rec.meetings.push(meeting.clone());
                    rec.minutes.shared_path = Some(meeting.shared_path.clone());
                })
                .await,
        );
        let view = service.agent_view("s0");
        let read = must(view.read_for_agent(&room_id, 50).await);
        assert_eq!(
            read.minutes_markdown.as_deref(),
            Some("# Meeting Minutes: Kitchen Table")
        );
        assert_eq!(read.meetings, vec![meeting.clone()]);
        assert_eq!(
            read.room.minutes_shared_path.as_deref(),
            Some(meeting.shared_path.as_str())
        );
        assert_eq!(read.messages.len(), 1);

        must(service.mark_read(&room_id, 0).await);
        let after = view.prompt_block();
        assert_eq!(
            before.as_deref(),
            after.as_deref(),
            "<ROOMS> must not change when minutes appear: {before:?} -> {after:?}"
        );
        let block = after.unwrap_or_else(|| panic!("<ROOMS> block missing"));
        assert!(
            !block.contains("minutes") && !block.contains(meeting.shared_path.as_str()),
            "no minutes paths in <ROOMS>: {block}"
        );
    }

    /// Create one room holding `agent:s0` straight in `store`.
    async fn seed_room(store: &crate::store::RoomStore) -> String {
        use crate::types::generate_room_id;
        let created = must(
            store
                .create_room(record(
                    "Kitchen Table",
                    generate_room_id().as_ref(),
                    RoomStatus::Active,
                    1,
                    0,
                ))
                .await,
        );
        created.id.to_string()
    }
}
