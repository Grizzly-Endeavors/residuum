//! Wire and persistence types for multi-agent meeting rooms (`#860`).

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use ts_rs::TS;

/// Maximum length in characters for a room's display name.
pub const MAX_ROOM_NAME_CHARS: usize = 120;

/// Maximum number of turns any single seat may take within one turn window.
pub const MAX_SEAT_TURNS_PER_WINDOW: u32 = 3;

/// Validation errors for room identifiers and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RoomValidationError {
    /// The room ID does not match `^room_[a-z0-9]{8,32}$`.
    #[error(
        "invalid room id '{0}': expected 'room_' followed by 8 to 32 lowercase alphanumeric characters"
    )]
    InvalidRoomId(String),
    /// The room name is empty after trimming or exceeds [`MAX_ROOM_NAME_CHARS`].
    #[error("invalid room name: {0}")]
    InvalidRoomName(String),
    /// The meeting ID does not match `^rmtg_[a-z0-9]{1,64}$`.
    #[error(
        "invalid meeting id '{0}': expected 'rmtg_' followed by 1 to 64 lowercase alphanumeric characters"
    )]
    InvalidMeetingId(String),
}

/// A validated meeting room identifier (`^room_[a-z0-9]{8,32}$`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, TS)]
#[ts(export, type = "string")]
pub struct RoomId(String);

impl Serialize for RoomId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RoomId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

impl RoomId {
    /// Validate and construct a [`RoomId`] from any string-like value.
    ///
    /// # Errors
    /// Returns [`RoomValidationError::InvalidRoomId`] if `id` does not match
    /// `^room_[a-z0-9]{8,32}$`.
    pub fn parse(id: impl Into<String>) -> Result<Self, RoomValidationError> {
        let raw = id.into();
        validate_room_id(&raw)?;
        Ok(Self(raw))
    }

    /// Borrow the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for RoomId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for RoomId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for RoomId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RoomId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<RoomId> for String {
    fn from(id: RoomId) -> Self {
        id.0
    }
}

impl TryFrom<String> for RoomId {
    type Error = RoomValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl FromStr for RoomId {
    type Err = RoomValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl PartialEq<str> for RoomId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for RoomId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<String> for RoomId {
    fn eq(&self, other: &String) -> bool {
        &self.0 == other
    }
}

/// Validate a room ID against `^room_[a-z0-9]{8,32}$`.
///
/// # Errors
/// Returns [`RoomValidationError::InvalidRoomId`] if the ID does not match.
pub fn validate_room_id(id: &str) -> Result<(), RoomValidationError> {
    let Some(suffix) = id.strip_prefix("room_") else {
        return Err(RoomValidationError::InvalidRoomId(id.to_owned()));
    };
    let valid_len = (8..=32).contains(&suffix.len());
    let valid_chars = suffix
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if valid_len && valid_chars {
        Ok(())
    } else {
        Err(RoomValidationError::InvalidRoomId(id.to_owned()))
    }
}

const BASE36_CHARS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn encode_base36_suffix() -> String {
    let millis = u64::try_from(Utc::now().timestamp_millis().max(0)).unwrap_or(0);
    let mut ts_buf = [b'0'; 8];
    let mut val = millis;
    for slot in ts_buf.iter_mut().rev() {
        let digit = usize::try_from(val % 36).unwrap_or(0);
        *slot = BASE36_CHARS.get(digit).copied().unwrap_or(b'0');
        val /= 36;
    }
    let mut out = String::with_capacity(14);
    for b in ts_buf {
        out.push(char::from(b));
    }
    let mut rng = rand::thread_rng();
    for _ in 0..6 {
        let idx = rand::Rng::gen_range(&mut rng, 0..BASE36_CHARS.len());
        let b = BASE36_CHARS.get(idx).copied().unwrap_or(b'0');
        out.push(char::from(b));
    }
    out
}

/// Generate a fresh [`RoomId`] formatted as `"room_" + 14 lowercase base36 chars`.
#[must_use]
pub fn generate_room_id() -> RoomId {
    RoomId(format!("room_{}", encode_base36_suffix()))
}

/// Generate a fresh message ID formatted as `"rmsg_" + 14 lowercase base36 chars`.
#[must_use]
pub fn generate_message_id() -> String {
    format!("rmsg_{}", encode_base36_suffix())
}

/// Validate a meeting (captured notes slice) ID against `^rmtg_[a-z0-9]{1,64}$`,
/// so it is always a single safe path component.
///
/// # Errors
/// Returns [`RoomValidationError::InvalidMeetingId`] if the ID does not match.
pub fn validate_meeting_id(id: &str) -> Result<(), RoomValidationError> {
    let Some(suffix) = id.strip_prefix("rmtg_") else {
        return Err(RoomValidationError::InvalidMeetingId(id.to_owned()));
    };
    let valid_len = (1..=64).contains(&suffix.len());
    let valid_chars = suffix
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if valid_len && valid_chars {
        Ok(())
    } else {
        Err(RoomValidationError::InvalidMeetingId(id.to_owned()))
    }
}

/// Generate a fresh meeting ID formatted as `"rmtg_" + 14 lowercase base36 chars`.
#[must_use]
pub fn generate_meeting_id() -> String {
    format!("rmtg_{}", encode_base36_suffix())
}

/// Validate and normalize a room display name (trimmed, non-empty, `<= 120` chars).
///
/// # Errors
/// Returns [`RoomValidationError::InvalidRoomName`] if empty or too long.
pub fn validate_room_name(name: &str) -> Result<String, RoomValidationError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(RoomValidationError::InvalidRoomName(
            "room name must not be empty".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_ROOM_NAME_CHARS {
        return Err(RoomValidationError::InvalidRoomName(format!(
            "room name must be at most {MAX_ROOM_NAME_CHARS} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Reduce a client-supplied name to a safe single path component: kept are
/// letters, digits, `.`, `-` and `_`; path separators and other symbols become
/// `_`, and a name that would be only dots comes back empty.
#[must_use]
pub fn sanitize_attachment_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '.' || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.chars().all(|ch| ch == '.') {
        String::new()
    } else {
        cleaned
    }
}

/// Compute the per-owner-message agent turn window cap `ceil(1.5 * roster_size)`.
#[must_use]
pub fn window_cap_for_roster(roster_size: usize) -> u32 {
    let scaled = roster_size.saturating_mul(3).div_ceil(2);
    u32::try_from(scaled).unwrap_or(u32::MAX)
}

/// Configurable turn budget for every room a [`crate::RoomService`] runs
/// (Decision 5). A window opens per owner message and lets at most
/// `min(ceil(1.5 * roster), max_turns_per_window)` agent turns run, with no
/// seat taking more than `max_seat_turns_per_window` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomServiceLimits {
    /// Turns one seat may take per window.
    pub max_seat_turns_per_window: u32,
    /// Absolute ceiling on turns per window, whatever the roster size.
    pub max_turns_per_window: u32,
}

impl Default for RoomServiceLimits {
    fn default() -> Self {
        Self {
            max_seat_turns_per_window: MAX_SEAT_TURNS_PER_WINDOW,
            max_turns_per_window: 16,
        }
    }
}

impl RoomServiceLimits {
    /// The turn cap for a window opened with `roster_size` seats.
    #[must_use]
    pub fn window_cap_for_roster(&self, roster_size: usize) -> u32 {
        window_cap_for_roster(roster_size).min(self.max_turns_per_window)
    }
}

/// Lifecycle status of a meeting room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoomStatus {
    /// Open for new messages and turns.
    Active,
    /// Read-only archive; the transcript remains readable.
    Archived,
}

/// How a room decides which agent speaks after an owner message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoomRoutingMode {
    /// Only seats the owner `@mentions` take turns; an unaddressed owner
    /// message is recorded and the room stays idle.
    #[default]
    MentionsOnly,
    /// A configured decision model picks the next speaker among eligible
    /// seats. With no decision model configured the room degrades to
    /// [`Self::MentionsOnly`] behavior until one is.
    Auto,
}

/// Where a room participant seat is hosted.
///
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoomSeatKind {
    /// Hosted locally on this Residuum hub (`agent:<name>`).
    Local,
    /// An agent on one of this user's other Residuum hubs, reached over
    /// sibling A2A (`a2a:<instance>/<agent>`). Trusted: its room session runs
    /// on the sibling's main model and closes with the room.
    SiblingA2a,
    /// An agent from `a2a.json` on some other system, reached over A2A
    /// (`a2a:<name>`). Untrusted: it only receives turns and closing notes.
    ExternalA2a,
}

impl RoomSeatKind {
    /// Whether the seat is served by the remote A2A driver rather than a
    /// local hub agent.
    #[must_use]
    pub fn is_remote(self) -> bool {
        matches!(self, Self::SiblingA2a | Self::ExternalA2a)
    }
}

/// One seat on a room's active roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomSeat {
    /// Canonical seat identifier (`agent:<name>`).
    pub seat_id: String,
    /// Seat hosting kind.
    pub kind: RoomSeatKind,
    /// Human-readable name displayed in transcripts and used for `@Name` mentions.
    pub display_name: String,
    /// Short role description shown to the speaker selector and UI.
    #[serde(default)]
    pub role: Option<String>,
    /// Sibling hub instance slug when `kind` is [`RoomSeatKind::SiblingA2a`]
    /// (`"ops"` for `"a2a:ops/planner"`); `None` otherwise.
    #[serde(default)]
    #[ts(optional)]
    pub instance: Option<String>,
}

impl RoomSeat {
    /// Leaf handle for `@mention` matching (e.g. `"scout"` for `"agent:scout"`).
    #[must_use]
    pub fn leaf_slug(&self) -> &str {
        let stripped = self.full_slug();
        match stripped.rsplit_once('/') {
            Some((_, leaf)) => leaf,
            None => stripped,
        }
    }

    /// Full seat slug without its `agent:` or `a2a:` scheme prefix
    /// (`"ops/planner"` for `"a2a:ops/planner"`).
    #[must_use]
    pub fn full_slug(&self) -> &str {
        self.seat_id
            .strip_prefix("agent:")
            .or_else(|| self.seat_id.strip_prefix("a2a:"))
            .unwrap_or(&self.seat_id)
    }
}

/// Current turn-budget and queue state for an active room.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomWindowState {
    /// Active roster count when the current turn window began.
    #[ts(type = "number")]
    pub roster_size_at_start: usize,
    /// Maximum agent turns allowed in this window.
    pub window_cap: u32,
    /// Agent turns completed so far in this window.
    pub window_used: u32,
    /// Completed turns per `seat_id` in this window.
    #[serde(default)]
    pub per_seat_used: BTreeMap<String, u32>,
    /// Seat IDs explicitly queued to speak next (from `@mention` baton passes).
    #[serde(default)]
    pub queued_seats: Vec<String>,
    /// True when more turns were wanted or queued at `window_used >= window_cap`.
    #[serde(default)]
    pub paused_at_cap: bool,
    /// Latest transcript `seq` the turn loop has already evaluated for routing.
    /// A message appended past it while no turn ran gets a new loop.
    #[serde(default)]
    #[ts(type = "number")]
    pub evaluated_seq: u64,
    /// Latest per-room speaker-selection failure, cleared once selection succeeds.
    #[serde(default)]
    pub selector_error: Option<String>,
    /// Process-local counter bumped by every owner post, so a turn or speaker
    /// consultation that was already under way can tell it no longer speaks
    /// for the current window. Neither persisted nor part of the wire contract.
    #[serde(skip)]
    #[ts(skip)]
    pub generation: u64,
}

impl RoomWindowState {
    /// Initialize a fresh turn window for a roster of `roster_size` seats with
    /// the cap `window_cap`.
    #[must_use]
    pub fn fresh(roster_size: usize, window_cap: u32) -> Self {
        Self {
            roster_size_at_start: roster_size,
            window_cap,
            window_used: 0,
            per_seat_used: BTreeMap::new(),
            queued_seats: Vec::new(),
            paused_at_cap: false,
            evaluated_seq: 0,
            selector_error: None,
            generation: 0,
        }
    }
}

/// Metadata about the latest meeting minutes written for a room.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomMinutesMeta {
    /// Workspace-relative path under `team/minutes/` of the latest minutes.
    pub shared_path: Option<String>,
    /// Highest message `seq` the latest minutes cover (`0` if never written).
    #[serde(default)]
    #[ts(type = "number")]
    pub archived_at_seq: u64,
    /// Inbox ref of the owner's inbox item for the latest minutes.
    pub inbox_ref: Option<String>,
    /// When the latest minutes were written.
    #[ts(type = "string | null")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// One captured meeting-notes slice: a transcript range, its minutes files,
/// and where they were delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomMeetingRecord {
    /// Meeting capture identifier (`rmtg_...`), also the slice's filename stem.
    pub id: String,
    /// First transcript `seq` included in this slice.
    #[ts(type = "number")]
    pub start_seq: u64,
    /// Last transcript `seq` included in this slice (before any divider).
    #[ts(type = "number")]
    pub end_seq: u64,
    /// `seq` of the "Notes captured" system divider, when the room stayed active.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub divider_seq: Option<u64>,
    /// Workspace-relative path under `team/minutes/` of this slice's notes.
    pub shared_path: String,
    /// Owner inbox ref this slice's notes were delivered under.
    #[serde(default)]
    pub inbox_ref: Option<String>,
    /// Creation timestamp (UTC).
    #[ts(type = "string")]
    pub created_at: DateTime<Utc>,
    /// Last update timestamp (UTC).
    #[ts(type = "string")]
    pub updated_at: DateTime<Utc>,
}

/// Mode for `POST /api/hub/rooms/{id}/capture-notes`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CaptureRoomNotesMode {
    /// Capture everything since the previous capture.
    #[default]
    New,
}

/// Request body for `POST /api/hub/rooms/{id}/capture-notes` (empty body = `{}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CaptureRoomNotesRequest {
    /// Capture mode (defaults to `new`).
    #[serde(default)]
    pub mode: CaptureRoomNotesMode,
}

/// Persistent `room.json` record for a meeting room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomRecord {
    /// Validated room identifier.
    pub id: RoomId,
    /// Human-readable room title.
    pub name: String,
    /// Optional room agenda/topic.
    pub topic: Option<String>,
    /// Active vs archived lifecycle status.
    pub status: RoomStatus,
    /// How the room picks its next speaker.
    #[serde(default)]
    pub routing_mode: RoomRoutingMode,
    /// Creation timestamp (UTC).
    #[ts(type = "string")]
    pub created_at: DateTime<Utc>,
    /// Last metadata or message update timestamp (UTC).
    #[ts(type = "string")]
    pub updated_at: DateTime<Utc>,
    /// Timestamp when the room was archived, or `None` when active.
    #[ts(type = "string | null")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Currently active roster seats.
    pub roster: Vec<RoomSeat>,
    /// All seat IDs that are or were ever on this room's roster.
    #[serde(default)]
    pub historical_participants: Vec<String>,
    /// Highest sequence number written to `transcript.jsonl` (`0` if empty).
    #[ts(type = "number")]
    pub last_seq: u64,
    /// Highest sequence number marked read by the owner.
    #[ts(type = "number")]
    pub last_read_seq: u64,
    /// Agent messages with `seq > last_read_seq` (owner posts and system
    /// notices never count).
    #[serde(default)]
    #[ts(type = "number")]
    pub unread_count: u64,
    /// Highest sequence number delivered to each seat for catch-up deltas.
    #[serde(default)]
    #[ts(type = "{ [key in string]: number }")]
    pub last_seen_seq: BTreeMap<String, u64>,
    /// Current turn window and queue state.
    #[serde(default)]
    pub window: RoomWindowState,
    /// The latest meeting minutes. Rooms on disk from before PR 2 have none.
    #[serde(default)]
    pub minutes: RoomMinutesMeta,
    /// Every captured notes slice, oldest first.
    #[serde(default)]
    pub meetings: Vec<RoomMeetingRecord>,
    /// Highest `seq` already covered by captured notes (a divider's `seq` for
    /// an active room, the last message for an archived one).
    #[serde(default)]
    #[ts(type = "number")]
    pub last_captured_seq: u64,
    /// Whether the room is pinned under `Team -> Rooms` in the left rail.
    /// Rooms on disk from before PR 3 are not pinned.
    #[serde(default)]
    pub pinned: bool,
}

impl RoomRecord {
    /// Advance `last_seen_seq` to `target` (never backward) for each seat in
    /// `seat_ids` — only seats whose sessions were actually flushed.
    pub(crate) fn mark_seats_seen(&mut self, target: u64, seat_ids: &[String]) {
        for seat_id in seat_ids {
            let entry = self.last_seen_seq.entry(seat_id.clone()).or_insert(0);
            *entry = (*entry).max(target);
        }
    }

    /// Highest `seq` already captured into notes. A room archived by a build
    /// without `last_captured_seq` is covered through its archive.
    #[must_use]
    pub fn effective_captured_seq(&self) -> u64 {
        self.last_captured_seq.max(self.minutes.archived_at_seq)
    }

    /// Whether `seat_id` is currently on the active roster or was ever a participant.
    #[must_use]
    pub fn is_participant(&self, seat_id: &str) -> bool {
        self.roster.iter().any(|seat| seat.seat_id == seat_id)
            || self.historical_participants.iter().any(|id| id == seat_id)
    }
}

/// Compact room entry returned in `GET /api/hub/rooms` and `HubEvent::RoomUpdated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomSummary {
    /// Room ID.
    pub id: RoomId,
    /// Room title.
    pub name: String,
    /// Optional topic.
    pub topic: Option<String>,
    /// Active or archived.
    pub status: RoomStatus,
    /// How the room picks its next speaker.
    pub routing_mode: RoomRoutingMode,
    /// Creation timestamp (UTC).
    #[ts(type = "string")]
    pub created_at: DateTime<Utc>,
    /// Last update timestamp (UTC).
    #[ts(type = "string")]
    pub updated_at: DateTime<Utc>,
    /// Archive timestamp (UTC), if archived.
    #[ts(type = "string | null")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Active roster seats.
    pub roster: Vec<RoomSeat>,
    /// Latest message sequence number.
    #[ts(type = "number")]
    pub last_seq: u64,
    /// Unread agent message count.
    #[ts(type = "number")]
    pub unread_count: u64,
    /// True when the current turn window paused at its cap.
    pub paused_at_cap: bool,
    /// Workspace-relative path of the latest meeting minutes, if any.
    #[serde(default)]
    pub minutes_shared_path: Option<String>,
    /// Whether the room is pinned in the rail (the client shows pinned
    /// rooms that are active).
    #[serde(default)]
    pub pinned: bool,
}

impl RoomSummary {
    /// Project a [`RoomRecord`] into a [`RoomSummary`].
    #[must_use]
    pub fn from_record(record: &RoomRecord) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            topic: record.topic.clone(),
            status: record.status,
            routing_mode: record.routing_mode,
            created_at: record.created_at,
            updated_at: record.updated_at,
            archived_at: record.archived_at,
            roster: record.roster.clone(),
            last_seq: record.last_seq,
            unread_count: record.unread_count,
            paused_at_cap: record.window.paused_at_cap,
            minutes_shared_path: record.minutes.shared_path.clone(),
            pinned: record.pinned,
        }
    }
}

/// Full room state returned by room detail, patch, continue, and stop routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomDetail {
    /// Room ID.
    pub id: RoomId,
    /// Room title.
    pub name: String,
    /// Optional topic.
    pub topic: Option<String>,
    /// Active or archived.
    pub status: RoomStatus,
    /// How the room picks its next speaker.
    pub routing_mode: RoomRoutingMode,
    /// Creation timestamp (UTC).
    #[ts(type = "string")]
    pub created_at: DateTime<Utc>,
    /// Last update timestamp (UTC).
    #[ts(type = "string")]
    pub updated_at: DateTime<Utc>,
    /// Archive timestamp (UTC), if archived.
    #[ts(type = "string | null")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Active roster seats.
    pub roster: Vec<RoomSeat>,
    /// All current and past participating seat IDs.
    pub historical_participants: Vec<String>,
    /// Latest message sequence number.
    #[ts(type = "number")]
    pub last_seq: u64,
    /// Last sequence number read by owner.
    #[ts(type = "number")]
    pub last_read_seq: u64,
    /// Unread agent message count.
    #[ts(type = "number")]
    pub unread_count: u64,
    /// Current turn window state.
    pub window: RoomWindowState,
    /// In-flight speaker turn if a seat is currently thinking/running tools.
    pub active_turn: Option<RoomActiveTurn>,
    /// The latest meeting minutes.
    #[serde(default)]
    pub minutes: RoomMinutesMeta,
    /// Every captured notes slice, oldest first.
    #[serde(default)]
    pub meetings: Vec<RoomMeetingRecord>,
    /// Highest `seq` already covered by captured notes.
    #[serde(default)]
    #[ts(type = "number")]
    pub last_captured_seq: u64,
    /// Whether the room is pinned in the rail.
    #[serde(default)]
    pub pinned: bool,
}

impl RoomDetail {
    /// Project a [`RoomRecord`] plus optional live [`RoomActiveTurn`] into a [`RoomDetail`].
    #[must_use]
    pub fn from_record(record: &RoomRecord, active_turn: Option<RoomActiveTurn>) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            topic: record.topic.clone(),
            status: record.status,
            routing_mode: record.routing_mode,
            created_at: record.created_at,
            updated_at: record.updated_at,
            archived_at: record.archived_at,
            roster: record.roster.clone(),
            historical_participants: record.historical_participants.clone(),
            last_seq: record.last_seq,
            last_read_seq: record.last_read_seq,
            unread_count: record.unread_count,
            window: record.window.clone(),
            active_turn,
            minutes: record.minutes.clone(),
            meetings: record.meetings.clone(),
            last_captured_seq: record.last_captured_seq,
            pinned: record.pinned,
        }
    }
}

/// Who authored a [`RoomMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoomMessageKind {
    /// Human owner message.
    Owner,
    /// Agent reply.
    Agent,
    /// Inline system notice.
    System,
}

impl RoomMessageKind {
    /// Lower-case wire name (`owner`, `agent`, `system`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }
}

/// File or image attachment carried on a [`RoomMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomAttachment {
    /// Attachment or upload identifier.
    pub id: String,
    /// Original filename.
    pub filename: String,
    /// MIME type.
    pub mime_type: String,
    /// File size in bytes.
    #[ts(type = "number")]
    pub size: u64,
    /// URL serving the attachment bytes.
    pub url: String,
}

/// One persisted entry in `<rooms_root>/<room_id>/transcript.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomMessage {
    /// 1-based monotonic sequence number within this room.
    #[ts(type = "number")]
    pub seq: u64,
    /// Message ID (`rmsg_...`).
    pub id: String,
    /// Parent room ID.
    pub room_id: RoomId,
    /// Author kind (`owner`, `agent`, `system`).
    pub kind: RoomMessageKind,
    /// Authoring seat ID for agent messages (`None` for owner/system).
    pub seat_id: Option<String>,
    /// Display name shown in the transcript.
    pub author_name: String,
    /// Hosting kind of the authoring seat (`None` for owner/system).
    pub seat_kind: Option<RoomSeatKind>,
    /// Message markdown text.
    pub content: String,
    /// File/image attachments on this message.
    #[serde(default)]
    pub attachments: Vec<RoomAttachment>,
    /// UTC timestamp when the message was appended.
    #[ts(type = "string")]
    pub timestamp: DateTime<Utc>,
}

/// Currently executing seat turn inside a room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomActiveTurn {
    /// Seat currently taking a turn.
    pub seat_id: String,
    /// Display name shown in the typing indicator.
    pub display_name: String,
    /// Seat hosting kind.
    pub seat_kind: RoomSeatKind,
    /// When the turn started (UTC).
    #[ts(type = "string")]
    pub started_at: DateTime<Utc>,
    /// Live tool call description, if executing a tool.
    pub tool_status: Option<String>,
}

/// Eligible seat returned by `GET /api/hub/rooms/candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomRosterCandidate {
    /// Canonical seat ID.
    pub seat_id: String,
    /// Seat hosting kind.
    pub kind: RoomSeatKind,
    /// Display name.
    pub display_name: String,
    /// Short role description, if known.
    #[serde(default)]
    pub role: Option<String>,
    /// Whether the seat is currently running / reachable.
    pub online: bool,
    /// Sibling hub instance slug for sibling A2A candidates.
    #[serde(default)]
    #[ts(optional)]
    pub instance: Option<String>,
}

/// Response for `GET /api/hub/rooms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomListResponse {
    /// All active and archived rooms sorted by `updated_at` descending.
    pub rooms: Vec<RoomSummary>,
}

/// Response for `GET /api/hub/rooms/candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomCandidatesResponse {
    /// Running local agents that can join a room.
    pub candidates: Vec<RoomRosterCandidate>,
}

/// Request body for `POST /api/hub/rooms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateRoomRequest {
    /// Room display name (trimmed, 1..=120 chars).
    pub name: String,
    /// Optional topic/agenda.
    #[serde(default)]
    pub topic: Option<String>,
    /// Initial roster seat IDs (at least 1 required).
    pub seat_ids: Vec<String>,
    /// Speaker routing mode (defaults to `mentions_only`).
    #[serde(default)]
    pub routing_mode: RoomRoutingMode,
    /// Pin the room in the rail (defaults to `false`).
    #[serde(default)]
    pub pinned: bool,
}

/// Request body for `PATCH /api/hub/rooms/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PatchRoomRequest {
    /// Updated room title.
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    /// Updated room topic.
    #[serde(default)]
    #[ts(optional)]
    pub topic: Option<String>,
    /// Updated speaker routing mode.
    #[serde(default)]
    #[ts(optional)]
    pub routing_mode: Option<RoomRoutingMode>,
    /// Seat IDs to add to the active roster.
    #[serde(default)]
    #[ts(optional)]
    pub add_seats: Option<Vec<String>>,
    /// Seat IDs to remove from the active roster.
    #[serde(default)]
    #[ts(optional)]
    pub remove_seats: Option<Vec<String>>,
    /// Pin or unpin the room in the rail.
    #[serde(default)]
    #[ts(optional)]
    pub pinned: Option<bool>,
}

/// Request body for `POST /api/hub/rooms/{id}/read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MarkRoomReadRequest {
    /// Highest sequence number observed by the client.
    #[ts(type = "number")]
    pub seq: u64,
}

/// Request body for `POST /api/hub/rooms/{id}/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PostRoomMessageRequest {
    /// Owner message markdown text.
    pub content: String,
    /// Uploaded file IDs from `/api/hub/uploads` to attach.
    #[serde(default)]
    pub upload_ids: Vec<String>,
}

/// Response for room detail, create, and post routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RoomDetailResponse {
    /// Full room metadata and window state.
    pub room: RoomDetail,
    /// Transcript slice, oldest-to-newest.
    pub messages: Vec<RoomMessage>,
    /// Latest meeting minutes, when the room has any (capture and archive).
    #[serde(default)]
    pub minutes_markdown: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_room_id_rejects_invalid_and_accepts_generated() {
        let generated = generate_room_id();
        assert!(
            validate_room_id(generated.as_str()).is_ok(),
            "generated room id {generated:?} should validate"
        );
        assert!(
            generated.as_str().starts_with("room_"),
            "generated room id {generated:?} should start with room_"
        );
        assert_eq!(
            generated.as_str().len(),
            19,
            "generated room id should be room_ + 14 base36 chars"
        );

        for valid in [
            "room_01jcv8k9m2p4q7",
            "room_abcdefgh",
            "room_0123456789abcdef0123456789abcdef",
        ] {
            assert!(
                validate_room_id(valid).is_ok(),
                "expected {valid:?} to be valid"
            );
        }

        for invalid in [
            "",
            "room_",
            "room_short",
            "room_1234567",
            "room_UPPERCASE",
            "room_01jcv8k9m2p4q7!",
            "../etc",
            "room_../etc0000",
            "other_01jcv8k9m2p4q7",
            "room_0123456789abcdef0123456789abcdef0",
        ] {
            assert!(
                validate_room_id(invalid).is_err(),
                "expected {invalid:?} to be rejected"
            );
        }
    }

    #[test]
    fn window_cap_for_roster_scales_as_ceil_three_halves() {
        let cases = [(1_usize, 2_u32), (2, 3), (3, 5), (4, 6), (5, 8), (7, 11)];
        for (roster_size, expected) in cases {
            assert_eq!(
                window_cap_for_roster(roster_size),
                expected,
                "window_cap_for_roster({roster_size}) should be {expected}"
            );
        }
    }

    #[test]
    fn room_record_json_roundtrip_matches_contract_shape() {
        let now = DateTime::parse_from_rfc3339("2026-11-14T13:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let record = RoomRecord {
            id: RoomId::parse("room_01jcv8k9m2p4q7").unwrap(),
            name: "Weekly Review".to_owned(),
            topic: Some("Priorities".to_owned()),
            status: RoomStatus::Active,
            routing_mode: RoomRoutingMode::MentionsOnly,
            created_at: now,
            updated_at: now,
            archived_at: None,
            roster: vec![RoomSeat {
                seat_id: "agent:scout".to_owned(),
                kind: RoomSeatKind::Local,
                display_name: "Scout".to_owned(),
                role: Some("Researcher".to_owned()),
                instance: None,
            }],
            historical_participants: vec!["agent:scout".to_owned()],
            last_seq: 4,
            last_read_seq: 2,
            unread_count: 1,
            last_seen_seq: BTreeMap::from([("agent:scout".to_owned(), 4)]),
            window: RoomWindowState::fresh(1, 2),
            minutes: RoomMinutesMeta::default(),
            meetings: Vec::new(),
            last_captured_seq: 0,
            pinned: true,
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(
            json.get("id").and_then(serde_json::Value::as_str),
            Some("room_01jcv8k9m2p4q7"),
            "serialized room id must be flat string"
        );
        assert_eq!(
            json.get("status").and_then(serde_json::Value::as_str),
            Some("active"),
            "serialized status must be snake_case"
        );
        let roundtrip: RoomRecord = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, record, "RoomRecord must roundtrip cleanly");
        assert_eq!(roundtrip.unread_count, 1);
    }

    #[test]
    fn validate_room_name_trims_and_enforces_bounds() {
        assert_eq!(
            validate_room_name("  Architecture Sync  ").unwrap(),
            "Architecture Sync",
            "room name should be trimmed"
        );
        assert!(
            validate_room_name("   ").is_err(),
            "blank room name must be rejected"
        );
        let max_len = "a".repeat(MAX_ROOM_NAME_CHARS);
        assert!(
            validate_room_name(&max_len).is_ok(),
            "120-char room name should be accepted"
        );
        let too_long = "a".repeat(MAX_ROOM_NAME_CHARS + 1);
        assert!(
            validate_room_name(&too_long).is_err(),
            "121-char room name must be rejected"
        );
    }

    #[test]
    fn routing_mode_defaults_to_mentions_only_and_detail_unread_is_agent_only() {
        let req: CreateRoomRequest = serde_json::from_value(serde_json::json!({
            "name": "Sync",
            "seat_ids": ["agent:scout"]
        }))
        .unwrap();
        assert_eq!(
            req.routing_mode,
            RoomRoutingMode::MentionsOnly,
            "a create request without routing_mode must default to mentions_only"
        );
        assert_eq!(
            serde_json::to_value(RoomRoutingMode::Auto).unwrap(),
            serde_json::json!("auto"),
            "routing mode must serialize snake_case"
        );
        for kind in [
            (RoomMessageKind::Owner, "owner"),
            (RoomMessageKind::Agent, "agent"),
            (RoomMessageKind::System, "system"),
        ] {
            assert_eq!(kind.0.as_str(), kind.1);
        }
    }

    /// Unwrap a `Result` in a test, failing the test with the error instead of
    /// relying on `unwrap`/`expect` (denied in this crate's new code).
    fn must<T, E: std::fmt::Debug>(outcome: Result<T, E>) -> T {
        match outcome {
            Ok(value) => value,
            Err(err) => panic!("unexpected error: {err:?}"),
        }
    }

    const LEGACY_PR0_ROOM_JSON: &str = r#"{
      "id": "room_01jdhc2w000001",
      "name": "Personal Agent Protocol Blog response",
      "topic": null,
      "status": "archived",
      "pinned": false,
      "instance": "aether",
      "decision_model_fallback": false,
      "created_at": "2026-11-18T21:00:00Z",
      "updated_at": "2026-11-18T21:37:38.414361579Z",
      "archived_at": "2026-11-18T21:37:38.414361579Z",
      "roster": [
        {"seat_id": "agent:vex", "kind": "local", "display_name": "Vex", "role": null}
      ],
      "historical_participants": ["agent:vex"],
      "last_seq": 15,
      "last_read_seq": 15,
      "last_seen_seq": {"agent:vex": 15},
      "minutes": {
        "shared_path": "team/minutes/2026-11-18-personal-agent-protocol-blog-response.md",
        "archived_at_seq": 15,
        "inbox_ref": "vex/user/20261118_meeting_minutes_personal_agent_protocol_blog_response",
        "updated_at": "2026-11-18T21:37:38.414361579Z"
      },
      "meetings": [
        {
          "id": "rmtg_mwmn6zxpzo9w75",
          "start_seq": 1,
          "end_seq": 14,
          "divider_seq": 15,
          "shared_path": "team/minutes/2026-11-18-personal-agent-protocol-blog-response.md",
          "inbox_ref": "vex/user/20261118_meeting_minutes_personal_agent_protocol_blog_response",
          "created_at": "2026-11-18T21:37:38.414361579Z",
          "updated_at": "2026-11-18T21:37:38.414361579Z"
        }
      ],
      "last_captured_seq": 15
    }"#;

    #[test]
    fn validate_meeting_id_and_legacy_room_compat() {
        let generated = generate_meeting_id();
        assert!(
            validate_meeting_id(&generated).is_ok(),
            "generated meeting id {generated:?} should validate"
        );
        assert_eq!(
            generated.len(),
            19,
            "generated meeting id should be rmtg_ + 14 base36 chars"
        );
        for invalid in [
            "",
            "rmtg_",
            "rmtg_ABC",
            "../etc",
            "rmtg_../etc",
            "room_12345678",
        ] {
            assert!(
                matches!(
                    validate_meeting_id(invalid),
                    Err(RoomValidationError::InvalidMeetingId(_))
                ),
                "expected {invalid:?} to be rejected"
            );
        }

        // A PR 1 record has none of the minutes fields: they default.
        let now = must(DateTime::parse_from_rfc3339("2026-11-14T13:30:00Z")).with_timezone(&Utc);
        let pr1 = RoomRecord {
            id: RoomId::parse("room_01jcv8k9m2p4q7").unwrap_or_else(|e| panic!("{e}")),
            name: "Kitchen Table".to_owned(),
            topic: None,
            status: RoomStatus::Active,
            routing_mode: RoomRoutingMode::MentionsOnly,
            created_at: now,
            updated_at: now,
            archived_at: None,
            roster: Vec::new(),
            historical_participants: Vec::new(),
            last_seq: 4,
            last_read_seq: 2,
            unread_count: 1,
            last_seen_seq: BTreeMap::new(),
            window: RoomWindowState::fresh(1, 2),
            minutes: RoomMinutesMeta::default(),
            meetings: Vec::new(),
            last_captured_seq: 0,
            pinned: false,
        };
        let mut pr1_json = must(serde_json::to_value(&pr1));
        for field in ["minutes", "meetings", "last_captured_seq", "pinned"] {
            if let Some(obj) = pr1_json.as_object_mut() {
                assert!(obj.remove(field).is_some(), "{field} must serialize");
            }
        }
        let loaded: RoomRecord = must(serde_json::from_value(pr1_json));
        assert_eq!(loaded.minutes, RoomMinutesMeta::default());
        assert!(loaded.meetings.is_empty(), "no meetings on a PR 1 record");
        assert_eq!(loaded.last_captured_seq, 0);
        assert_eq!(loaded.effective_captured_seq(), 0);

        // A legacy PR 0 record: extra fields ignored, minutes state kept.
        let legacy: RoomRecord = must(serde_json::from_str(LEGACY_PR0_ROOM_JSON));
        assert_eq!(legacy.status, RoomStatus::Archived);
        assert_eq!(legacy.routing_mode, RoomRoutingMode::MentionsOnly);
        assert_eq!(legacy.meetings.len(), 1);
        let meeting = legacy
            .meetings
            .first()
            .unwrap_or_else(|| panic!("legacy meeting record missing"));
        assert_eq!(meeting.id, "rmtg_mwmn6zxpzo9w75");
        assert_eq!(meeting.divider_seq, Some(15));
        assert_eq!(
            meeting
                .inbox_ref
                .as_deref()
                .unwrap_or_else(|| panic!("legacy inbox_ref missing")),
            "vex/user/20261118_meeting_minutes_personal_agent_protocol_blog_response"
        );
        assert_eq!(legacy.effective_captured_seq(), 15);

        // A meeting record older than `divider_seq`/`inbox_ref` still loads.
        let older: RoomMeetingRecord = must(serde_json::from_str(
            r#"{"id":"rmtg_00000000000001","start_seq":1,"end_seq":2,
                "shared_path":"team/minutes/x.md","created_at":"2026-11-18T21:37:38Z",
                "updated_at":"2026-11-18T21:37:38Z"}"#,
        ));
        assert_eq!(older.divider_seq, None);
        assert_eq!(older.inbox_ref, None);

        // A partial `minutes` block without `archived_at_seq` defaults to 0.
        let partial_minutes: RoomMinutesMeta = must(serde_json::from_str(
            r#"{"shared_path":"team/minutes/x.md"}"#,
        ));
        assert_eq!(partial_minutes.archived_at_seq, 0);
        assert_eq!(
            partial_minutes.shared_path.as_deref(),
            Some("team/minutes/x.md")
        );
    }

    #[test]
    fn minutes_fields_project_into_summary_detail_and_response() {
        let legacy: RoomRecord = must(serde_json::from_str(LEGACY_PR0_ROOM_JSON));

        let summary = RoomSummary::from_record(&legacy);
        assert_eq!(
            summary.minutes_shared_path.as_deref(),
            Some("team/minutes/2026-11-18-personal-agent-protocol-blog-response.md")
        );
        let detail = RoomDetail::from_record(&legacy, None);
        assert_eq!(detail.meetings, legacy.meetings);
        assert_eq!(detail.last_captured_seq, 15);

        let req: CaptureRoomNotesRequest = must(serde_json::from_str("{}"));
        assert_eq!(req.mode, CaptureRoomNotesMode::New);
        let response = RoomDetailResponse {
            room: detail.clone(),
            messages: Vec::new(),
            minutes_markdown: None,
        };
        let response_json = must(serde_json::to_value(&response));
        assert_eq!(
            response_json.get("minutes_markdown"),
            Some(&serde_json::Value::Null),
            "minutes_markdown is an explicit nullable field"
        );
        assert!(
            response_json.get("decision_model_active").is_none(),
            "decision_model_active stays out of the wire contract"
        );
        // PR 3: a legacy PR 0 record with `pinned` set loads it; one without
        // the field is not pinned, and local seats carry no instance.
        assert!(!legacy.pinned, "the legacy record's stored flag loads");
        let mut pinned_record = legacy.clone();
        pinned_record.pinned = true;
        assert!(RoomSummary::from_record(&pinned_record).pinned);
        assert!(RoomDetail::from_record(&pinned_record, None).pinned);
        assert_eq!(
            must(serde_json::to_value(&pinned_record)).get("pinned"),
            Some(&serde_json::Value::Bool(true))
        );
        let mut unpinned_json = must(serde_json::to_value(&legacy));
        if let Some(obj) = unpinned_json.as_object_mut() {
            assert!(obj.remove("pinned").is_some());
        }
        let unpinned: RoomRecord = must(serde_json::from_value(unpinned_json));
        assert!(
            !unpinned.pinned,
            "a record without `pinned` defaults to false"
        );
        assert!(
            unpinned.roster.iter().all(|seat| seat.instance.is_none()),
            "a seat without `instance` defaults to None"
        );
        let mut legacy_seat = must(serde_json::to_value(legacy.roster.first().cloned()));
        if let Some(obj) = legacy_seat.as_object_mut() {
            assert!(obj.remove("instance").is_some());
        }
        let seat: RoomSeat = must(serde_json::from_value(legacy_seat));
        assert_eq!(
            seat.instance, None,
            "a seat without `instance` defaults to None"
        );

        let create: CreateRoomRequest = must(serde_json::from_str(
            r#"{"name":"Sync","seat_ids":["agent:scout"]}"#,
        ));
        assert!(
            !create.pinned,
            "a create request without pinned defaults to false"
        );
        let patch: PatchRoomRequest = must(serde_json::from_str("{}"));
        assert_eq!(
            patch.pinned, None,
            "an absent patch field leaves the flag alone"
        );
    }
}
