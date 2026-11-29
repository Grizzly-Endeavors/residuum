//! Integration tests for `/api/hub/rooms/*` and room frames on `/api/hub/ws`
//! (PR 1: local seats only).

use super::*;
use residuum_core::testing::gate::Gate;
use residuum_rooms::{
    LocalRoomAgentInfo, LocalRoomFlushRequest, LocalRoomTurnRequest, RoomParticipantBridge,
    RoomTurnOutput,
};

/// A local seat whose reply, and whether it holds, a test controls.
pub(super) struct FakeRoomParticipant {
    pub(super) reply: Result<String, String>,
    pub(super) hold_gate: Option<Arc<Gate>>,
    pub(super) cancelled: Arc<AtomicBool>,
    /// What a minutes completion on this seat's model answers.
    pub(super) minutes: Result<String, String>,
    /// Every wrap-up flush this seat was asked for, in order.
    pub(super) flushes: std::sync::Mutex<Vec<LocalRoomFlushRequest>>,
    /// Every user inbox item this seat announced.
    pub(super) announced: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl RoomParticipantBridge for FakeRoomParticipant {
    async fn run_room_turn(
        &self,
        req: LocalRoomTurnRequest,
    ) -> Result<RoomTurnOutput, anyhow::Error> {
        req.tool_status_tx.send(Some("thinking".to_owned())).ok();
        if let Some(gate) = &self.hold_gate {
            gate.entry().pass().await;
        }
        req.tool_status_tx.send(None).ok();
        self.reply
            .clone()
            .map(|content| RoomTurnOutput {
                content,
                attachments: Vec::new(),
            })
            .map_err(anyhow::Error::msg)
    }

    async fn cancel_local_turn(&self, _room_id: &str) -> Result<(), String> {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(gate) = &self.hold_gate {
            gate.open_all();
        }
        Ok(())
    }

    async fn close_local_session(&self, _room_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn flush_and_close_local_session(
        &self,
        req: LocalRoomFlushRequest,
    ) -> Result<(), String> {
        self.flushes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(req);
        Ok(())
    }

    async fn generate_minutes(&self, _prompt: String) -> Result<String, String> {
        self.minutes.clone()
    }

    async fn announce_user_inbox(&self, item_id: &str) {
        self.announced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(item_id.to_owned());
    }
}

/// Register Scout, whose seat answers `reply` and whose model writes
/// `MINUTES_FAKE` when asked for minutes. Returns the flag its cancellation
/// sets.
pub(super) fn scout_with(
    h: &Harness,
    reply: Result<String, String>,
    hold_gate: Option<Arc<Gate>>,
) -> Arc<AtomicBool> {
    scout_with_minutes(h, reply, hold_gate, Ok(MINUTES_FAKE.to_owned())).0
}

/// Register Scout with control over its minutes completion too: its
/// cancellation flag, and its participant for a test to inspect.
pub(super) fn scout_with_minutes(
    h: &Harness,
    reply: Result<String, String>,
    hold_gate: Option<Arc<Gate>>,
    minutes: Result<String, String>,
) -> (Arc<AtomicBool>, Arc<FakeRoomParticipant>) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let participant = Arc::new(FakeRoomParticipant {
        reply,
        hold_gate,
        cancelled: Arc::clone(&cancelled),
        minutes,
        flushes: std::sync::Mutex::new(Vec::new()),
        announced: std::sync::Mutex::new(Vec::new()),
    });
    h.rooms.register_local_agent(LocalRoomAgentInfo {
        name: "scout".to_owned(),
        display_name: "Scout".to_owned(),
        role: Some("Research".to_owned()),
        participant: Arc::clone(&participant) as Arc<dyn RoomParticipantBridge>,
    });
    (cancelled, participant)
}

/// What the fake Scout's model writes for minutes.
const MINUTES_FAKE: &str = "# Meeting Minutes: Status\n- All clear on my end.";

async fn next_room_frame(socket: &mut ClientSocket, expected_type: &str) -> Value {
    wait::guarded(format!("hub ws frame {expected_type}"), async {
        loop {
            let frame = next_frame(socket).await;
            if frame["type"] == expected_type {
                return frame;
            }
        }
    })
    .await
}

async fn wait_for_room_idle(socket: &mut ClientSocket, room_id: &str) {
    wait::guarded("room_turn_state idle", async {
        loop {
            let frame = next_frame(socket).await;
            if frame["type"] == "room_turn_state"
                && frame["room_id"] == room_id
                && frame["active_turn"].is_null()
            {
                return;
            }
        }
    })
    .await;
}

async fn room_detail(h: &Harness, room_id: &str) -> Value {
    h.get_expect(
        &format!("/api/hub/rooms/{room_id}?limit=50"),
        StatusCode::OK,
    )
    .await
}

/// Block until the room's turn loop has finished acting on every message so
/// far, read off the service's own event stream.
///
/// The post path emits one idle-looking `TurnState` before the loop starts,
/// so a single idle state proves nothing; two in a row with no message between
/// them is the loop's own finish signal. With no decision model in these
/// tests nothing can be picked after an idle state.
async fn settle(events: &mut broadcast::Receiver<residuum_rooms::RoomEvent>) {
    wait::guarded("room to settle after a post", async {
        let mut idle_in_a_row = 0_usize;
        loop {
            match events.recv().await {
                Ok(residuum_rooms::RoomEvent::Message { .. }) => idle_in_a_row = 0,
                Ok(residuum_rooms::RoomEvent::TurnState {
                    active_turn: None,
                    queued_seat_ids,
                    ..
                }) => {
                    idle_in_a_row = if queued_seat_ids.is_empty() {
                        idle_in_a_row + 1
                    } else {
                        0
                    };
                    if idle_in_a_row >= 2 {
                        return;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    panic!("test fell behind room events ({missed} missed)")
                }
                Err(broadcast::error::RecvError::Closed) => panic!("room events closed"),
            }
        }
    })
    .await;
}

async fn stage_attachment(h: &Harness, filename: &str, body: &'static str) -> String {
    let (up_status, up_body) = h
        .send_body(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/hub/uploads?filename={filename}"))
                .header("content-type", "application/octet-stream")
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
    assert_eq!(up_status, StatusCode::OK);
    let upload_json: Value = serde_json::from_slice(&up_body).unwrap();
    upload_json["id"].as_str().unwrap().to_owned()
}

async fn create_test_room(h: &Harness, name: &str, topic: Option<&str>) -> String {
    let created = h
        .expect(
            Method::POST,
            "/api/hub/rooms",
            Some(json!({
                "name": name,
                "topic": topic,
                "seat_ids": ["agent:scout"],
            })),
            StatusCode::CREATED,
        )
        .await;
    created["room"]["id"].as_str().unwrap().to_owned()
}

async fn post_message(h: &Harness, room_id: &str, body: Value, want: StatusCode) -> Value {
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/messages"),
        Some(body),
        want,
    )
    .await
}

/// Serve one agent card for `GET` on a loopback listener, as a sibling or
/// external hub would. Returns the base URL to register.
async fn serve_agent_card() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0_u8; 4096];
            let _n = sock.read(&mut buf).await.unwrap_or(0);
            let body = format!(
                r#"{{"name":"Planner","description":"Ops planner","version":"1.0",
                    "supportedInterfaces":[{{"url":"http://{addr}/","protocolBinding":"JSONRPC","protocolVersion":"1.0"}}],
                    "capabilities":{{"streaming":false}},"defaultInputModes":["text/plain"],
                    "defaultOutputModes":["text/plain"],"skills":[]}}"#
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.ok();
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn create_and_patch_room_pinned_roundtrip() {
    let h = Harness::new();
    scout_with(&h, Ok("Here.".to_owned()), None);

    let plain = h
        .expect(
            Method::POST,
            "/api/hub/rooms",
            Some(json!({ "name": "Plain", "seat_ids": ["agent:scout"] })),
            StatusCode::CREATED,
        )
        .await;
    let plain_id = plain["room"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        plain["room"]["pinned"],
        json!(false),
        "a room created without `pinned` is not pinned: {plain}"
    );

    let pinned = h
        .expect(
            Method::POST,
            "/api/hub/rooms",
            Some(json!({ "name": "Pinned", "seat_ids": ["agent:scout"], "pinned": true })),
            StatusCode::CREATED,
        )
        .await;
    let pinned_id = pinned["room"]["id"].as_str().unwrap().to_owned();
    assert_eq!(pinned["room"]["pinned"], json!(true), "{pinned}");

    let by_name = |list: &Value, id: &str| {
        list["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|room| room["id"] == id)
            .unwrap_or_else(|| panic!("room {id} missing from {list}"))
            .clone()
    };
    let list = h.get_expect("/api/hub/rooms", StatusCode::OK).await;
    assert_eq!(by_name(&list, &plain_id)["pinned"], json!(false));
    assert_eq!(by_name(&list, &pinned_id)["pinned"], json!(true));
    let detail = h
        .get_expect(&format!("/api/hub/rooms/{pinned_id}"), StatusCode::OK)
        .await;
    assert_eq!(detail["room"]["pinned"], json!(true), "{detail}");

    // Toggling one room leaves the other alone, and every read sees it.
    for (id, want) in [(&plain_id, true), (&pinned_id, false)] {
        let patched = h
            .expect(
                Method::PATCH,
                &format!("/api/hub/rooms/{id}"),
                Some(json!({ "pinned": want })),
                StatusCode::OK,
            )
            .await;
        // `PATCH` answers with the bare `RoomDetail`, unlike `POST`'s wrapper.
        assert_eq!(patched["pinned"], json!(want), "{patched}");
    }
    let list_after = h.get_expect("/api/hub/rooms", StatusCode::OK).await;
    assert_eq!(by_name(&list_after, &plain_id)["pinned"], json!(true));
    assert_eq!(by_name(&list_after, &pinned_id)["pinned"], json!(false));
    let detail_after = h
        .get_expect(&format!("/api/hub/rooms/{plain_id}"), StatusCode::OK)
        .await;
    assert_eq!(
        detail_after["room"]["pinned"],
        json!(true),
        "{detail_after}"
    );
}

#[tokio::test]
async fn candidates_endpoint_surfaces_remote_a2a_seats() {
    let h = Harness::new();
    scout_with(&h, Ok("Here.".to_owned()), None);
    let url = serve_agent_card().await;
    h.rooms_a2a
        .register_external(
            "aether/planner".to_owned(),
            format!("{url}/planner"),
            std::collections::HashMap::new(),
            residuum_a2a::AgentSource::Sibling,
        )
        .await;
    h.rooms_a2a
        .register_external(
            "partner".to_owned(),
            format!("{url}/partner"),
            std::collections::HashMap::new(),
            residuum_a2a::AgentSource::Config,
        )
        .await;

    let cands = h
        .get_expect("/api/hub/rooms/candidates", StatusCode::OK)
        .await;
    let by_seat = |seat: &str| {
        cands["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|cand| cand["seat_id"] == seat)
            .unwrap_or_else(|| panic!("seat {seat} missing from {cands}"))
            .clone()
    };
    assert_eq!(cands["candidates"].as_array().map(Vec::len), Some(3));
    let local = by_seat("agent:scout");
    assert_eq!(local["kind"], json!("local"));
    assert_eq!(local["instance"], Value::Null);
    // The listing refreshed the cards, so both remotes are online with
    // the names their cards advertise.
    let sibling = by_seat("a2a:aether/planner");
    assert_eq!(sibling["kind"], json!("sibling_a2a"), "{sibling}");
    assert_eq!(sibling["instance"], json!("aether"));
    assert_eq!(sibling["display_name"], json!("Planner"));
    assert_eq!(sibling["online"], json!(true), "{sibling}");
    let external = by_seat("a2a:partner");
    assert_eq!(external["kind"], json!("external_a2a"), "{external}");
    assert_eq!(external["instance"], Value::Null);
    assert_eq!(external["online"], json!(true), "{external}");
    assert!(
        !cands.to_string().contains("decision_model_active"),
        "never: the decision-model flag stays off the wire"
    );
}

#[tokio::test]
async fn rooms_start_empty_and_validate_the_create_request() {
    let h = Harness::new();
    scout_with(&h, Ok("Here.".to_owned()), None);

    assert_eq!(
        h.get_expect("/api/hub/rooms", StatusCode::OK).await["rooms"],
        json!([])
    );
    let cands = h
        .get_expect("/api/hub/rooms/candidates", StatusCode::OK)
        .await;
    assert_eq!(cands["candidates"].as_array().map(Vec::len), Some(1));
    assert_eq!(cands["candidates"][0]["seat_id"], "agent:scout");
    assert_eq!(cands["candidates"][0]["display_name"], "Scout");
    assert_eq!(cands["candidates"][0]["role"], "Research");
    assert_eq!(cands["candidates"][0]["online"], true);

    h.expect(
        Method::POST,
        "/api/hub/rooms",
        Some(json!({ "name": "   ", "seat_ids": ["agent:scout"] })),
        StatusCode::BAD_REQUEST,
    )
    .await;
    h.expect(
        Method::POST,
        "/api/hub/rooms",
        Some(json!({ "name": "Nobody", "seat_ids": [] })),
        StatusCode::BAD_REQUEST,
    )
    .await;
    h.expect(
        Method::POST,
        "/api/hub/rooms",
        Some(json!({ "name": "Ghost", "seat_ids": ["agent:nobody"] })),
        StatusCode::BAD_REQUEST,
    )
    .await;
    h.expect(
        Method::POST,
        "/api/hub/rooms",
        Some(json!({ "name": "Legacy", "seat_ids": ["agent:scout"], "pinned": true })),
        StatusCode::CREATED,
    )
    .await;
    let list = h.get_expect("/api/hub/rooms", StatusCode::OK).await;
    assert_eq!(list["rooms"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        list["rooms"][0].get("pinned"),
        Some(&Value::Bool(true)),
        "the create request's pinned flag is stored and returned: {list}"
    );
    assert_eq!(
        list["rooms"][0]["minutes_shared_path"],
        Value::Null,
        "a room with no captured notes names no minutes file: {list}"
    );
    h.get_expect("/api/hub/rooms/not-an-id", StatusCode::BAD_REQUEST)
        .await;
}

#[tokio::test]
async fn a_new_room_defaults_to_mentions_only_and_routing_mode_is_patched() {
    let h = Harness::new();
    scout_with(&h, Ok("Here.".to_owned()), None);

    let room_id = create_test_room(&h, "Ops Sync", Some("Status")).await;
    let detail = room_detail(&h, &room_id).await;
    assert_eq!(detail["room"]["routing_mode"], "mentions_only");
    assert_eq!(detail["room"]["status"], "active");
    assert_eq!(detail["room"]["topic"], "Status");
    assert_eq!(detail["room"]["roster"][0]["seat_id"], "agent:scout");
    assert_eq!(
        detail["room"]["historical_participants"],
        json!(["agent:scout"])
    );
    assert_eq!(detail["room"]["unread_count"], 0);
    assert_eq!(detail["messages"], json!([]));

    let patched = h
        .expect(
            Method::PATCH,
            &format!("/api/hub/rooms/{room_id}"),
            Some(json!({ "routing_mode": "auto", "topic": "" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(patched["routing_mode"], "auto");
    assert_eq!(patched["topic"], Value::Null);

    h.expect(
        Method::PATCH,
        &format!("/api/hub/rooms/{room_id}"),
        Some(json!({ "routing_mode": "whenever" })),
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
async fn room_lifecycle_reaches_the_socket_and_archived_rooms_refuse_posts() {
    let h = Harness::new();
    scout_with(&h, Ok("All clear on my end.".to_owned()), None);

    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    let room_id = create_test_room(&h, "Ops Sync", Some("Status")).await;
    let ws_created = next_room_frame(&mut socket, "room_updated").await;
    assert_eq!(ws_created["room"]["id"], room_id);
    assert_eq!(ws_created["room"]["routing_mode"], "mentions_only");

    let posted = post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout please review this" }),
        StatusCode::ACCEPTED,
    )
    .await;
    assert_eq!(posted["kind"], "owner");
    assert_eq!(posted["seq"], 1);

    let ws_owner_msg = next_room_frame(&mut socket, "room_message").await;
    assert_eq!(ws_owner_msg["message"]["kind"], "owner");
    assert_eq!(
        ws_owner_msg["unread_count"], 0,
        "owner posts are not unread"
    );
    let ws_agent_msg = next_room_frame(&mut socket, "room_message").await;
    assert_eq!(ws_agent_msg["message"]["kind"], "agent");
    assert_eq!(ws_agent_msg["message"]["content"], "All clear on my end.");
    assert_eq!(
        ws_agent_msg["unread_count"], 1,
        "one agent message is unread"
    );
    wait_for_room_idle(&mut socket, &room_id).await;

    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/read"),
        Some(json!({ "seq": 2 })),
        StatusCode::NO_CONTENT,
    )
    .await;
    let detail = room_detail(&h, &room_id).await;
    assert_eq!(detail["room"]["unread_count"], 0);
    assert_eq!(detail["room"]["last_read_seq"], 2);
    assert_eq!(detail["messages"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn archived_rooms_are_read_only_and_reopening_resumes_the_room() {
    let h = Harness::new();
    scout_with(&h, Ok("All clear on my end.".to_owned()), None);
    let room_id = create_test_room(&h, "Ops Sync", Some("Status")).await;
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    let archived = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/archive"), StatusCode::OK)
        .await;
    assert_eq!(archived["room"]["status"], "archived");
    assert!(archived["room"]["archived_at"].is_string());
    next_room_frame(&mut socket, "room_updated").await;

    post_message(
        &h,
        &room_id,
        json!({ "content": "too late" }),
        StatusCode::CONFLICT,
    )
    .await;
    // Archive, stop, and reopen are idempotent; only Continue refuses.
    let again = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/archive"), StatusCode::OK)
        .await;
    assert_eq!(again["room"]["status"], "archived", "archive is idempotent");
    let stopped = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/stop"), StatusCode::OK)
        .await;
    assert_eq!(
        stopped["status"], "archived",
        "stop leaves an archived room archived"
    );
    h.post_expect(
        &format!("/api/hub/rooms/{room_id}/continue"),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        room_detail(&h, &room_id).await["messages"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "nothing was appended to the archived transcript"
    );

    let reopened = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/reopen"), StatusCode::OK)
        .await;
    assert_eq!(reopened["status"], "active");
    assert!(reopened["archived_at"].is_null());
    next_room_frame(&mut socket, "room_updated").await;
    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout and we are back" }),
        StatusCode::ACCEPTED,
    )
    .await;
    next_room_frame(&mut socket, "room_message").await;
    next_room_frame(&mut socket, "room_message").await;
    wait_for_room_idle(&mut socket, &room_id).await;
    assert_eq!(
        room_detail(&h, &room_id).await["messages"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "a reopened room takes posts again"
    );

    h.expect(
        Method::DELETE,
        &format!("/api/hub/rooms/{room_id}"),
        None,
        StatusCode::NO_CONTENT,
    )
    .await;
    let ws_deleted = next_room_frame(&mut socket, "room_deleted").await;
    assert_eq!(ws_deleted["room_id"], room_id);
    h.get_expect(&format!("/api/hub/rooms/{room_id}"), StatusCode::NOT_FOUND)
        .await;
    assert_eq!(
        h.get_expect("/api/hub/rooms", StatusCode::OK).await["rooms"],
        json!([])
    );
}

#[tokio::test]
async fn an_owner_post_mid_turn_is_accepted_never_a_409_and_stop_cancels() {
    let h = Harness::new();
    let gate = Arc::new(Gate::closed("http-mid-turn-gate"));
    let cancelled = scout_with(&h, Ok("Late reply.".to_owned()), Some(Arc::clone(&gate)));

    let room_id = create_test_room(&h, "Hold", None).await;
    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout start" }),
        StatusCode::ACCEPTED,
    )
    .await;
    gate.until_held(1).await;
    let mid = room_detail(&h, &room_id).await;
    assert!(
        mid["room"]["active_turn"].is_object(),
        "a seat turn is in flight: {mid}"
    );

    // Decision 3: an owner post during a turn is accepted, never refused.
    let second = post_message(
        &h,
        &room_id,
        json!({ "content": "and while you're at it, check the cache" }),
        StatusCode::ACCEPTED,
    )
    .await;
    assert_eq!(second["seq"], 2);
    let detail = room_detail(&h, &room_id).await;
    assert_eq!(detail["room"]["last_seq"], 2);

    let stopped = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/stop"), StatusCode::OK)
        .await;
    assert!(stopped["active_turn"].is_null());
    assert!(
        cancelled.load(Ordering::SeqCst),
        "the in-flight turn was told to cancel"
    );
    h.post_expect(&format!("/api/hub/rooms/{room_id}/stop"), StatusCode::OK)
        .await;
    h.post_expect("/api/hub/rooms/nope/stop", StatusCode::BAD_REQUEST)
        .await;
}

#[tokio::test]
async fn auto_routing_without_a_decision_model_degrades_to_mentions() {
    let h = Harness::new();
    scout_with(&h, Ok("Should not speak.".to_owned()), None);

    let room_id = create_test_room(&h, "Auto", None).await;
    let mut events = h.rooms.subscribe_events();
    h.expect(
        Method::PATCH,
        &format!("/api/hub/rooms/{room_id}"),
        Some(json!({ "routing_mode": "auto" })),
        StatusCode::OK,
    )
    .await;

    // Unaddressed: no decision model is configured, so the room stays idle
    // and nothing is recorded as a selector failure (Decision 2).
    post_message(
        &h,
        &room_id,
        json!({ "content": "anyone have anything?" }),
        StatusCode::ACCEPTED,
    )
    .await;
    settle(&mut events).await;
    let idle = room_detail(&h, &room_id).await;
    assert_eq!(idle["room"]["window"]["selector_error"], Value::Null);
    assert_eq!(idle["room"]["window"]["paused_at_cap"], false);
    assert_eq!(idle["messages"].as_array().map(Vec::len), Some(1));

    // An explicit @mention still speaks in auto mode.
    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout report" }),
        StatusCode::ACCEPTED,
    )
    .await;
    settle(&mut events).await;
    let routed = room_detail(&h, &room_id).await;
    assert_eq!(
        routed["messages"].as_array().map(Vec::len),
        Some(3),
        "unaddressed owner, addressed owner, then the agent reply"
    );
    assert_eq!(routed["messages"][2]["kind"], "agent");
    assert_eq!(routed["messages"][2]["content"], "Should not speak.");
    assert_eq!(routed["room"]["unread_count"], 1);

    // Continue only applies to a room paused at its cap.
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/continue"),
        None,
        StatusCode::CONFLICT,
    )
    .await;
}

#[tokio::test]
async fn unread_counts_only_agent_messages_after_last_read() {
    let h = Harness::new();
    scout_with(&h, Ok("Noted.".to_owned()), None);
    let room_id = create_test_room(&h, "Unread", None).await;
    let mut events = h.rooms.subscribe_events();

    // An unaddressed owner message in mentions-only mode gets no reply and
    // never counts as unread.
    post_message(
        &h,
        &room_id,
        json!({ "content": "log note, no reply needed" }),
        StatusCode::ACCEPTED,
    )
    .await;
    settle(&mut events).await;
    let detail = room_detail(&h, &room_id).await;
    assert_eq!(detail["room"]["unread_count"], 0);
    assert_eq!(
        detail["room"]["last_read_seq"], 1,
        "the owner has read the message they just posted"
    );

    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout one" }),
        StatusCode::ACCEPTED,
    )
    .await;
    settle(&mut events).await;
    let one = room_detail(&h, &room_id).await;
    assert_eq!(one["room"]["last_seq"], 3, "owner (2) then agent (3)");
    assert_eq!(one["room"]["unread_count"], 1);

    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout two" }),
        StatusCode::ACCEPTED,
    )
    .await;
    settle(&mut events).await;
    let two = room_detail(&h, &room_id).await;
    assert_eq!(two["room"]["last_seq"], 5, "owner (4) then agent (5)");
    assert_eq!(
        two["room"]["last_read_seq"], 4,
        "the owner's post moved the cursor"
    );
    assert_eq!(
        two["room"]["unread_count"], 1,
        "only the agent reply after the owner's latest post is unread"
    );

    // Reading partway counts only agent messages after the cursor.
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/read"),
        Some(json!({ "seq": 3 })),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(
        room_detail(&h, &room_id).await["room"]["unread_count"],
        1,
        "a cursor behind the owner's post still leaves the newest reply unread"
    );

    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/read"),
        Some(json!({ "seq": 5 })),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(room_detail(&h, &room_id).await["room"]["unread_count"], 0);
    // A cursor that moves backwards does not resurrect unread messages.
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/read"),
        Some(json!({ "seq": 1 })),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(room_detail(&h, &room_id).await["room"]["unread_count"], 0);
}

#[tokio::test]
async fn a_failed_seat_turn_reaches_the_socket_as_room_error_and_never_the_transcript() {
    let h = Harness::new();
    scout_with(
        &h,
        Err("provider rejected the request: token sk-live-SECRET".to_owned()),
        None,
    );
    let mut events = h.rooms.subscribe_events();

    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    let room_id = create_test_room(&h, "Broken", None).await;
    next_room_frame(&mut socket, "room_updated").await;

    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout go" }),
        StatusCode::ACCEPTED,
    )
    .await;
    next_room_frame(&mut socket, "room_message").await;
    let ws_error = next_room_frame(&mut socket, "room_error").await;
    assert_eq!(ws_error["room_id"], room_id);
    assert_eq!(ws_error["seat_id"], "agent:scout");
    let message = ws_error["message"].as_str().unwrap();
    assert!(
        message.contains("Scout") && message.contains("could not reply"),
        "the owner-facing message names the seat: {message}"
    );
    assert!(
        ws_error["details"].as_str().is_some_and(|d| !d.is_empty()),
        "technical detail is carried alongside: {ws_error}"
    );
    wait_for_room_idle(&mut socket, &room_id).await;

    // The service event carries the same shape as the socket frame, and the
    // one idle turn state after it is the halted loop settling: a loop that
    // ended on an error never restarts, so it emits no second idle state.
    wait::guarded(
        "the service's RoomEvent::Error then an idle turn state",
        async {
            let mut saw_error = false;
            loop {
                match events.recv().await {
                    Ok(residuum_rooms::RoomEvent::Error {
                        room_id: id,
                        seat_id,
                        ..
                    }) => {
                        assert_eq!(id.as_str(), room_id);
                        assert_eq!(seat_id.as_deref(), Some("agent:scout"));
                        saw_error = true;
                    }
                    Ok(residuum_rooms::RoomEvent::TurnState {
                        active_turn: None,
                        queued_seat_ids,
                        ..
                    }) if saw_error && queued_seat_ids.is_empty() => return,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        panic!("test fell behind room events ({missed} missed)")
                    }
                    Err(broadcast::error::RecvError::Closed) => panic!("room events closed"),
                }
            }
        },
    )
    .await;

    // Bug #8: nothing about the failure is written to the transcript.
    let detail = room_detail(&h, &room_id).await;
    let transcript = serde_json::to_string(&detail["messages"]).unwrap();
    assert_eq!(detail["messages"].as_array().map(Vec::len), Some(1));
    assert!(
        !transcript.contains("SECRET") && !transcript.contains("could not reply"),
        "the transcript must hold only the owner's message: {transcript}"
    );
}

#[tokio::test]
async fn a_room_message_consumes_its_upload_and_serves_the_attachment() {
    let h = Harness::new();
    scout_with(&h, Ok("Got the file.".to_owned()), None);
    let room_id = create_test_room(&h, "Files", None).await;

    post_message(
        &h,
        &room_id,
        json!({ "content": "   " }),
        StatusCode::BAD_REQUEST,
    )
    .await;
    post_message(
        &h,
        &room_id,
        json!({ "content": "x", "upload_ids": ["not-an-upload-id"] }),
        StatusCode::BAD_REQUEST,
    )
    .await;

    let upload_id = stage_attachment(&h, "notes.txt", "room attachment body").await;
    let posted = post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout review", "upload_ids": [upload_id, upload_id] }),
        StatusCode::ACCEPTED,
    )
    .await;
    let attachments = posted["attachments"].as_array().unwrap();
    assert_eq!(attachments.len(), 1, "a repeated upload id attaches once");
    assert_eq!(attachments[0]["id"], upload_id);
    assert_eq!(attachments[0]["filename"], "notes.txt");
    assert_eq!(attachments[0]["size"], 20);
    let att_url = posted["attachments"][0]["url"].as_str().unwrap();
    assert_eq!(
        att_url,
        format!("/api/hub/rooms/{room_id}/attachments/{upload_id}")
    );
    assert!(
        h.uploads.resolve(&upload_id).await.is_err(),
        "the staged upload is consumed"
    );

    let (att_headers, att_bytes) = h.request_ok(Method::GET, att_url, "").await;
    assert_eq!(att_bytes, b"room attachment body");
    assert_eq!(att_headers["x-content-type-options"], "nosniff");
    assert_eq!(
        att_headers["content-disposition"],
        "inline; filename=\"notes.txt\""
    );

    // Attachments-only posts are valid and consume the upload too.
    let second = stage_attachment(&h, "diagram.png", "png-bytes").await;
    let attachments_only = post_message(
        &h,
        &room_id,
        json!({ "content": "", "upload_ids": [second] }),
        StatusCode::ACCEPTED,
    )
    .await;
    assert_eq!(attachments_only["attachments"][0]["mime_type"], "image/png");

    // Unknown ids, and ids that try to be a path, are simply not found.
    let unknown_id = "0".repeat(32);
    h.get_expect(
        &format!("/api/hub/rooms/{room_id}/attachments/{unknown_id}"),
        StatusCode::NOT_FOUND,
    )
    .await;
    h.get_expect(
        &format!("/api/hub/rooms/{room_id}/attachments/..%2F..%2Froom.json"),
        StatusCode::NOT_FOUND,
    )
    .await;
    h.get_expect(
        &format!("/api/hub/rooms/not-an-id/attachments/{upload_id}"),
        StatusCode::BAD_REQUEST,
    )
    .await;
}

/// Drive the socket's room-forwarding arm with a receiver that has really
/// fallen behind its broadcast channel (Problem #7). The lag is produced by
/// the channel itself, not by timing: the receiver skips what exceeded the
/// channel's capacity before `forward_room_event` ever sees it.
#[tokio::test]
async fn a_socket_that_falls_behind_room_events_is_told_to_resync_and_keeps_receiving() {
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    type ClientEnd = tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>;
    async fn read(client: &mut ClientEnd) -> Value {
        let frame = wait::guarded("a frame on the socket", client.next())
            .await
            .expect("socket open")
            .expect("socket error");
        match frame {
            WsMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other @ (WsMessage::Binary(_)
            | WsMessage::Ping(_)
            | WsMessage::Pong(_)
            | WsMessage::Close(_)
            | WsMessage::Frame(_)) => panic!("expected a text frame, got {other:?}"),
        }
    }

    let (server_side, client_side) = tokio::io::duplex(64 * 1024);
    let server = tokio_tungstenite::WebSocketStream::from_raw_socket(
        server_side,
        tokio_tungstenite::tungstenite::protocol::Role::Server,
        None,
    )
    .await;
    let mut client = tokio_tungstenite::WebSocketStream::from_raw_socket(
        client_side,
        tokio_tungstenite::tungstenite::protocol::Role::Client,
        None,
    )
    .await;
    let mut outbound = crate::http::ws::DuplexSink(server.split().0);
    let room_id = residuum_rooms::RoomId::parse("room_01jcv8k9m2p4q7").unwrap();
    let (tx, mut room_events) = broadcast::channel::<residuum_rooms::RoomEvent>(4);
    for _ in 0..6 {
        tx.send(residuum_rooms::RoomEvent::Deleted {
            room_id: room_id.clone(),
        })
        .unwrap();
    }
    let lagged = room_events.recv().await;
    assert!(
        matches!(lagged, Err(broadcast::error::RecvError::Lagged(2))),
        "the receiver must have really skipped events: {lagged:?}"
    );
    assert!(
        crate::http::ws::forward_room_event(&mut outbound, lagged).await,
        "a lagged connection stays open"
    );
    assert_eq!(
        read(&mut client).await,
        json!({ "type": "room_resync", "missed": 2 }),
        "the client is told how many room events it skipped, so it re-reads          instead of trusting a possibly stale turn state"
    );

    // The same connection keeps forwarding what comes after the gap.
    let next = room_events.recv().await;
    assert!(next.is_ok(), "the oldest kept event follows the gap");
    assert!(crate::http::ws::forward_room_event(&mut outbound, next).await);
    assert_eq!(
        read(&mut client).await,
        json!({ "type": "room_deleted", "room_id": "room_01jcv8k9m2p4q7" })
    );
}

/// Post one `@Scout` message and wait until its reply has landed and the
/// room's turn loop has gone idle again.
async fn post_and_settle(h: &Harness, socket: &mut ClientSocket, room_id: &str, content: &str) {
    post_message(
        h,
        room_id,
        json!({ "content": content }),
        StatusCode::ACCEPTED,
    )
    .await;
    next_room_frame(socket, "room_message").await;
    next_room_frame(socket, "room_message").await;
    wait_for_room_idle(socket, room_id).await;
}

/// POST to `uri` with no body at all, and return the status, headers and
/// raw body.
async fn post_bodyless(h: &Harness, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    h.send(
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

/// The minutes path of the room's only captured meeting so far.
fn only_meeting_path(captured: &Value) -> &str {
    let meetings = captured["room"]["meetings"].as_array().expect("meetings");
    assert_eq!(meetings.len(), 1, "one captured slice: {captured}");
    meetings[0]["shared_path"]
        .as_str()
        .expect("a shared minutes path")
}

/// The user and agent inbox items of `agent`, sorted by filename.
fn inbox_items(dir: &std::path::Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .map(|entry| entry.expect("inbox entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).expect("inbox item readable");
            serde_json::from_str(&text).expect("inbox item is JSON")
        })
        .collect()
}

/// The wrap-up flushes Scout's seat was asked for.
fn scout_flushes(scout: &FakeRoomParticipant) -> Vec<LocalRoomFlushRequest> {
    scout
        .flushes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Check the first capture's response and everything it left on disk.
fn assert_first_capture(h: &Harness, scout: &FakeRoomParticipant, room_id: &str, captured: &Value) {
    assert_eq!(
        captured["room"]["status"], "active",
        "capture keeps the room open"
    );
    assert_eq!(
        captured["room"]["meetings"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(captured["room"]["last_captured_seq"], 3, "{captured}");
    assert_eq!(
        captured["room"]["unread_count"], 0,
        "the capture divider is a system notice, never unread"
    );
    let minutes = captured["minutes_markdown"]
        .as_str()
        .expect("minutes markdown");
    assert!(
        minutes.contains("All clear"),
        "minutes come from the seat's model: {minutes}"
    );
    assert_eq!(
        captured["messages"].as_array().map(Vec::len),
        Some(3),
        "a divider was appended"
    );
    let shared_path = only_meeting_path(captured);
    assert!(
        shared_path.starts_with("team/minutes/")
            && std::path::Path::new(shared_path)
                .extension()
                .is_some_and(|ext| ext == "md"),
        "the path is workspace-relative, so the file panel can open it: {shared_path}"
    );
    let shared_file = h.root.path().join(shared_path);
    let shared_text = std::fs::read_to_string(&shared_file)
        .unwrap_or_else(|e| panic!("{} on disk: {e}", shared_file.display()));
    assert!(shared_text.contains("All clear"));
    let room_dir = h.root.path().join("hub").join("rooms").join(room_id);
    assert!(
        std::fs::read_to_string(room_dir.join("minutes.md")).is_ok_and(|t| t.contains("All clear")),
        "the latest minutes are cached in the room"
    );
    let meeting_id = captured["room"]["meetings"][0]["id"].as_str().unwrap();
    let meeting_file = room_dir.join("meetings").join(format!("{meeting_id}.md"));
    assert!(meeting_file.is_file(), "{}", meeting_file.display());
    assert_eq!(captured["room"]["minutes"]["shared_path"], shared_path);
    assert_first_capture_inboxes(h, scout, room_id, captured, shared_path);
}

/// The first capture's inbox items and its wrap-up of Scout's session.
fn assert_first_capture_inboxes(
    h: &Harness,
    scout: &FakeRoomParticipant,
    room_id: &str,
    captured: &Value,
    shared_path: &str,
) {
    // One user inbox item (announced) and one item in Scout's agent inbox.
    let inbox_ref = captured["room"]["meetings"][0]["inbox_ref"]
        .as_str()
        .expect("a user inbox item");
    assert!(inbox_ref.starts_with("scout/user/"), "{inbox_ref}");
    let item_id = inbox_ref.rsplit('/').next().unwrap();
    assert_eq!(
        scout
            .announced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_slice(),
        [item_id],
        "the user inbox item is announced"
    );
    let user_items = inbox_items(&h.root.path().join("scout").join("inbox").join("user"));
    let user_item = user_items
        .first()
        .expect("the owner's inbox item is on disk");
    assert_eq!(user_item["title"], "Meeting minutes: Ops Sync");
    assert_eq!(user_item["source"], format!("room:{room_id}"));
    let agent_items = inbox_items(&h.root.path().join("scout").join("inbox").join("agent"));
    let agent_item = agent_items.first().expect("Scout's inbox item is on disk");
    assert_eq!(agent_item["title"], "Meeting minutes: Ops Sync");
    assert_eq!(
        (user_items.len(), agent_items.len()),
        (1, 1),
        "one slice, one item per inbox"
    );
    // Scout saw everything, so its session is wrapped up naming the minutes.
    let flushes = scout_flushes(scout);
    assert_eq!(flushes.len(), 1, "the seat's session is wrapped up");
    assert_eq!(flushes[0].shared_minutes_path.as_deref(), Some(shared_path));
}

#[tokio::test]
async fn capture_notes_endpoint_accepts_empty_and_explicit_mode_rejects_bad_and_caught_up() {
    let h = Harness::new();
    let scout = scout_with_minutes(
        &h,
        Ok("All clear on my end.".to_owned()),
        None,
        Ok(MINUTES_FAKE.to_owned()),
    )
    .1;
    let room_id = create_test_room(&h, "Ops Sync", Some("Status")).await;
    let capture_uri = format!("/api/hub/rooms/{room_id}/capture-notes");

    // Nothing said yet: a capture is caught up, not an error to retry.
    let caught_up = h
        .expect(
            Method::POST,
            &capture_uri,
            Some(json!({})),
            StatusCode::CONFLICT,
        )
        .await;
    assert!(
        caught_up["error"]
            .as_str()
            .is_some_and(|e| e.contains("no new messages")),
        "{caught_up}"
    );

    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");
    post_and_settle(&h, &mut socket, &room_id, "@Scout status?").await;
    // The owner has the room open and has read through the reply.
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/read"),
        Some(json!({ "seq": 2 })),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(room_detail(&h, &room_id).await["room"]["unread_count"], 0);

    // An empty body is `{ "mode": "new" }`.
    let (status, headers, body) = post_bodyless(&h, &capture_uri).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        headers["content-type"].to_str().unwrap(),
        "application/json"
    );
    let captured: Value = serde_json::from_slice(&body).unwrap();
    assert_first_capture(&h, &scout, &room_id, &captured);
    let shared_path = only_meeting_path(&captured).to_owned();
    assert_refused_captures(&h, &capture_uri, &room_id).await;

    // A second round captures a second, distinct slice.
    post_and_settle(&h, &mut socket, &room_id, "@Scout anything else?").await;
    let again = h
        .expect(
            Method::POST,
            &capture_uri,
            Some(json!({ "mode": "new" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        again["room"]["meetings"].as_array().map(Vec::len),
        Some(2),
        "{again}"
    );
    let second_path = again["room"]["meetings"][1]["shared_path"]
        .as_str()
        .unwrap();
    assert_ne!(second_path, shared_path, "each slice gets its own file");
    assert!(h.root.path().join(second_path).is_file());
    assert_eq!(
        inbox_items(&h.root.path().join("scout").join("inbox").join("agent")).len(),
        2,
        "each slice reaches the seat's inbox once"
    );
    let later_flushes = scout_flushes(&scout);
    assert_eq!(
        later_flushes.len(),
        2,
        "the seat's session is wrapped up once per slice"
    );
    assert_eq!(
        later_flushes[1].shared_minutes_path.as_deref(),
        Some(second_path)
    );
}

/// Caught up again, whichever way the request names the mode; a bad mode or
/// a body that isn't JSON is `400`; none of them appends anything.
async fn assert_refused_captures(h: &Harness, capture_uri: &str, room_id: &str) {
    h.expect(
        Method::POST,
        capture_uri,
        Some(json!({ "mode": "new" })),
        StatusCode::CONFLICT,
    )
    .await;
    h.expect(
        Method::POST,
        capture_uri,
        Some(json!({ "mode": "bogus" })),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let (bad_status, _, bad_body) = h
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(capture_uri)
                .header("content-type", "application/json")
                .body(Body::from("{not json"))
                .unwrap(),
        )
        .await;
    assert_eq!(
        bad_status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&bad_body)
    );
    let detail = room_detail(h, room_id).await;
    assert_eq!(detail["room"]["meetings"].as_array().map(Vec::len), Some(1));
    assert!(
        detail["messages"].as_array().is_some_and(|m| m
            .iter()
            .all(|msg| msg["kind"] != "system" || msg["seq"] == 3)),
        "a refused capture appends nothing: {detail}"
    );
}

#[tokio::test]
async fn archive_endpoint_returns_minutes_markdown_and_artifacts_origin_still_blocked() {
    let h = Harness::new();
    // A seat whose model is down: archive still succeeds, on the template.
    scout_with_minutes(
        &h,
        Ok("Seen it.".to_owned()),
        None,
        Err("provider down".to_owned()),
    );
    let room_id = create_test_room(&h, "Wrap", None).await;
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");
    post_and_settle(&h, &mut socket, &room_id, "@Scout take a look").await;

    let artifacts_app = h.app.clone().layer(axum::middleware::from_fn(
        |mut req: Request<Body>, next: axum::middleware::Next| async move {
            req.extensions_mut()
                .insert(residuum_net::workbench::ArtifactsOrigin);
            next.run(req).await
        },
    ));
    let refused = artifacts_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/hub/rooms/{room_id}/capture-notes"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        refused.status(),
        StatusCode::FORBIDDEN,
        "an artifacts-origin page cannot capture notes"
    );

    let archived = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/archive"), StatusCode::OK)
        .await;
    assert_eq!(archived["room"]["status"], "archived");
    let minutes = archived["minutes_markdown"]
        .as_str()
        .expect("minutes on archive");
    assert!(
        minutes.contains("Meeting Minutes: Wrap") && minutes.contains("messages 1–2"),
        "the deterministic template still names the meeting and its range: {minutes}"
    );
    let shared_path = archived["room"]["minutes"]["shared_path"]
        .as_str()
        .expect("the archive names its minutes file");
    assert!(h.root.path().join(shared_path).is_file());
    assert_eq!(
        archived["room"]["meetings"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(archived["room"]["meetings"][0]["shared_path"], shared_path);

    // Archiving again writes no second slice.
    let again = h
        .post_expect(&format!("/api/hub/rooms/{room_id}/archive"), StatusCode::OK)
        .await;
    assert_eq!(again["room"]["meetings"].as_array().map(Vec::len), Some(1));
    h.expect(
        Method::POST,
        &format!("/api/hub/rooms/{room_id}/capture-notes"),
        Some(json!({ "mode": "new" })),
        StatusCode::CONFLICT,
    )
    .await;
}

#[tokio::test]
async fn hub_ws_suppresses_room_events_through_artifacts_origin() {
    let h = Harness::new();
    scout_with(&h, Ok("Quiet room reply.".to_owned()), None);

    let normal_addr = h.serve().await;
    let mut normal_socket = connect_hub(normal_addr).await;
    assert_eq!(
        next_frame(&mut normal_socket).await["type"],
        "agents_snapshot"
    );

    let artifacts_app = h.app.clone().layer(axum::middleware::from_fn(
        |mut req: Request<Body>, next: axum::middleware::Next| async move {
            req.extensions_mut()
                .insert(residuum_net::workbench::ArtifactsOrigin);
            next.run(req).await
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let artifacts_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, artifacts_app).await.ok();
    });

    let mut artifacts_socket = connect_hub(artifacts_addr).await;
    assert_eq!(
        next_frame(&mut artifacts_socket).await["type"],
        "agents_snapshot"
    );

    let room_id = create_test_room(&h, "Private Sync", None).await;
    let ws_created = next_room_frame(&mut normal_socket, "room_updated").await;
    assert_eq!(ws_created["room"]["id"], room_id);

    post_message(
        &h,
        &room_id,
        json!({ "content": "@Scout report" }),
        StatusCode::ACCEPTED,
    )
    .await;
    let ws_msg = next_room_frame(&mut normal_socket, "room_message").await;
    assert_eq!(ws_msg["room_id"], room_id);
    wait_for_room_idle(&mut normal_socket, &room_id).await;

    h.directory
        .events
        .send(HubEvent::notice(
            crate::types::NoticeLevel::Info,
            "hub-level notice".to_owned(),
            None,
        ))
        .unwrap();
    send_client(&mut artifacts_socket, &json!({ "type": "ping" })).await;

    let mut saw_notice = false;
    let mut saw_pong = false;
    wait::guarded("non-room notice and pong on artifacts socket", async {
        while !(saw_notice && saw_pong) {
            let frame = next_frame(&mut artifacts_socket).await;
            let frame_type = frame["type"].as_str().unwrap_or("");
            assert!(
                !frame_type.starts_with("room_"),
                "artifacts-origin ws must not receive room frames, got: {frame}"
            );
            if frame_type == "notice" && frame["message"] == "hub-level notice" {
                saw_notice = true;
            } else if frame_type == "pong" {
                saw_pong = true;
            }
        }
    })
    .await;
}
