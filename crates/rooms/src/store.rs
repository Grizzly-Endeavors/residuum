//! On-disk persistence for meeting rooms under `<hub_dir>/rooms/<room_id>/`.
//!
//! Each room is a directory holding `room.json` (metadata, rewritten
//! atomically), `transcript.jsonl` (append-only, one JSON message per line)
//! and `attachments/<id>/<filename>` (bytes the owner attached to a message).
//!
//! The transcript file is read line by line and each line is decoded on its
//! own, like `residuum-inference`'s usage records: a line torn by a crash is
//! skipped with a warning instead of costing the whole room's history.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use residuum_core::util::fs::atomic_write;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::RwLock;

use crate::types::{
    RoomAttachment, RoomMessage, RoomMessageKind, RoomRecord, RoomSeatKind, RoomSummary,
    RoomValidationError, generate_message_id, sanitize_attachment_filename, validate_meeting_id,
    validate_room_id,
};

/// A room directory that could not be loaded at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomLoadError {
    /// Directory name the room was expected under.
    pub room_id: String,
    /// What went wrong reading its `room.json` or transcript.
    pub error: String,
}

/// Errors returned by [`RoomStore`] operations.
#[derive(Debug, Error)]
pub enum RoomStoreError {
    /// The supplied room ID failed validation.
    #[error(transparent)]
    InvalidRoomId(#[from] RoomValidationError),
    /// No room exists with the requested ID.
    #[error("room '{0}' not found")]
    NotFound(String),
    /// A room with that ID already exists.
    #[error("room '{0}' already exists")]
    AlreadyExists(String),
    /// Filesystem I/O failure.
    #[error("room store io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("room store serialization error: {0}")]
    Json(#[from] serde_json::Error),
    /// Atomic write failure.
    #[error("room store write error: {0}")]
    Write(String),
}

/// Input payload for appending a new message to a room's transcript.
#[derive(Debug, Clone)]
pub struct NewRoomMessage {
    /// Author kind (`owner`, `agent`, `system`).
    pub kind: RoomMessageKind,
    /// Authoring seat ID (`None` for owner/system).
    pub seat_id: Option<String>,
    /// Display name recorded on the message.
    pub author_name: String,
    /// Seat hosting kind (`None` for owner/system).
    pub seat_kind: Option<RoomSeatKind>,
    /// Markdown message text.
    pub content: String,
    /// Attached files/images.
    pub attachments: Vec<RoomAttachment>,
    /// Explicit timestamp override; defaults to `Utc::now()` when `None`.
    pub timestamp: Option<DateTime<Utc>>,
}

/// Persistent room store backed by `<rooms_root>/<room_id>/`.
#[derive(Debug)]
pub struct RoomStore {
    rooms_root: PathBuf,
    rooms: RwLock<BTreeMap<String, RoomRecord>>,
    load_errors: Mutex<Vec<RoomLoadError>>,
}

impl RoomStore {
    /// Open the room store at `rooms_root`, creating it if missing and loading all
    /// valid persisted rooms. A room whose `room.json` is corrupt or unreadable is
    /// skipped, logged at `error`, and recorded in [`Self::load_errors`].
    ///
    /// # Errors
    /// Returns [`RoomStoreError::Io`] if `rooms_root` cannot be created or read.
    pub async fn open(rooms_root: PathBuf) -> Result<Self, RoomStoreError> {
        tokio::fs::create_dir_all(&rooms_root).await?;
        let mut rooms = BTreeMap::new();
        let mut load_errors = Vec::new();
        let mut entries = tokio::fs::read_dir(&rooms_root).await?;
        while let Some(entry) = entries.next_entry().await? {
            let file_type = entry.file_type().await?;
            if !file_type.is_dir() {
                continue;
            }
            let dir_name = entry.file_name();
            let Some(dir_str) = dir_name.to_str() else {
                continue;
            };
            if dir_str.starts_with('.') {
                continue;
            }
            let room_dir = entry.path();
            if validate_room_id(dir_str).is_err() {
                tracing::warn!(dir = %dir_str, "skipping non-room directory under rooms_root");
                continue;
            }
            match load_room_from_dir(&room_dir, dir_str).await {
                Ok(record) => {
                    rooms.insert(record.id.to_string(), record);
                }
                Err(err) => {
                    tracing::error!(
                        room_id = dir_str,
                        path = %room_dir.display(),
                        error = %err,
                        "failed to load room record on startup; room skipped and left on disk"
                    );
                    load_errors.push(RoomLoadError {
                        room_id: dir_str.to_owned(),
                        error: err.to_string(),
                    });
                }
            }
        }
        Ok(Self {
            rooms_root,
            rooms: RwLock::new(rooms),
            load_errors: Mutex::new(load_errors),
        })
    }

    /// Create an empty [`RoomStore`] synchronously on a fresh directory (test-support helper).
    ///
    /// # Errors
    /// Returns [`std::io::Error`] if `rooms_root` cannot be created.
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_empty_sync(rooms_root: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&rooms_root)?;
        Ok(Self {
            rooms_root,
            rooms: RwLock::new(BTreeMap::new()),
            load_errors: Mutex::new(Vec::new()),
        })
    }

    /// Root directory where room subdirectories are stored.
    #[must_use]
    pub fn rooms_root(&self) -> &Path {
        &self.rooms_root
    }

    /// Rooms found on disk at startup that could not be loaded.
    #[must_use]
    pub fn load_errors(&self) -> Vec<RoomLoadError> {
        self.load_errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// List all room records sorted by `updated_at` descending.
    pub async fn list_records(&self) -> Vec<RoomRecord> {
        let guard = self.rooms.read().await;
        let mut list: Vec<RoomRecord> = guard.values().cloned().collect();
        drop(guard);
        list.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    /// List all room summaries sorted by `updated_at` descending.
    pub async fn list_summaries(&self) -> Vec<RoomSummary> {
        self.list_records()
            .await
            .iter()
            .map(RoomSummary::from_record)
            .collect()
    }

    /// Fetch a single room record by ID.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`] or [`RoomStoreError::NotFound`].
    pub async fn get_record(&self, room_id: &str) -> Result<RoomRecord, RoomStoreError> {
        validate_room_id(room_id)?;
        let guard = self.rooms.read().await;
        guard
            .get(room_id)
            .cloned()
            .ok_or_else(|| RoomStoreError::NotFound(room_id.to_owned()))
    }

    /// Persist a newly created room record atomically under `<rooms_root>/<id>/room.json`.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::AlreadyExists`] or an I/O/serialization error.
    pub async fn create_room(&self, record: RoomRecord) -> Result<RoomRecord, RoomStoreError> {
        let key = record.id.to_string();
        validate_room_id(&key)?;
        let mut guard = self.rooms.write().await;
        if guard.contains_key(&key) {
            return Err(RoomStoreError::AlreadyExists(key));
        }
        let dir = self.room_dir(&key);
        tokio::fs::create_dir_all(&dir).await?;
        write_room_json(&dir, &record).await?;
        guard.insert(key, record.clone());
        Ok(record)
    }

    /// Mutate an existing room record under the store write lock and persist it
    /// atomically.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or write errors.
    pub async fn update_record<F, R>(
        &self,
        room_id: &str,
        mutate: F,
    ) -> Result<(RoomRecord, R), RoomStoreError>
    where
        F: FnOnce(&mut RoomRecord) -> R,
    {
        self.try_update_record(room_id, |record| Ok::<R, RoomStoreError>(mutate(record)))
            .await
    }

    /// Fallibly mutate an existing room record under the store write lock and
    /// persist it atomically only when `mutate` returns `Ok`.
    ///
    /// # Errors
    /// Returns `E` when `mutate` fails, or a [`RoomStoreError`] converted into
    /// `E` on invalid room ID, missing room, or persistence failure.
    pub async fn try_update_record<F, R, E>(
        &self,
        room_id: &str,
        mutate: F,
    ) -> Result<(RoomRecord, R), E>
    where
        E: From<RoomStoreError>,
        F: FnOnce(&mut RoomRecord) -> Result<R, E>,
    {
        validate_room_id(room_id).map_err(RoomStoreError::from)?;
        let mut guard = self.rooms.write().await;
        let existing = guard
            .get(room_id)
            .ok_or_else(|| RoomStoreError::NotFound(room_id.to_owned()))?;
        let mut updated = existing.clone();
        let outcome = mutate(&mut updated)?;
        let dir = self.room_dir(room_id);
        write_room_json(&dir, &updated).await?;
        guard.insert(room_id.to_owned(), updated.clone());
        Ok((updated, outcome))
    }

    /// Advance the owner's read cursor to `min(seq, last_seq)` and recompute the
    /// unread count (agent messages only, Decision 8). A partial advance reads
    /// the transcript window it covers to count the agent messages inside it.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn mark_read(&self, room_id: &str, seq: u64) -> Result<RoomRecord, RoomStoreError> {
        validate_room_id(room_id)?;
        let mut guard = self.rooms.write().await;
        let existing = guard
            .get(room_id)
            .ok_or_else(|| RoomStoreError::NotFound(room_id.to_owned()))?;
        let target = seq.min(existing.last_seq);
        if target <= existing.last_read_seq {
            return Ok(existing.clone());
        }
        let unread_count = if target == existing.last_seq {
            0
        } else {
            let raw = read_transcript_bytes(&self.room_dir(room_id)).await?;
            count_unread_agent_messages(&raw, target)
        };
        let mut updated = existing.clone();
        updated.last_read_seq = target;
        updated.unread_count = unread_count;
        let dir = self.room_dir(room_id);
        write_room_json(&dir, &updated).await?;
        guard.insert(room_id.to_owned(), updated.clone());
        Ok(updated)
    }

    /// Append a message to `transcript.jsonl`, advance `last_seq` and the read
    /// cursors, and persist `room.json`. The transcript line is written under
    /// the store lock after a check that the file ends with a newline, so a
    /// line a crash left torn never swallows the next message.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    /// A failure leaves the in-memory record unchanged.
    pub async fn append_message(
        &self,
        room_id: &str,
        draft: NewRoomMessage,
    ) -> Result<(RoomRecord, RoomMessage), RoomStoreError> {
        validate_room_id(room_id)?;
        let mut guard = self.rooms.write().await;
        let existing = guard
            .get(room_id)
            .ok_or_else(|| RoomStoreError::NotFound(room_id.to_owned()))?;
        let mut updated = existing.clone();
        let seq = updated.last_seq.saturating_add(1);
        let timestamp = draft.timestamp.unwrap_or_else(Utc::now);
        let message = RoomMessage {
            seq,
            id: generate_message_id(),
            room_id: updated.id.clone(),
            kind: draft.kind,
            seat_id: draft.seat_id.clone(),
            author_name: draft.author_name,
            seat_kind: draft.seat_kind,
            content: draft.content,
            attachments: draft.attachments,
            timestamp,
        };

        let dir = self.room_dir(room_id);
        append_transcript_line(&dir, &message).await?;

        updated.last_seq = seq;
        if timestamp > updated.updated_at {
            updated.updated_at = timestamp;
        }
        match message.kind {
            RoomMessageKind::Owner => {
                // The owner just posted: every earlier message is read.
                updated.last_read_seq = seq;
                updated.unread_count = 0;
            }
            // `last_seen_seq` stays untouched: the room service alone records
            // what a seat was shown, and an agent's own reply must not hide an
            // owner post that landed while that seat was replying.
            RoomMessageKind::Agent => {
                updated.unread_count = updated.unread_count.saturating_add(1);
            }
            RoomMessageKind::System => {}
        }

        guard.insert(room_id.to_owned(), updated.clone());
        write_room_json(&dir, &updated).await?;
        Ok((updated, message))
    }

    /// Read up to `limit` messages (with `seq < before_seq` if supplied), ordered oldest-to-newest.
    /// Unreadable transcript lines are skipped with a warning.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn read_messages(
        &self,
        room_id: &str,
        limit: usize,
        before_seq: Option<u64>,
    ) -> Result<Vec<RoomMessage>, RoomStoreError> {
        let mut all = self.read_messages_after(room_id, 0).await?;
        if let Some(bound) = before_seq {
            all.retain(|m| m.seq < bound);
        }
        if all.len() > limit {
            let start = all.len() - limit;
            all.drain(..start);
        }
        Ok(all)
    }

    /// Read all persisted messages with `seq > after_seq`, ordered oldest-to-newest.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn read_messages_after(
        &self,
        room_id: &str,
        after_seq: u64,
    ) -> Result<Vec<RoomMessage>, RoomStoreError> {
        validate_room_id(room_id)?;
        let raw = {
            let guard = self.rooms.read().await;
            if !guard.contains_key(room_id) {
                return Err(RoomStoreError::NotFound(room_id.to_owned()));
            }
            read_transcript_bytes(&self.room_dir(room_id)).await?
        };
        Ok(decode_transcript(&raw, room_id)
            .filter(|m| m.seq > after_seq)
            .collect())
    }

    /// Save an attachment's bytes under `<room>/attachments/<id>/` and return
    /// the attachment metadata to carry on a message.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn write_attachment(
        &self,
        room_id: &str,
        attachment_id: &str,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<RoomAttachment, RoomStoreError> {
        validate_room_id(room_id)?;
        let safe_id = sanitize_attachment_filename(attachment_id);
        let safe_name = sanitize_attachment_filename(filename);
        if safe_id.is_empty() {
            return Err(RoomStoreError::Write(
                "attachment id has no usable filename characters".to_owned(),
            ));
        }
        {
            let guard = self.rooms.read().await;
            if !guard.contains_key(room_id) {
                return Err(RoomStoreError::NotFound(room_id.to_owned()));
            }
        }
        let dir = self.room_dir(room_id).join("attachments").join(&safe_id);
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(&safe_name);
        atomic_write(&path, bytes)
            .await
            .map_err(|err| RoomStoreError::Write(err.to_string()))?;
        // The URL matches the hub's real download route, which stops at the
        // attachment id and ignores anything after it.
        let url = format!("/api/hub/rooms/{room_id}/attachments/{safe_id}");
        Ok(RoomAttachment {
            id: safe_id,
            filename: safe_name,
            mime_type: mime_type.to_owned(),
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            url,
        })
    }

    /// Path of a saved attachment's bytes, if the file exists.
    pub async fn attachment_path(&self, room_id: &str, att: &RoomAttachment) -> Option<PathBuf> {
        let path = self
            .room_dir(room_id)
            .join("attachments")
            .join(&att.id)
            .join(&att.filename);
        match tokio::fs::metadata(&path).await {
            Ok(meta) if meta.is_file() => Some(path),
            _ => None,
        }
    }

    /// Atomically write `<rooms_root>/<room_id>/minutes.md`, the latest-minutes cache.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or write errors.
    pub async fn write_minutes(&self, room_id: &str, markdown: &str) -> Result<(), RoomStoreError> {
        validate_room_id(room_id)?;
        let guard = self.rooms.write().await;
        if !guard.contains_key(room_id) {
            return Err(RoomStoreError::NotFound(room_id.to_owned()));
        }
        let path = self.room_dir(room_id).join("minutes.md");
        atomic_write(&path, markdown.as_bytes())
            .await
            .map_err(|err| RoomStoreError::Write(err.to_string()))
    }

    /// Read `<rooms_root>/<room_id>/minutes.md`, or `None` when never written.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn read_minutes(&self, room_id: &str) -> Result<Option<String>, RoomStoreError> {
        validate_room_id(room_id)?;
        let guard = self.rooms.read().await;
        if !guard.contains_key(room_id) {
            return Err(RoomStoreError::NotFound(room_id.to_owned()));
        }
        read_optional_text(&self.room_dir(room_id).join("minutes.md")).await
    }

    /// Atomically write one immutable notes slice to
    /// `<rooms_root>/<room_id>/meetings/<meeting_id>.md`.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`] (also for an invalid
    /// `meeting_id`), [`RoomStoreError::NotFound`], or write errors.
    pub async fn write_meeting_minutes(
        &self,
        room_id: &str,
        meeting_id: &str,
        markdown: &str,
    ) -> Result<(), RoomStoreError> {
        validate_room_id(room_id)?;
        validate_meeting_id(meeting_id)?;
        let guard = self.rooms.write().await;
        if !guard.contains_key(room_id) {
            return Err(RoomStoreError::NotFound(room_id.to_owned()));
        }
        let meetings_dir = self.room_dir(room_id).join("meetings");
        tokio::fs::create_dir_all(&meetings_dir).await?;
        let path = meetings_dir.join(format!("{meeting_id}.md"));
        atomic_write(&path, markdown.as_bytes())
            .await
            .map_err(|err| RoomStoreError::Write(err.to_string()))
    }

    /// Read `<rooms_root>/<room_id>/meetings/<meeting_id>.md`, or `None` when absent.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`] (also for an invalid
    /// `meeting_id`), [`RoomStoreError::NotFound`], or I/O errors.
    ///
    /// Nothing in the workspace reads one slice back yet: a room's latest
    /// minutes come from [`Self::read_minutes`], and earlier slices are read
    /// from `team/minutes/`. Kept for the tests that pin the on-disk format.
    #[cfg(test)]
    pub async fn read_meeting_minutes(
        &self,
        room_id: &str,
        meeting_id: &str,
    ) -> Result<Option<String>, RoomStoreError> {
        validate_room_id(room_id)?;
        validate_meeting_id(meeting_id)?;
        let guard = self.rooms.read().await;
        if !guard.contains_key(room_id) {
            return Err(RoomStoreError::NotFound(room_id.to_owned()));
        }
        read_optional_text(
            &self
                .room_dir(room_id)
                .join("meetings")
                .join(format!("{meeting_id}.md")),
        )
        .await
    }

    /// Delete `<rooms_root>/<room_id>/` and remove the room from memory.
    ///
    /// # Errors
    /// Returns [`RoomStoreError::InvalidRoomId`], [`RoomStoreError::NotFound`], or I/O errors.
    pub async fn delete_room(&self, room_id: &str) -> Result<(), RoomStoreError> {
        validate_room_id(room_id)?;
        let mut guard = self.rooms.write().await;
        if guard.remove(room_id).is_none() {
            return Err(RoomStoreError::NotFound(room_id.to_owned()));
        }
        let dir = self.room_dir(room_id);
        match tokio::fs::remove_dir_all(&dir).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(RoomStoreError::Io(err)),
        }
    }

    fn room_dir(&self, room_id: &str) -> PathBuf {
        self.rooms_root.join(room_id)
    }
}

async fn read_transcript_bytes(room_dir: &Path) -> Result<Vec<u8>, RoomStoreError> {
    let path = room_dir.join("transcript.jsonl");
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(RoomStoreError::Io(err)),
    };
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).await?;
    Ok(raw)
}

fn decode_transcript<'a>(
    raw: &'a [u8],
    room_id: &'a str,
) -> impl Iterator<Item = RoomMessage> + 'a {
    raw.split(|byte| *byte == b'\n')
        .enumerate()
        .filter(|(_, line)| !line.trim_ascii().is_empty())
        .filter_map(
            move |(index, line)| match serde_json::from_slice::<RoomMessage>(line) {
                Ok(message) => Some(message),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        room_id,
                        line = index + 1,
                        "skipping unreadable room transcript line"
                    );
                    None
                }
            },
        )
}

fn count_unread_agent_messages(raw: &[u8], target_read_seq: u64) -> u64 {
    decode_transcript(raw, "")
        .filter(|m| m.kind == RoomMessageKind::Agent && m.seq > target_read_seq)
        .count() as u64
}

async fn read_optional_text(path: &Path) -> Result<Option<String>, RoomStoreError> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(RoomStoreError::Io(err)),
    }
}

async fn write_room_json(room_dir: &Path, record: &RoomRecord) -> Result<(), RoomStoreError> {
    let bytes = serde_json::to_vec_pretty(record)?;
    atomic_write(&room_dir.join("room.json"), &bytes)
        .await
        .map_err(|err| RoomStoreError::Write(err.to_string()))
}

/// Append `message` as one JSON line, first ending a line a crash left
/// unterminated so the new message starts on a line of its own.
async fn append_transcript_line(
    room_dir: &Path,
    message: &RoomMessage,
) -> Result<(), RoomStoreError> {
    let path = room_dir.join("transcript.jsonl");
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)
        .await?;
    let mut line = serde_json::to_string(message)?;
    line.push('\n');
    let mut buf = String::with_capacity(line.len() + 1);
    if file.metadata().await?.len() > 0 {
        file.seek(std::io::SeekFrom::End(-1)).await?;
        let mut last = [0_u8; 1];
        file.read_exact(&mut last).await?;
        if last != *b"\n" {
            buf.push('\n');
        }
    }
    buf.push_str(&line);
    file.write_all(buf.as_bytes()).await?;
    // `tokio::fs::File` hands the write to a blocking thread; `flush` waits
    // for it, so a reader that follows sees the message.
    file.flush().await?;
    Ok(())
}

async fn load_room_from_dir(room_dir: &Path, dir_name: &str) -> Result<RoomRecord, RoomStoreError> {
    let raw = tokio::fs::read_to_string(room_dir.join("room.json")).await?;
    let mut record: RoomRecord = serde_json::from_str(&raw)?;
    if record.id.as_str() != dir_name {
        return Err(RoomStoreError::InvalidRoomId(
            RoomValidationError::InvalidRoomId(record.id.to_string()),
        ));
    }
    let transcript = read_transcript_bytes(room_dir).await?;
    let mut max_seq: Option<u64> = None;
    let mut unread_count: u64 = 0;
    for msg in decode_transcript(&transcript, dir_name) {
        max_seq = Some(max_seq.map_or(msg.seq, |prev| prev.max(msg.seq)));
        if msg.kind == RoomMessageKind::Agent && msg.seq > record.last_read_seq {
            unread_count = unread_count.saturating_add(1);
        }
    }
    if let Some(transcript_seq) = max_seq
        && transcript_seq > record.last_seq
    {
        tracing::warn!(
            room_id = %record.id,
            room_json_seq = record.last_seq,
            transcript_seq,
            "transcript.jsonl ahead of room.json on startup; advancing last_seq"
        );
        record.last_seq = transcript_seq;
    }
    record.unread_count = unread_count;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        RoomMinutesMeta, RoomRoutingMode, RoomSeat, RoomSeatKind, RoomStatus, RoomWindowState,
        generate_room_id,
    };

    fn sample_record(now: DateTime<Utc>) -> RoomRecord {
        RoomRecord {
            id: generate_room_id(),
            name: "Design Sync".to_owned(),
            topic: Some("Wire types and store".to_owned()),
            status: RoomStatus::Active,
            routing_mode: RoomRoutingMode::MentionsOnly,
            created_at: now,
            updated_at: now,
            archived_at: None,
            roster: vec![RoomSeat {
                seat_id: "agent:scout".to_owned(),
                kind: RoomSeatKind::Local,
                display_name: "Scout".to_owned(),
                role: Some("Research".to_owned()),
                instance: None,
            }],
            historical_participants: vec!["agent:scout".to_owned()],
            last_seq: 0,
            last_read_seq: 0,
            unread_count: 0,
            last_seen_seq: BTreeMap::new(),
            window: RoomWindowState::fresh(1, 2),
            minutes: RoomMinutesMeta::default(),
            meetings: Vec::new(),
            last_captured_seq: 0,
            pinned: false,
        }
    }

    fn msg(
        kind: RoomMessageKind,
        seat_id: Option<&str>,
        content: &str,
        timestamp: DateTime<Utc>,
    ) -> NewRoomMessage {
        NewRoomMessage {
            kind,
            seat_id: seat_id.map(str::to_owned),
            author_name: seat_id.unwrap_or("Owner").to_owned(),
            seat_kind: seat_id.map(|_| RoomSeatKind::Local),
            content: content.to_owned(),
            attachments: Vec::new(),
            timestamp: Some(timestamp),
        }
    }

    #[tokio::test]
    async fn room_store_create_append_reload_and_unread_counts_agent_only() {
        let temp = tempfile::tempdir().unwrap();
        let rooms_root = temp.path().join("rooms");
        let now = Utc::now();

        let store = RoomStore::open(rooms_root.clone()).await.unwrap();
        assert!(
            store.list_records().await.is_empty(),
            "fresh store should start empty"
        );

        let record = sample_record(now);
        let room_id = record.id.to_string();
        store.create_room(record).await.unwrap();
        assert_eq!(
            store.get_record(&room_id).await.unwrap().name,
            "Design Sync"
        );

        let (rec1, msg1) = store
            .append_message(
                &room_id,
                msg(RoomMessageKind::Owner, None, "@scout status?", now),
            )
            .await
            .unwrap();
        assert_eq!(msg1.seq, 1, "first message seq must be 1");
        assert_eq!(rec1.last_read_seq, 1);
        assert_eq!(rec1.unread_count, 0, "owner post must have 0 unread");

        store
            .append_message(&room_id, msg(RoomMessageKind::System, None, "notice", now))
            .await
            .unwrap();
        let (rec2, msg2) = store
            .append_message(
                &room_id,
                msg(
                    RoomMessageKind::Agent,
                    Some("agent:scout"),
                    "All clear.",
                    now,
                ),
            )
            .await
            .unwrap();
        assert_eq!(msg2.seq, 3, "seqs count every kind of message");
        assert_eq!(rec2.unread_count, 1, "only the agent reply is unread");
        assert_eq!(
            rec2.last_seen_seq.get("agent:scout"),
            None,
            "appending a reply never moves a seat's read cursor"
        );

        let reloaded = RoomStore::open(rooms_root).await.unwrap();
        let rec = reloaded.get_record(&room_id).await.unwrap();
        assert_eq!(rec.last_seq, 3);
        assert_eq!(rec.unread_count, 1, "reload must preserve unread_count");
        assert_eq!(reloaded.load_errors().len(), 0);
        let slice = reloaded.read_messages(&room_id, 2, None).await.unwrap();
        assert_eq!(slice.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![2, 3]);
        let before = reloaded.read_messages(&room_id, 10, Some(3)).await.unwrap();
        assert_eq!(before.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![1, 2]);
        let after = reloaded.read_messages_after(&room_id, 1).await.unwrap();
        assert_eq!(after.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![2, 3]);

        let partial = reloaded.mark_read(&room_id, 2).await.unwrap();
        assert_eq!(
            partial.unread_count, 1,
            "reading through seq 2 leaves the agent reply unread"
        );
        let full = reloaded.mark_read(&room_id, 99).await.unwrap();
        assert_eq!(full.last_read_seq, 3, "mark_read must clamp to last_seq");
        assert_eq!(full.unread_count, 0);

        store
            .append_message(
                &room_id,
                msg(RoomMessageKind::Agent, Some("agent:scout"), "again", now),
            )
            .await
            .unwrap();
        let (rec4, _) = store
            .append_message(&room_id, msg(RoomMessageKind::Owner, None, "thanks", now))
            .await
            .unwrap();
        assert_eq!(
            rec4.unread_count, 0,
            "an owner post reads everything before it"
        );
    }

    #[tokio::test]
    async fn corrupt_transcript_lines_are_skipped_not_fatal() {
        let temp = tempfile::tempdir().unwrap();
        let rooms_root = temp.path().join("rooms");
        let now = Utc::now();
        let store = RoomStore::open(rooms_root.clone()).await.unwrap();
        let record = sample_record(now);
        let room_id = record.id.to_string();
        store.create_room(record).await.unwrap();
        let (_, first) = store
            .append_message(&room_id, msg(RoomMessageKind::Owner, None, "one", now))
            .await
            .unwrap();
        let path = rooms_root.join(&room_id).join("transcript.jsonl");
        // Simulate a crash mid-write: a torn line with no trailing newline.
        let mut torn = tokio::fs::read_to_string(&path).await.unwrap();
        torn.push_str("{\"seq\":2,\"id\":\"rmsg_tor");
        tokio::fs::write(&path, torn).await.unwrap();

        let before = store.read_messages_after(&room_id, 0).await.unwrap();
        assert_eq!(before, vec![first.clone()], "the torn line is skipped");

        // The next append repairs the file boundary instead of concatenating.
        let (rec, second) = store
            .append_message(
                &room_id,
                msg(RoomMessageKind::Agent, Some("agent:scout"), "two", now),
            )
            .await
            .unwrap();
        assert_eq!(second.seq, 2);
        assert_eq!(rec.unread_count, 1);
        let after = store.read_messages_after(&room_id, 0).await.unwrap();
        assert_eq!(after, vec![first, second], "both whole lines decode");
        let reloaded = RoomStore::open(rooms_root).await.unwrap();
        assert_eq!(reloaded.load_errors().len(), 0);
    }

    #[tokio::test]
    async fn corrupt_room_json_is_recorded_in_load_errors_not_silently_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let rooms_root = temp.path().join("rooms");
        let now = Utc::now();
        let store = RoomStore::open(rooms_root.clone()).await.unwrap();
        let good = sample_record(now);
        let bad = sample_record(now);
        let (bad_id, good_id) = (bad.id.to_string(), good.id.to_string());
        store.create_room(good).await.unwrap();
        store.create_room(bad).await.unwrap();
        tokio::fs::write(rooms_root.join(&bad_id).join("room.json"), "{not json")
            .await
            .unwrap();

        let reloaded = RoomStore::open(rooms_root).await.unwrap();
        let errors = reloaded.load_errors();
        assert_eq!(
            errors.len(),
            1,
            "the corrupt room must be reported: {errors:?}"
        );
        let error = errors.first().unwrap();
        assert_eq!(error.room_id, bad_id);
        assert_ne!(error.error, "");
        assert!(reloaded.get_record(&bad_id).await.is_err());
        assert!(reloaded.get_record(&good_id).await.is_ok());
    }

    #[tokio::test]
    async fn room_store_delete_and_traversal_and_attachments() {
        let temp = tempfile::tempdir().unwrap();
        let store = RoomStore::open(temp.path().join("rooms")).await.unwrap();
        assert!(
            matches!(
                store.get_record("../etc").await,
                Err(RoomStoreError::InvalidRoomId(_))
            ),
            "traversal room id must fail validation"
        );
        let record = sample_record(Utc::now());
        let room_id = record.id.to_string();
        store.create_room(record).await.unwrap();

        let att = store
            .write_attachment(&room_id, "../evil", "notes.txt", "text/plain", b"hello")
            .await
            .unwrap();
        assert_eq!(att.size, 5);
        assert_eq!(att.filename, "notes.txt");
        assert_eq!(
            att.url,
            format!("/api/hub/rooms/{room_id}/attachments/{}", att.id),
            "the URL is the hub's real download route, by attachment id only"
        );
        let path = store.attachment_path(&room_id, &att).await.unwrap();
        assert_eq!(tokio::fs::read(path).await.unwrap(), b"hello");

        store.delete_room(&room_id).await.unwrap();
        assert!(matches!(
            store.get_record(&room_id).await,
            Err(RoomStoreError::NotFound(_))
        ));
        assert!(
            matches!(
                store.read_messages_after(&room_id, 0).await,
                Err(RoomStoreError::NotFound(_))
            ),
            "reading a deleted room must return NotFound"
        );
    }

    #[tokio::test]
    async fn try_update_record_rolls_back_on_error_and_persists_on_ok() {
        #[derive(Debug)]
        enum CustomErr {
            Store(RoomStoreError),
            Rejected,
        }
        impl From<RoomStoreError> for CustomErr {
            fn from(err: RoomStoreError) -> Self {
                Self::Store(err)
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let rooms_root = temp.path().join("rooms");
        let store = RoomStore::open(rooms_root.clone()).await.unwrap();
        let record = sample_record(Utc::now());
        let room_id = record.id.to_string();
        store.create_room(record).await.unwrap();

        let err_res: Result<(RoomRecord, ()), CustomErr> = store
            .try_update_record(&room_id, |rec| {
                rec.name = "Mutated Before Error".to_owned();
                Err(CustomErr::Rejected)
            })
            .await;
        assert!(matches!(err_res, Err(CustomErr::Rejected)));
        let disk_rec: RoomRecord = serde_json::from_str(
            &tokio::fs::read_to_string(rooms_root.join(&room_id).join("room.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            disk_rec.name, "Design Sync",
            "on-disk record must be untouched after Err"
        );

        let (updated, tag) = store
            .try_update_record(&room_id, |rec| {
                rec.name = "Renamed Sync".to_owned();
                Ok::<_, CustomErr>("ok-tag")
            })
            .await
            .unwrap();
        assert_eq!(tag, "ok-tag");
        assert_eq!(updated.name, "Renamed Sync");

        let missing_res: Result<(RoomRecord, ()), CustomErr> = store
            .try_update_record("room_missing1234", |_| Ok(()))
            .await;
        assert!(matches!(
            missing_res,
            Err(CustomErr::Store(RoomStoreError::NotFound(_)))
        ));
    }

    #[tokio::test]
    async fn reload_tolerates_missing_unread_count_and_reconciles_from_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let rooms_root = temp.path().join("rooms");
        let now = Utc::now();

        let store = RoomStore::open(rooms_root.clone()).await.unwrap();
        let record = sample_record(now);
        let room_id = record.id.to_string();
        store.create_room(record).await.unwrap();
        store
            .append_message(&room_id, msg(RoomMessageKind::Owner, None, "hi", now))
            .await
            .unwrap();
        store
            .append_message(
                &room_id,
                msg(RoomMessageKind::Agent, Some("agent:scout"), "reply 1", now),
            )
            .await
            .unwrap();
        store
            .append_message(&room_id, msg(RoomMessageKind::System, None, "notice", now))
            .await
            .unwrap();
        store
            .append_message(
                &room_id,
                msg(RoomMessageKind::Agent, Some("agent:scout"), "reply 2", now),
            )
            .await
            .unwrap();

        // Strip `unread_count` and `routing_mode` to simulate a pre-PR1 room.json on disk.
        let room_json_path = rooms_root.join(&room_id).join("room.json");
        let mut raw_val: serde_json::Value =
            serde_json::from_str(&tokio::fs::read_to_string(&room_json_path).await.unwrap())
                .unwrap();
        let obj = raw_val.as_object_mut().unwrap();
        obj.remove("unread_count");
        obj.remove("routing_mode");
        tokio::fs::write(&room_json_path, serde_json::to_string(&raw_val).unwrap())
            .await
            .unwrap();

        let reloaded = RoomStore::open(rooms_root).await.unwrap();
        assert!(
            reloaded.load_errors().is_empty(),
            "legacy room.json without unread_count must load cleanly: {:?}",
            reloaded.load_errors()
        );
        let rec = reloaded.get_record(&room_id).await.unwrap();
        assert_eq!(rec.routing_mode, RoomRoutingMode::MentionsOnly);
        assert_eq!(
            rec.unread_count, 2,
            "startup must reconcile unread_count from agent messages past last_read_seq"
        );
    }

    fn must<T, E: std::fmt::Debug>(outcome: Result<T, E>) -> T {
        match outcome {
            Ok(value) => value,
            Err(err) => panic!("unexpected error: {err:?}"),
        }
    }

    fn legacy_room_json(room_id: &str) -> String {
        format!(
            r#"{{"id":"{room_id}","name":"Legacy","topic":null,"status":"archived",
            "pinned":false,"created_at":"2026-11-18T21:00:00Z","updated_at":"2026-11-18T21:37:38Z",
            "archived_at":"2026-11-18T21:37:38Z","roster":[],"historical_participants":[],
            "last_seq":2,"last_read_seq":1,"last_seen_seq":{{}},
            "minutes":{{"shared_path":"team/minutes/old.md","archived_at_seq":2,
            "inbox_ref":null,"updated_at":null}},
            "meetings":[{{"id":"rmtg_00000000000001","start_seq":1,"end_seq":2,
            "shared_path":"team/minutes/old.md","created_at":"2026-11-18T21:37:38Z",
            "updated_at":"2026-11-18T21:37:38Z"}}],
            "last_captured_seq":2}}"#
        )
    }

    #[tokio::test]
    async fn store_writes_and_reads_minutes_and_meeting_slices_and_rejects_traversal() {
        let temp = must(tempfile::tempdir());
        let rooms_root = temp.path().join("rooms");
        let now = Utc::now();
        let store = must(RoomStore::open(rooms_root.clone()).await);
        let record = sample_record(now);
        let room_id = record.id.to_string();
        must(store.create_room(record).await);

        assert_eq!(
            must(store.read_minutes(&room_id).await),
            None,
            "no minutes file yet"
        );
        assert_eq!(
            must(
                store
                    .read_meeting_minutes(&room_id, "rmtg_00000000000001")
                    .await
            ),
            None,
            "no meeting slice yet"
        );

        must(store.write_minutes(&room_id, "# Latest").await);
        assert_eq!(
            must(store.read_minutes(&room_id).await).as_deref(),
            Some("# Latest")
        );
        assert!(
            rooms_root.join(&room_id).join("minutes.md").is_file(),
            "minutes.md lives in the room directory"
        );

        must(
            store
                .write_meeting_minutes(&room_id, "rmtg_00000000000001", "# Slice 1")
                .await,
        );
        assert_eq!(
            must(
                store
                    .read_meeting_minutes(&room_id, "rmtg_00000000000001")
                    .await
            )
            .as_deref(),
            Some("# Slice 1")
        );
        assert!(
            rooms_root
                .join(&room_id)
                .join("meetings")
                .join("rmtg_00000000000001.md")
                .is_file(),
            "the slice file lives under meetings/"
        );
        assert!(
            !rooms_root
                .join(&room_id)
                .join("meetings")
                .join("rmtg_00000000000001.md.tmp")
                .exists(),
            "atomic write leaves no temp file behind"
        );

        for bad in ["../evil", "rmtg_../etc", "rmtg_ABC", ""] {
            assert!(
                matches!(
                    store.write_meeting_minutes(&room_id, bad, "x").await,
                    Err(RoomStoreError::InvalidRoomId(
                        RoomValidationError::InvalidMeetingId(_)
                    ))
                ),
                "write must reject {bad:?}"
            );
            assert!(
                matches!(
                    store.read_meeting_minutes(&room_id, bad).await,
                    Err(RoomStoreError::InvalidRoomId(
                        RoomValidationError::InvalidMeetingId(_)
                    ))
                ),
                "read must reject {bad:?}"
            );
        }
        assert!(
            !rooms_root.join("evil").exists(),
            "no traversal write escaped the room directory"
        );
        assert!(
            matches!(
                store.write_minutes("room_doesnotexist00", "x").await,
                Err(RoomStoreError::NotFound(_))
            ),
            "minutes need an existing room"
        );
        // A reload keeps reading both files.
        let reloaded = must(RoomStore::open(rooms_root.clone()).await);
        assert_eq!(
            must(reloaded.read_minutes(&room_id).await).as_deref(),
            Some("# Latest")
        );
        assert_eq!(reloaded.load_errors().len(), 0);
    }

    #[tokio::test]
    async fn store_reload_handles_pr1_and_legacy_pr0_room_directories() {
        let temp = must(tempfile::tempdir());
        let rooms_root = temp.path().join("rooms");
        let pr1_id = "room_pr1reload0001";

        // A PR 1 directory on disk (no minutes fields, no minutes files) reloads.
        let pr1_dir = rooms_root.join(pr1_id);
        must(tokio::fs::create_dir_all(&pr1_dir).await);
        let pr1_json = r#"{"id":"room_pr1reload0001","name":"PR1","topic":null,"status":"active",
            "routing_mode":"mentions_only","created_at":"2026-11-28T13:00:00Z",
            "updated_at":"2026-11-28T13:00:00Z","archived_at":null,"roster":[],
            "historical_participants":[],"last_seq":3,"last_read_seq":1,
            "unread_count":9,"last_seen_seq":{},"window":{"roster_size_at_start":1,
            "window_cap":2,"window_used":0}}"#;
        must(tokio::fs::write(pr1_dir.join("room.json"), pr1_json).await);
        let line = |seq: u64, kind: &str, content: &str| {
            format!(
                r#"{{"seq":{seq},"id":"rmsg_{seq:014}","room_id":"{pr1_id}","kind":"{kind}","seat_id":null,"author_name":"Owner","seat_kind":null,"content":"{content}","attachments":[],"timestamp":"2026-11-28T13:00:0{seq}Z"}}"#
            )
        };
        let transcript = format!(
            "{}\n{}\n{}\n",
            line(1, "owner", "one"),
            line(2, "agent", "two"),
            line(3, "system", "notice")
        );
        must(tokio::fs::write(pr1_dir.join("transcript.jsonl"), transcript).await);

        // A legacy PR 0 directory (minutes + meetings/ + minutes.md, no unread_count).
        let legacy_id = "room_legacyrl0001";
        let legacy_dir = rooms_root.join(legacy_id);
        must(tokio::fs::create_dir_all(legacy_dir.join("meetings")).await);
        must(tokio::fs::write(legacy_dir.join("room.json"), legacy_room_json(legacy_id)).await);
        must(tokio::fs::write(legacy_dir.join("minutes.md"), "# Old minutes").await);
        must(
            tokio::fs::write(
                legacy_dir.join("meetings").join("rmtg_00000000000001.md"),
                "# Old slice",
            )
            .await,
        );
        let legacy_line = |seq: u64, kind: &str| {
            format!(
                r#"{{"seq":{seq},"id":"rmsg_{seq:014}","room_id":"{legacy_id}","kind":"{kind}","seat_id":"agent:scout","author_name":"Scout","seat_kind":"local","content":"m","attachments":[],"timestamp":"2026-11-18T21:00:00Z"}}"#
            )
        };
        must(
            tokio::fs::write(
                legacy_dir.join("transcript.jsonl"),
                format!("{}\n{}\n", legacy_line(1, "agent"), legacy_line(2, "agent")),
            )
            .await,
        );

        let all = must(RoomStore::open(rooms_root.clone()).await);
        assert_eq!(all.load_errors().len(), 0, "both formats load");
        let pr1 = must(all.get_record(pr1_id).await);
        assert_eq!(
            pr1.unread_count, 1,
            "reconciled: one agent reply after seq 1"
        );
        assert_eq!(pr1.minutes, RoomMinutesMeta::default());
        assert!(pr1.meetings.is_empty(), "no meetings on a PR 1 room");
        assert_eq!(must(all.read_minutes(pr1_id).await), None);
        let legacy = must(all.get_record(legacy_id).await);
        assert_eq!(
            legacy.unread_count, 1,
            "legacy record without unread_count reconciles"
        );
        assert_eq!(legacy.effective_captured_seq(), 2);
        assert_eq!(legacy.meetings.len(), 1);
        assert_eq!(
            must(all.read_minutes(legacy_id).await).as_deref(),
            Some("# Old minutes")
        );
        assert_eq!(
            must(
                all.read_meeting_minutes(legacy_id, "rmtg_00000000000001")
                    .await
            )
            .as_deref(),
            Some("# Old slice")
        );
    }
}
