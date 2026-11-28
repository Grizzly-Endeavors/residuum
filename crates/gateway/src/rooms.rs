//! Local agent integration for Meeting Rooms (`#860`, PR 1: local hub seats).
//!
//! [`GatewayRoomParticipant`] implements [`RoomParticipantBridge`] for one
//! running local agent. Each room turn runs in an isolated
//! `external-room-<room_id>` conversation session on [`ModelSelector::MAIN`],
//! so the agent's 1:1 conversation is never touched.

use std::fmt::Write as _;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{mpsc, watch};

use residuum_background::messaging::{
    AgentMessenger, ConversationDeliveryOutcome, ConversationSpawn,
};
use residuum_background::registry::SessionRegistry;
use residuum_background::{SessionCloseFlush, SpawnContext};
use residuum_bus::origin::{ConversationContext, ConversationKind, MessageOrigin, ROOM_ENDPOINT};
use residuum_bus::{
    AgentResultStatus, BusHandle, MessageEvent, SessionAddress, SessionEvent, SessionEventKind,
    SessionStartFailedEvent, Subscriber, topics,
};
use residuum_config::ModelSelector;
use residuum_inference::MessageSender;
use residuum_rooms::types::{RoomAttachment, RoomMessage, RoomMessageKind};
use residuum_rooms::{
    LocalRoomFlushRequest, LocalRoomTurnRequest, RoomParticipantBridge, RoomService, RoomTurnOutput,
};
use residuum_workspace::inbox::attachment::{
    MAX_IMAGE_INLINE_SIZE, encode_image_from_file, is_supported_image,
};

/// Deterministic address of the conversation session one room runs in on a
/// local agent. `external-` prefixed, as `flush_and_close_conversation`
/// requires of a conversation session.
#[must_use]
pub(crate) fn room_session_address(room_id: &str) -> SessionAddress {
    SessionAddress::from(format!("external-room-{room_id}"))
}

/// Where a room turn's message came from: the room endpoint, with the
/// triggering message's real author as its sender (Bear's review: senders
/// are attributed through [`MessageSender`], never a hand-built prefix) and
/// the room as the group conversation it belongs to.
fn turn_origin(req: &LocalRoomTurnRequest) -> MessageOrigin {
    MessageOrigin {
        endpoint: ROOM_ENDPOINT.to_owned(),
        sender: req
            .trigger_message
            .as_ref()
            .and_then(|msg| trigger_sender(msg, &req.room_name)),
        conversation: Some(ConversationContext {
            id: req.room_id.clone(),
            kind: ConversationKind::GroupChat,
            is_owner: req
                .trigger_message
                .as_ref()
                .is_none_or(|m| m.kind == RoomMessageKind::Owner),
        }),
        agent_sender: None,
    }
}

/// The author of the message a seat's turn replies to: the owner for an
/// owner post, the replying seat for an agent reply, and nobody for a system
/// notice or a turn the selector started on its own.
fn trigger_sender(msg: &RoomMessage, room_name: &str) -> Option<MessageSender> {
    let sender = |id: String| MessageSender {
        name: msg.author_name.clone(),
        id,
        interface: ROOM_ENDPOINT.to_owned(),
        location: Some(room_name.to_owned()),
    };
    match msg.kind {
        RoomMessageKind::Owner => Some(sender("owner".to_owned())),
        RoomMessageKind::Agent => Some(sender(
            msg.seat_id
                .clone()
                .unwrap_or_else(|| msg.author_name.clone()),
        )),
        RoomMessageKind::System => None,
    }
}

/// Bridges a running local agent's session runtime and main provider chain
/// to the hub's [`RoomService`]. Every handle is shared, so cloning makes a
/// second bridge to the same agent (a seat registration in a test).
#[derive(Clone)]
pub(crate) struct GatewayRoomParticipant {
    pub(crate) agent_messenger: Arc<AgentMessenger>,
    pub(crate) session_registry: Arc<SessionRegistry>,
    pub(crate) bus_handle: BusHandle,
    /// Latest `SpawnContext` from the spawn listener's watch channel, for
    /// the archive flush on a session that isn't live.
    pub(crate) spawn_context_rx: watch::Receiver<Arc<SpawnContext>>,
    /// The hub's room service, whose store resolves attachment paths.
    pub(crate) rooms: Arc<RoomService>,
    pub(crate) tz: chrono_tz::Tz,
}

impl GatewayRoomParticipant {
    /// Append the `[Attachment saved at ...]` note for every attachment and
    /// inline the supported images among them. Paths come from
    /// [`residuum_rooms::RoomStore::attachment_path`] so they stay
    /// centralized in the store.
    async fn prepare_attachments(
        &self,
        room_id: &str,
        attachments: &[RoomAttachment],
    ) -> (String, Vec<residuum_inference::ImageData>) {
        let mut extra = String::new();
        let mut images = Vec::new();
        for att in attachments {
            let Some(path) = self.rooms.store().attachment_path(room_id, att).await else {
                continue;
            };
            if is_supported_image(&att.mime_type)
                && att.size <= u64::from(MAX_IMAGE_INLINE_SIZE)
                && let Ok(img) = encode_image_from_file(&path, &att.mime_type).await
            {
                images.push(img);
            }
            _ = write!(
                extra,
                "\n[Attachment saved at {} ({}, {} bytes)]",
                path.display(),
                att.mime_type,
                att.size
            );
        }
        (extra, images)
    }

    /// Build the session's inbound message: the catch-up prompt, the
    /// attachment notes, and the inlined images.
    async fn inbound_event(&self, req: &LocalRoomTurnRequest) -> MessageEvent {
        let (att_note, images) = self
            .prepare_attachments(&req.room_id, &req.attachments)
            .await;
        let mut content = req.prompt.clone();
        if !att_note.is_empty() {
            content.push_str(&att_note);
        }
        MessageEvent {
            id: format!("room-{}-{}", req.room_id, uuid::Uuid::new_v4()),
            content,
            origin: turn_origin(req),
            timestamp: residuum_core::time::now_local(self.tz),
            images,
            attachments: Vec::new(),
            context: None,
        }
    }

    /// Follow the room session until this turn's reply, its failure, or a
    /// failed session start, and return the outcome with its cause intact.
    async fn await_turn(
        &self,
        address: &SessionAddress,
        outcome: ConversationDeliveryOutcome,
        events: &mut Subscriber<SessionEvent>,
        start_failed: &mut Subscriber<SessionStartFailedEvent>,
        tool_status_tx: &mpsc::UnboundedSender<Option<String>>,
    ) -> Result<RoomTurnOutput, anyhow::Error> {
        let mut tracker =
            TurnTracker::new(matches!(outcome, ConversationDeliveryOutcome::Queued(_)));
        let mut start_failed_open = true;
        loop {
            tokio::select! {
                ev = events.recv() => {
                    let Ok(Some(ev)) = ev else {
                        return Err(anyhow::anyhow!(
                            "the session event stream closed before the turn in room session {address} ended"
                        ));
                    };
                    if ev.address != *address {
                        continue;
                    }
                    if let Some(result) = tracker.on_event(ev.kind, tool_status_tx) {
                        tool_status_tx.send(None).ok();
                        return result.map_err(anyhow::Error::msg);
                    }
                }
                failed = start_failed.recv(), if start_failed_open => match failed {
                    Ok(Some(failed)) if failed.address == *address => {
                        tool_status_tx.send(None).ok();
                        let err = anyhow::Error::msg(failed.error).context(
                            failed
                                .error_details
                                .unwrap_or_else(|| "the session did not start".to_owned()),
                        );
                        return Err(err);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => start_failed_open = false,
                }
            }
        }
    }
}

/// What the room session has reported about the one turn this bridge is
/// waiting on.
struct TurnTracker {
    /// The prior run is still completing; its events aren't this turn's.
    await_new_run: bool,
    own_turn_id: Option<String>,
    final_text: Option<String>,
    error_msg: Option<String>,
}

impl TurnTracker {
    fn new(await_new_run: bool) -> Self {
        Self {
            await_new_run,
            own_turn_id: None,
            final_text: None,
            error_msg: None,
        }
    }

    /// Fold one session event in; `Some` once this turn has ended.
    fn on_event(
        &mut self,
        kind: SessionEventKind,
        tool_status_tx: &mpsc::UnboundedSender<Option<String>>,
    ) -> Option<Result<RoomTurnOutput, String>> {
        match kind {
            SessionEventKind::Started(_) => {
                self.await_new_run = false;
                None
            }
            SessionEventKind::TurnStarted { turn_id } => {
                if self.own_turn_id.is_none() {
                    self.await_new_run = false;
                    self.own_turn_id = Some(turn_id);
                }
                None
            }
            SessionEventKind::ToolCall(call) => {
                if self.own_turn_id.is_some() {
                    tool_status_tx.send(Some(call.name)).ok();
                }
                None
            }
            SessionEventKind::ToolResult(_) => {
                if self.own_turn_id.is_some() {
                    tool_status_tx.send(None).ok();
                }
                None
            }
            SessionEventKind::Response { turn_id, content } => {
                if self.own_turn_id.as_deref() == Some(&turn_id) {
                    self.final_text = Some(content);
                }
                None
            }
            SessionEventKind::Error { message, .. } => {
                if self.own_turn_id.is_some() {
                    self.error_msg = Some(message);
                }
                None
            }
            SessionEventKind::TurnEnded { turn_id } => {
                if self.own_turn_id.as_deref() != Some(&turn_id) {
                    return None;
                }
                // The turn is over whatever it reported, so a canceled turn
                // (whose session returns to `Idle` without completing) ends
                // the wait here rather than on a `Completed` that never comes.
                self.finish()
                    .or_else(|| Some(Err("turn ended without a reply".to_owned())))
            }
            SessionEventKind::Completed { status, .. } => {
                if self.await_new_run {
                    return None;
                }
                match status {
                    AgentResultStatus::Cancelled => Some(Err("turn canceled".to_owned())),
                    AgentResultStatus::Failed { error, .. } => Some(Err(error)),
                    AgentResultStatus::Completed if self.own_turn_id.is_some() => Some(
                        self.finish()
                            .unwrap_or_else(|| Err("session completed without a reply".to_owned())),
                    ),
                    AgentResultStatus::Completed => None,
                }
            }
            SessionEventKind::StateChanged(_)
            | SessionEventKind::MemoryMerged { .. }
            | SessionEventKind::MessageRead { .. }
            | SessionEventKind::Intermediate { .. }
            | SessionEventKind::TurnUsage { .. } => None,
        }
    }

    /// Resolve this turn from what it reported before it ended.
    fn finish(&mut self) -> Option<Result<RoomTurnOutput, String>> {
        if let Some(err) = self.error_msg.take() {
            return Some(Err(err));
        }
        self.final_text.take().map(|content| {
            Ok(RoomTurnOutput {
                content,
                attachments: Vec::new(),
            })
        })
    }
}

#[async_trait]
impl RoomParticipantBridge for GatewayRoomParticipant {
    async fn run_room_turn(
        &self,
        req: LocalRoomTurnRequest,
    ) -> Result<RoomTurnOutput, anyhow::Error> {
        let address = room_session_address(&req.room_id);
        let mut events: Subscriber<SessionEvent> = self
            .bus_handle
            .subscribe(topics::Sessions)
            .await
            .map_err(|e| {
                anyhow::anyhow!("failed to subscribe to session events before a room turn: {e}")
            })?;
        // Subscribed before delivery, so a fork that fails at once is seen.
        let mut start_failed: Subscriber<SessionStartFailedEvent> = self
            .bus_handle
            .subscribe(topics::Sessions)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "failed to subscribe to session start failures before a room turn: {e}"
                )
            })?;
        let inbound = self.inbound_event(&req).await;
        let spawn = ConversationSpawn {
            source_label: format!("room:{}", req.room_name),
            model: ModelSelector::MAIN,
            skill: None,
        };
        let outcome = self
            .agent_messenger
            .deliver_conversation(&address, inbound, spawn)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "failed to deliver the turn in room {} to its session: {e:?}",
                    req.room_id
                )
            })?;
        self.await_turn(
            &address,
            outcome,
            &mut events,
            &mut start_failed,
            &req.tool_status_tx,
        )
        .await
    }

    /// Wired to `SessionRegistry::cancel_current_turn`: the in-flight turn
    /// stops and the session returns to `Idle`, staying open (Decision 6).
    async fn cancel_local_turn(&self, room_id: &str) -> Result<(), String> {
        let address = room_session_address(room_id);
        self.session_registry.cancel_current_turn(&address);
        Ok(())
    }

    async fn close_local_session(&self, room_id: &str) -> Result<(), String> {
        let address = room_session_address(room_id);
        self.session_registry.stop(&address);
        Ok(())
    }

    /// Wired to `SpawnContext::flush_and_close_conversation`: no model turn.
    /// A `None` tail closes the session with only the archive note.
    async fn flush_and_close_local_session(
        &self,
        req: LocalRoomFlushRequest,
    ) -> Result<(), String> {
        let ctx = Arc::clone(&*self.spawn_context_rx.borrow());
        ctx.flush_and_close_conversation(residuum_background::ConversationCloseFlush {
            address: room_session_address(&req.room_id),
            source_label: format!("room:{}", req.room_name),
            conversation_target: Some(residuum_bus::ConversationTarget {
                endpoint: ROOM_ENDPOINT.to_owned(),
                conversation_id: req.room_id,
            }),
            flush: SessionCloseFlush {
                user_content: req.unseen_transcript,
                assistant_note: "[Room archived — session closed.]".to_owned(),
            },
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "rooms_tests.rs"]
mod tests;
