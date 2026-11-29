//! Tests for the gateway's local room participant: isolated `MAIN` turns
//! with attributed senders, cancel-to-Idle, close, and the archive flush.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use residuum_background::messaging::AgentMessenger;
use residuum_background::registry::SessionRegistry;
use residuum_background::store::{RunFilter, SessionStore};
use residuum_background::{SessionRuntime, SessionRuntimeHandles, spawn_listener};
use residuum_bus::session::SessionState;
use residuum_bus::{
    AgentResultStatus, SessionEvent, SessionEventKind, Subscriber, UserInboxAddedEvent, topics,
};
use residuum_config::{BackgroundConfig, ModelSelector, ProviderSpec};
use residuum_core::testing::gate::Gate;
use residuum_core::testing::wait;
use residuum_inference::system_one::SystemOneService;
use residuum_inference::{UsageComponent, UsageRecorder};
use residuum_memory::observer::{Observer, ObserverConfig};
use residuum_rooms::types::{RoomAttachment, RoomMessage, RoomMessageKind, RoomSeatKind};
use residuum_rooms::{
    CreateRoomRequest, LocalRoomAgentInfo, LocalRoomFlushRequest, LocalRoomTurnRequest, RoomId,
    RoomParticipantBridge, RoomRoutingMode, RoomService, RoomStore,
};
use residuum_workspace::testing::{StaticMailboxDirectory, TeamHub};

use super::*;

const ROOM_ID: &str = "room_01jcv8k9m2p4q7";

/// What the observer answers after any session completes: one observation,
/// so a merge has an episode to record.
const OBSERVER_RESPONSE: &str = r#"{
    "observations": [
        {"content": "the room session finished its turn", "timestamp": "2026-11-19T10:00", "visibility": "background"}
    ],
    "narrative": "the room session finished its turn"
}"#;

/// A valid 1×1 transparent PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

struct Harness {
    /// Also keeps the rooms root and the layout's tempdir alive.
    _rooms_dir: tempfile::TempDir,
    layout: residuum_config::WorkspaceLayout,
    rooms: Arc<RoomService>,
    registry: Arc<SessionRegistry>,
    store: Arc<SessionStore>,
    participant: GatewayRoomParticipant,
    listener_handle: tokio::task::JoinHandle<()>,
    /// Kept so the participant's watch receiver never sees a closed channel.
    _spawn_context_tx: watch::Sender<Arc<SpawnContext>>,
}

fn mock_provider_spec(url: &str) -> ProviderSpec {
    ProviderSpec {
        name: "mock".to_owned(),
        model: residuum_config::ModelSpec {
            kind: residuum_config::ProviderKind::OpenAi,
            model: "main-test-model".to_owned(),
        },
        provider_url: url.to_owned(),
        api_key: Some("test-key".to_owned()),
        keep_alive: None,
        session_affinity: None,
        image_input: residuum_config::ImageInput::Undeclared,
    }
}

fn enabled_observer() -> Arc<Observer> {
    Arc::new(Observer::new(
        Box::new(residuum_memory::testing::MockMemoryProvider::new(
            OBSERVER_RESPONSE,
        )),
        ObserverConfig::default(),
    ))
}

/// Build one agent's session runtime, messenger, spawn listener, and room
/// participant around a room service rooted in a tempdir.
async fn build_harness(main_provider_specs: Vec<ProviderSpec>) -> Harness {
    let rooms_dir = tempfile::tempdir().expect("rooms tempdir");
    let team_hub = TeamHub::new();
    let (layout, _disabled, merge_writer) = residuum_background::testing::test_memory_extras();
    tokio::fs::create_dir_all(layout.root())
        .await
        .expect("layout root");
    let bus = residuum_bus::spawn_broker();
    let registry = Arc::new(SessionRegistry::load(layout.resume_points_json()).await);
    let store = Arc::new(SessionStore::new(layout.sessions_dir()));
    let messenger = Arc::new(AgentMessenger::new(
        Arc::clone(&registry),
        bus.publisher(),
        Arc::clone(&store),
        residuum_agent::hop::HopLimits::from(&BackgroundConfig::default()),
    ));
    let checkpoints = residuum_background::testing::test_checkpoints(layout.root());
    let client_context = residuum_background::testing::test_tracing_client_context();
    let session_runtime = Arc::new(SessionRuntime::new(
        Arc::clone(&registry),
        Arc::clone(&store),
        Arc::new(tokio::sync::Semaphore::new(4)),
        &BackgroundConfig::default(),
        SessionRuntimeHandles {
            publisher: bus.publisher(),
            tz: chrono_tz::UTC,
            messenger: Arc::clone(&messenger),
            checkpoints,
            tracing_service: residuum_background::testing::test_tracing_service(),
            tracing_client_context: Arc::clone(&client_context),
        },
    ));
    let mut spawn_context = residuum_background::testing::test_spawn_context(
        Arc::clone(&session_runtime),
        &bus,
        layout.clone(),
        enabled_observer(),
        merge_writer,
    );
    spawn_context.main_provider_specs = main_provider_specs;
    let spawn_context = Arc::new(spawn_context);
    let listener_handle = spawn_listener(Arc::clone(&spawn_context), &bus)
        .await
        .expect("spawn listener");
    let (spawn_context_tx, spawn_context_rx) = watch::channel(Arc::clone(&spawn_context));
    let mailboxes = StaticMailboxDirectory::for_team_hub(&team_hub, &["test-agent"]);
    let rooms = RoomService::new(
        RoomStore::open(rooms_dir.path().join("rooms"))
            .await
            .expect("room store"),
        SystemOneService::new(None),
        team_hub.coordinator.clone(),
        Arc::new(mailboxes),
    )
    .await
    .expect("room service");
    let participant = GatewayRoomParticipant {
        agent_messenger: messenger,
        session_registry: Arc::clone(&registry),
        bus_handle: bus,
        spawn_context_rx,
        rooms: Arc::clone(&rooms),
        tz: chrono_tz::UTC,
        cancel_requested: Arc::default(),
    };
    Harness {
        _rooms_dir: rooms_dir,
        layout,
        rooms,
        registry,
        store,
        participant,
        listener_handle,
        _spawn_context_tx: spawn_context_tx,
    }
}

fn turn_request(
    prompt: &str,
    trigger: Option<RoomMessage>,
) -> (
    LocalRoomTurnRequest,
    mpsc::UnboundedReceiver<Option<String>>,
) {
    let (tool_status_tx, tool_status_rx) = mpsc::unbounded_channel();
    (
        LocalRoomTurnRequest {
            room_id: ROOM_ID.to_owned(),
            room_name: "Design Sync".to_owned(),
            room_topic: None,
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
            trigger_message: trigger,
            tool_status_tx,
        },
        tool_status_rx,
    )
}

fn message(
    kind: RoomMessageKind,
    seat_id: Option<&str>,
    author: &str,
    content: &str,
) -> RoomMessage {
    RoomMessage {
        seq: 4,
        id: "rmsg_00000000000004".to_owned(),
        room_id: RoomId::parse(ROOM_ID).expect("room id"),
        kind,
        seat_id: seat_id.map(str::to_owned),
        author_name: author.to_owned(),
        seat_kind: seat_id.map(|_| RoomSeatKind::Local),
        content: content.to_owned(),
        attachments: Vec::new(),
        timestamp: chrono::Utc::now(),
    }
}

async fn session_events(h: &Harness) -> Subscriber<SessionEvent> {
    h.participant
        .bus_handle
        .subscribe(topics::Sessions)
        .await
        .expect("subscribe to session events")
}

async fn next_session_event(what: &str, events: &mut Subscriber<SessionEvent>) -> SessionEvent {
    loop {
        let event = wait::guarded(what, events.recv())
            .await
            .expect("session event stream open")
            .expect("session event");
        if event.address == room_session_address(ROOM_ID) {
            return event;
        }
    }
}

/// Read the one completion request the turn made, as JSON.
async fn only_request_body(server: &MockServer) -> Value {
    let requests = server.received_requests().await.expect("received requests");
    assert_eq!(requests.len(), 1, "one model request per room turn");
    serde_json::from_slice(&requests.first().expect("one request").body).expect("json body")
}

fn user_text(body: &Value) -> String {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .expect("messages array");
    let last = messages.last().expect("a final message");
    match last.get("content").expect("content") {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_)) => {
            panic!("unexpected content shape: {other}")
        }
    }
}

/// The origin of a turn triggered by `trigger`, for the default test room.
fn origin_for(trigger: Option<RoomMessage>) -> MessageOrigin {
    let (req, _tool_status) = turn_request("", trigger);
    turn_origin(&req)
}

fn conversation_of(origin: &MessageOrigin) -> &ConversationContext {
    origin
        .conversation
        .as_ref()
        .expect("a room is a conversation")
}

#[test]
fn the_turn_is_attributed_to_its_real_sender_through_the_room_endpoint() {
    let owner = origin_for(Some(message(
        RoomMessageKind::Owner,
        None,
        "Josh",
        "Status?",
    )));
    assert_eq!(owner.endpoint, ROOM_ENDPOINT);
    assert_eq!(
        owner.sender.as_ref().expect("the owner is the sender"),
        &MessageSender {
            name: "Josh".to_owned(),
            id: "owner".to_owned(),
            interface: ROOM_ENDPOINT.to_owned(),
            location: Some("Design Sync".to_owned()),
        }
    );
    let conversation = conversation_of(&owner);
    assert_eq!(conversation.kind, ConversationKind::GroupChat);
    assert_eq!(conversation.id, ROOM_ID);
    assert!(conversation.is_owner, "an owner post is the owner speaking");
    assert!(
        !owner.belongs_to_main(),
        "a room is never main's own conversation"
    );

    let scout = origin_for(Some(message(
        RoomMessageKind::Agent,
        Some("agent:scout"),
        "Scout",
        "@Vex your turn",
    )));
    let scout_sender = scout
        .sender
        .as_ref()
        .expect("the replying seat is the sender");
    assert_eq!(scout_sender.name, "Scout");
    assert_eq!(
        scout_sender.id, "agent:scout",
        "an agent's stable id is its seat"
    );
    assert_eq!(scout_sender.location.as_deref(), Some("Design Sync"));
    assert!(!conversation_of(&scout).is_owner);

    let anonymous = origin_for(Some(message(RoomMessageKind::Agent, None, "Scout", "hi")));
    assert_eq!(
        anonymous.sender.expect("sender").id,
        "Scout",
        "a seat with no id falls back to its display name"
    );

    let system = origin_for(Some(message(
        RoomMessageKind::System,
        None,
        "System",
        "Vex joined",
    )));
    assert!(system.sender.is_none(), "a system notice has no sender");
    assert!(!conversation_of(&system).is_owner);

    let selector_started = origin_for(None);
    assert!(
        selector_started.sender.is_none(),
        "a selector-started turn has no sender"
    );
    assert!(conversation_of(&selector_started).is_owner);
}

#[tokio::test]
async fn a_room_turn_runs_in_an_isolated_main_session_with_an_attributed_sender() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "Room reply on main model." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let sentinel_path = h.layout.recent_messages_json();
    tokio::fs::write(&sentinel_path, b"[{\"sentinel\":1}]")
        .await
        .expect("write sentinel");

    let trigger = message(RoomMessageKind::Owner, None, "Josh", "Status?");
    let (req, tool_status) = turn_request(
        "[Meeting Room \"Design Sync\"]\n<Owner wrote>: Status?",
        Some(trigger),
    );
    let output = h
        .participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");
    assert_eq!(output.content, "Room reply on main model.");
    drop(tool_status);

    let live = h.registry.list_live();
    assert!(
        live.iter().any(|s| {
            s.address == room_session_address(ROOM_ID) && s.model == ModelSelector::MAIN
        }),
        "the turn ran at external-room-<id> on ModelSelector::MAIN: {live:?}"
    );
    assert_eq!(
        tokio::fs::read_to_string(&sentinel_path)
            .await
            .expect("read sentinel"),
        "[{\"sentinel\":1}]",
        "a room turn never touches the agent's 1:1 recent_messages.json"
    );

    let body = only_request_body(&server).await;
    assert_eq!(
        body.get("model").and_then(Value::as_str),
        Some("main-test-model")
    );
    let text = user_text(&body);
    assert!(
        text.starts_with("[From: Josh via room (Design Sync)]\n"),
        "the model sees who the turn replies to, through MessageSender: {text}"
    );
    assert!(text.contains("<Owner wrote>: Status?"), "{text}");
    h.listener_handle.abort();
}

/// How many image parts the request carries.
fn inlined_image_parts(body: &Value) -> usize {
    body.get("messages")
        .and_then(Value::as_array)
        .expect("messages array")
        .iter()
        .flat_map(|message| {
            message
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
        })
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("image_url"))
        .count()
}

/// Create a room seated with the participant under test, holding three
/// attachments: a small PNG, a text file, and one whose file is missing.
/// Returns the room's id and the image.
async fn room_with_attachments(h: &Harness) -> (String, RoomAttachment) {
    // Attachments are saved under a room, so the room has to exist; its one
    // seat is the participant under test.
    h.rooms.register_local_agent(LocalRoomAgentInfo {
        name: "vex".to_owned(),
        display_name: "Vex".to_owned(),
        role: None,
        participant: Arc::new(h.participant.clone()),
    });
    let room_id = h
        .rooms
        .create_room(CreateRoomRequest {
            name: "Design Sync".to_owned(),
            topic: None,
            seat_ids: vec!["agent:vex".to_owned()],
            routing_mode: RoomRoutingMode::default(),
            pinned: false,
        })
        .await
        .expect("create the room")
        .room
        .id
        .as_str()
        .to_owned();
    let store = h.rooms.store();
    let image = store
        .write_attachment(&room_id, "up_image", "chart.png", "image/png", PNG)
        .await
        .expect("write image");
    store
        .write_attachment(
            &room_id,
            "up_notes",
            "notes.txt",
            "text/plain",
            b"see page 3",
        )
        .await
        .expect("write notes");
    (room_id, image)
}

#[tokio::test]
async fn a_small_image_attachment_is_inlined_and_every_attachment_is_noted() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "I see the chart." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let (room_id, image) = room_with_attachments(&h).await;
    let notes = RoomAttachment {
        id: "up_notes".to_owned(),
        filename: "notes.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size: 10,
        url: String::new(),
    };
    let missing = RoomAttachment {
        id: "up_gone".to_owned(),
        filename: "gone.pdf".to_owned(),
        mime_type: "application/pdf".to_owned(),
        size: 10,
        url: String::new(),
    };

    // The turn is for the room the files were saved under.
    let (mut req, tool_status) = turn_request("chart attached", None);
    req.room_id = room_id.clone();
    req.attachments = vec![image.clone(), notes, missing];
    drop(tool_status);
    h.participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");

    let body = only_request_body(&server).await;
    let text = user_text(&body);
    let expected_dir = h
        .rooms
        .store()
        .attachment_path(&room_id, &image)
        .await
        .expect("image path")
        .display()
        .to_string();
    assert!(
        text.contains(&format!(
            "[Attachment saved at {expected_dir} (image/png, {} bytes)]",
            PNG.len()
        )),
        "saved files are named by the store's path: {text}"
    );
    assert!(
        text.contains("notes.txt"),
        "every saved attachment is noted"
    );
    assert!(
        !text.contains("gone.pdf"),
        "a missing file is skipped silently"
    );
    assert_eq!(
        inlined_image_parts(&body),
        1,
        "exactly the small supported image is inlined, as one image part"
    );
    h.listener_handle.abort();
}

/// A completion server whose first request blocks on `gate` and whose
/// second answers at once, so a test can cancel a turn in flight and then
/// prove the session is still usable.
async fn gated_then_reply_server(
    gate: Arc<Gate>,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Sessions stream completions, so the reply is a complete SSE answer.
    const SSE: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Immediate follow-up reply.\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("local addr");
    let server = residuum_core::util::spawn_in_span(async move {
        let mut gated = true;
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let gate = Arc::clone(&gate);
            residuum_core::util::spawn_in_span(async move {
                let mut buf = [0_u8; 8192];
                if stream.read(&mut buf).await.unwrap_or(0) == 0 {
                    return;
                }
                if gated {
                    gate.entry().pass().await;
                }
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{SSE}",
                    SSE.len()
                );
                stream.write_all(reply.as_bytes()).await.ok();
            });
            gated = false;
        }
    });
    (addr, server)
}

#[tokio::test]
async fn cancel_local_turn_stops_an_in_flight_turn_and_returns_the_session_to_idle() {
    let reached_model = Arc::new(Gate::closed("first model call"));
    let (addr, server_handle) = gated_then_reply_server(Arc::clone(&reached_model)).await;
    let h = build_harness(vec![mock_provider_spec(&format!("http://{addr}"))]).await;
    let sentinel_path = h.layout.recent_messages_json();
    tokio::fs::write(&sentinel_path, b"[{\"sentinel\":1}]")
        .await
        .expect("write sentinel");

    let participant = Arc::new(h.participant);
    let (req, _tool_status) = turn_request("[Owner]: Hold on", None);
    let turn_participant = Arc::clone(&participant);
    let turn =
        residuum_core::util::spawn_in_span(
            async move { turn_participant.run_room_turn(req).await },
        );
    reached_model.until_held(1).await;

    participant
        .cancel_local_turn(ROOM_ID)
        .await
        .expect("cancel_local_turn succeeds");
    let outcome = wait::guarded("canceled room turn returns", turn)
        .await
        .expect("turn task joins");
    assert!(outcome.is_err(), "a canceled turn returns Err: {outcome:?}");
    wait::until_true("the canceled turn leaves the session Idle and open", || {
        h.registry
            .get(&room_session_address(ROOM_ID))
            .is_some_and(|info| info.state == SessionState::Idle)
    })
    .await;

    // Still open: the next turn runs at once on the kept session.
    let (follow_up_req, _tool_status_2) = turn_request("[Owner]: Next question", None);
    let follow_up = participant
        .run_room_turn(follow_up_req)
        .await
        .expect("a follow-up turn runs on the idle session");
    assert_eq!(follow_up.content, "Immediate follow-up reply.");
    assert_eq!(
        tokio::fs::read_to_string(&sentinel_path)
            .await
            .expect("read sentinel"),
        "[{\"sentinel\":1}]"
    );
    reached_model.open_all();
    server_handle.abort();
    h.listener_handle.abort();
}

#[tokio::test]
async fn a_turn_fails_promptly_when_the_room_session_cannot_start() {
    // No main provider specs: the fork cannot build a provider chain, and
    // `run_room_turn` must return that failure instead of waiting on a turn
    // that never begins.
    let h = build_harness(Vec::new()).await;
    let (req, mut tool_status) = turn_request("[Owner]: Hello?", None);
    let outcome = wait::guarded(
        "room turn reports the failed start",
        h.participant.run_room_turn(req),
    )
    .await;
    let err = outcome.expect_err("a turn whose session cannot start fails");
    assert!(
        format!("{err:#}").to_lowercase().contains("provider"),
        "the cause is preserved for describe_turn_failure: {err:#}"
    );
    assert_eq!(
        tool_status.recv().await,
        Some(None),
        "the tool status is cleared on failure"
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn flush_and_close_appends_the_unseen_tail_without_a_model_turn_and_merges_an_episode() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "Mid-meeting update." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let mut events = session_events(&h).await;
    let (req, _tool_status) = turn_request("[Owner]: Status?", None);
    h.participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");
    wait::until_true("the session is idle before it is archived", || {
        h.registry
            .get(&room_session_address(ROOM_ID))
            .is_some_and(|info| info.state == SessionState::Idle)
    })
    .await;
    server.reset().await;

    h.participant
        .flush_and_close_local_session(LocalRoomFlushRequest {
            room_id: ROOM_ID.to_owned(),
            room_name: "Design Sync".to_owned(),
            from_seq: 5,
            end_seq: 7,
            unseen_transcript: Some(
                "<room_message seq=\"6\" role=\"owner\" sender=\"Josh\">\nWrap up.\n</room_message>"
                    .to_owned(),
            ),
            shared_minutes_path: None,
        })
        .await
        .expect("flush and close succeeds");

    let mut merged = None;
    wait::guarded("the flushed session completes and merges", async {
        loop {
            let kind = next_session_event("the archived room session", &mut events)
                .await
                .kind;
            if let SessionEventKind::Completed { status, .. } = kind {
                assert!(
                    matches!(status, AgentResultStatus::Completed),
                    "the archived session closes as Completed, got {status:?}"
                );
            } else if let SessionEventKind::MemoryMerged { episode_id } = kind {
                merged = episode_id;
                break;
            }
        }
    })
    .await;
    assert_eq!(
        merged.as_deref(),
        Some("ep-001"),
        "the tail is merged as an episode"
    );
    assert!(
        server
            .received_requests()
            .await
            .expect("requests")
            .is_empty(),
        "the archive flush runs zero model turns"
    );
    wait::until_true("the archived session leaves the registry", || {
        h.registry.get(&room_session_address(ROOM_ID)).is_none()
    })
    .await;

    let runs = h
        .store
        .list_completed_runs(RunFilter::default(), None, 10)
        .await
        .expect("list completed runs");
    assert_eq!(runs.runs.len(), 1, "one completed room run is stored");
    let (_, transcript) = h
        .store
        .read_run(&runs.runs.first().expect("the run").run_id)
        .await
        .expect("read run")
        .expect("the run exists");
    let texts: Vec<&str> = transcript.iter().map(|m| m.content.as_str()).collect();
    assert!(
        texts.iter().any(|t| t.contains("Wrap up.")),
        "the unseen tail is appended to the transcript: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("[Room archived — session closed.]")),
        "the archive note closes the transcript: {texts:?}"
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn flush_and_close_with_no_unseen_tail_closes_the_idle_session() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "Seen it all." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let mut events = session_events(&h).await;
    let (req, _tool_status) = turn_request("[Owner]: Status?", None);
    h.participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");
    wait::until_true("the session is idle before it is archived", || {
        h.registry
            .get(&room_session_address(ROOM_ID))
            .is_some_and(|info| info.state == SessionState::Idle)
    })
    .await;
    server.reset().await;

    h.participant
        .flush_and_close_local_session(LocalRoomFlushRequest {
            room_id: ROOM_ID.to_owned(),
            room_name: "Design Sync".to_owned(),
            from_seq: 9,
            end_seq: 9,
            unseen_transcript: None,
            shared_minutes_path: None,
        })
        .await
        .expect("flush and close succeeds");

    wait::guarded(
        "a seat that saw everything still closes its session",
        async {
            loop {
                if let SessionEventKind::Completed { status, .. } =
                    next_session_event("the archived room session", &mut events)
                        .await
                        .kind
                {
                    assert!(
                        matches!(status, AgentResultStatus::Completed),
                        "closed as Completed, got {status:?}"
                    );
                    break;
                }
            }
        },
    )
    .await;
    assert!(
        server
            .received_requests()
            .await
            .expect("requests")
            .is_empty(),
        "closing without a tail runs zero model turns"
    );
    h.listener_handle.abort();
}

async fn minutes_harness(response: ResponseTemplate) -> (MockServer, Harness) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(response)
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    (server, h)
}

/// Usage records the layout holds, newest last.
async fn usage_records(h: &Harness) -> Vec<residuum_inference::UsageRecord> {
    UsageRecorder::new(&h.layout)
        .load(DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC, None)
        .await
        .expect("load usage")
}

#[tokio::test]
async fn generate_minutes_uses_main_provider_chain_records_usage_and_handles_empty_error() {
    const MINUTES: &str = "# Meeting Minutes\n- Status reviewed.";
    let (server, h) = minutes_harness(ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{ "message": { "role": "assistant", "content": MINUTES } }],
        "usage": {"prompt_tokens": 40, "completion_tokens": 9}
    })))
    .await;

    let minutes = h
        .participant
        .generate_minutes("Write minutes for this transcript.".to_owned())
        .await
        .expect("minutes come back");
    assert_eq!(minutes, MINUTES);

    let body = only_request_body(&server).await;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .expect("messages array");
    assert_eq!(
        messages.len(),
        2,
        "a system prompt and the user prompt: {body}"
    );
    assert_eq!(
        messages
            .first()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str),
        Some("system")
    );
    assert_eq!(
        messages.last().and_then(|m| m.get("content")),
        Some(&json!("Write minutes for this transcript."))
    );
    assert!(
        body.get("tools").is_none_or(Value::is_null),
        "minutes are written without tools: {body}"
    );

    let records = usage_records(&h).await;
    assert_eq!(records.len(), 1, "one usage record for the one call");
    let record = records.first().expect("the record");
    assert_eq!(
        record.component,
        UsageComponent::Session {
            kind: "room_minutes".to_owned()
        }
    );
    assert!(record.usage.is_some(), "token usage is recorded");
    assert!(
        !h.layout.recent_messages_json().exists(),
        "minutes never touch the agent's 1:1 history"
    );
    let runs = h
        .store
        .list_completed_runs(RunFilter::default(), None, 10)
        .await
        .expect("list completed runs");
    assert!(
        runs.runs.is_empty(),
        "minutes start no session run: {:?}",
        runs.runs
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn generate_minutes_rejects_a_blank_completion_and_a_provider_failure() {
    {
        let (_server, h) = minutes_harness(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "  \n" } }]
        })))
        .await;
        let blank = h
            .participant
            .generate_minutes("Write minutes.".to_owned())
            .await;
        assert!(blank.is_err(), "a blank completion is an error: {blank:?}");
        assert!(
            blank
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("empty") || e.contains("blank")),
            "the error says the completion came back empty: {blank:?}"
        );
        let blank_runs = h
            .store
            .list_completed_runs(RunFilter::default(), None, 10)
            .await
            .expect("list completed runs");
        assert!(blank_runs.runs.is_empty(), "no session run for minutes");
        h.listener_handle.abort();
    }
    let (_server, h) = minutes_harness(ResponseTemplate::new(500)).await;
    let failed = h
        .participant
        .generate_minutes("Write minutes.".to_owned())
        .await;
    assert!(
        failed.is_err(),
        "a provider failure is an error: {failed:?}"
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn flush_and_close_with_shared_minutes_path_records_minutes_assistant_note() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "Noted." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let mut events = session_events(&h).await;
    let (req, _tool_status) = turn_request("[Owner]: Status?", None);
    h.participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");
    wait::until_true("the session is idle before the meeting wraps up", || {
        h.registry
            .get(&room_session_address(ROOM_ID))
            .is_some_and(|info| info.state == SessionState::Idle)
    })
    .await;
    server.reset().await;

    h.participant
        .flush_and_close_local_session(LocalRoomFlushRequest {
            room_id: ROOM_ID.to_owned(),
            room_name: "Design Sync".to_owned(),
            from_seq: 5,
            end_seq: 7,
            unseen_transcript: Some(
                "<room_message seq=\"6\" role=\"owner\" sender=\"Josh\">\nWrap up.\n</room_message>"
                    .to_owned(),
            ),
            shared_minutes_path: Some("team/minutes/2026-11-28-sync.md".to_owned()),
        })
        .await
        .expect("flush and close succeeds");

    wait::guarded("the wrapped-up session completes and merges", async {
        loop {
            let kind = next_session_event("the wrapped-up room session", &mut events)
                .await
                .kind;
            if let SessionEventKind::MemoryMerged { .. } = kind {
                break;
            }
        }
    })
    .await;
    let runs = h
        .store
        .list_completed_runs(RunFilter::default(), None, 10)
        .await
        .expect("list completed runs");
    let (_, transcript) = h
        .store
        .read_run(&runs.runs.first().expect("the run").run_id)
        .await
        .expect("read run")
        .expect("the run exists");
    let texts: Vec<&str> = transcript.iter().map(|m| m.content.as_str()).collect();
    assert!(
        texts.iter().any(|t| t.contains("Wrap up.")),
        "the unseen tail is appended: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains(
            "[Meeting wrapped up — minutes saved to `team/minutes/2026-11-28-sync.md`.]"
        )),
        "the minutes note names the shared file: {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("[Room archived — session closed.]")),
        "a wrap-up with minutes is not an archive: {texts:?}"
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn announce_user_inbox_publishes_user_inbox_added_event() {
    let (_server, h) = minutes_harness(ResponseTemplate::new(500)).await;
    let mut inbox = h
        .participant
        .bus_handle
        .subscribe::<_, UserInboxAddedEvent>(topics::UserInbox)
        .await
        .expect("subscribe to the user inbox topic");
    h.participant.announce_user_inbox("item-1").await;
    let event = wait::guarded("the user inbox announcement", inbox.recv())
        .await
        .expect("inbox stream open")
        .expect("inbox event");
    assert_eq!(
        event,
        UserInboxAddedEvent {
            item_id: "item-1".to_owned()
        }
    );
    h.listener_handle.abort();
}

#[tokio::test]
async fn close_local_session_stops_the_room_session_without_a_flush() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "Bye." } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;
    let (req, _tool_status) = turn_request("[Owner]: Status?", None);
    h.participant
        .run_room_turn(req)
        .await
        .expect("room turn succeeds");
    wait::until_true("the session is idle before it is deleted", || {
        h.registry
            .get(&room_session_address(ROOM_ID))
            .is_some_and(|info| info.state == SessionState::Idle)
    })
    .await;

    h.participant
        .close_local_session(ROOM_ID)
        .await
        .expect("close_local_session succeeds");
    wait::until_true("a deleted room's session leaves the registry", || {
        h.registry.get(&room_session_address(ROOM_ID)).is_none()
    })
    .await;
    h.listener_handle.abort();
}

/// A model that answers with nothing is not a decline in this runtime: the
/// agent loop rejects an empty response (`turn.rs`, after one retry), so the
/// turn fails and the room gets an error with that cause. A decline is a
/// turn that completes with nothing to say, which `TurnTracker` resolves at
/// `TurnEnded` (see `turn_tracker_tells_an_empty_completion_from_a_canceled_turn`).
#[tokio::test]
async fn an_empty_model_reply_is_a_failed_turn_that_keeps_its_cause() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "" } }]
        })))
        .mount(&server)
        .await;
    let h = build_harness(vec![mock_provider_spec(&server.uri())]).await;

    let (req, _tool_status) = turn_request("[Owner]: Anything to add?", None);
    let err = wait::guarded(
        "an empty room turn returns",
        h.participant.run_room_turn(req),
    )
    .await
    .expect_err("an empty model response fails the turn");
    let described = residuum_inference::describe_turn_failure(&err);
    assert!(
        described.details.contains("model returned empty response"),
        "the cause reaches the room's error banner: {}",
        described.details
    );
    h.listener_handle.abort();
}

fn started_tracker() -> (TurnTracker, mpsc::UnboundedSender<Option<String>>) {
    started_tracker_with(std::sync::Mutex::new(HashSet::new()))
}

fn started_tracker_with(
    requested: std::sync::Mutex<HashSet<SessionAddress>>,
) -> (TurnTracker, mpsc::UnboundedSender<Option<String>>) {
    let mut tracker = TurnTracker::new(false, Arc::new(requested), room_session_address(ROOM_ID));
    let (tool_status_tx, _tool_status_rx) = mpsc::unbounded_channel();
    assert!(
        tracker
            .on_event(
                SessionEventKind::TurnStarted {
                    turn_id: "run-1-t1".to_owned(),
                },
                &tool_status_tx,
            )
            .is_none()
    );
    (tracker, tool_status_tx)
}

#[test]
fn turn_tracker_tells_an_empty_completion_from_a_canceled_turn() {
    // Neither reports a reply or an error before `TurnEnded`, and no later
    // event resolves either while the session sits idle; what tells them
    // apart is whether this bridge asked for the cancel.
    let ended = SessionEventKind::TurnEnded {
        turn_id: "run-1-t1".to_owned(),
    };
    for requested in [false, true] {
        let mut requests = HashSet::new();
        if requested {
            requests.insert(room_session_address(ROOM_ID));
        }
        let (mut tracker, tool_status_tx) = started_tracker_with(std::sync::Mutex::new(requests));
        let outcome = tracker
            .on_event(ended.clone(), &tool_status_tx)
            .expect("a reply-less turn ends the wait at `TurnEnded`");
        assert_eq!(outcome.is_err(), requested, "{outcome:?}");
        if !requested {
            assert_eq!(outcome.unwrap(), RoomTurnOutput::default());
        }
    }
}

#[test]
fn turn_tracker_preserves_error_details_for_the_room_error_banner() {
    let (mut tracker, tool_status_tx) = started_tracker();
    assert!(
        tracker
            .on_event(
                SessionEventKind::Error {
                    message: "turn failed: the model provider request failed".to_owned(),
                    details: Some("upstream 503: overloaded".to_owned()),
                },
                &tool_status_tx,
            )
            .is_none()
    );
    let err = tracker
        .on_event(
            SessionEventKind::TurnEnded {
                turn_id: "run-1-t1".to_owned(),
            },
            &tool_status_tx,
        )
        .expect("the error ends the turn")
        .expect_err("a failed turn is an error");
    let described = residuum_inference::describe_turn_failure(&err);
    assert!(
        described.details.contains("upstream 503: overloaded"),
        "the cause chain reaches the banner's details: {}",
        described.details
    );
    assert!(
        described
            .details
            .contains("the model provider request failed"),
        "the message is kept too: {}",
        described.details
    );
}
