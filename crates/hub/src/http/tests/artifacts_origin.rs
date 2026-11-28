//! Requests the artifacts listener forwards to the hub router: the routes
//! they are refused, and what a client can't fake.

use super::*;
use residuum_net::workbench::ArtifactsOrigin;

/// The routes a request through the artifacts origin is refused.
/// A syntactically valid but unknown attachment id.
const ATT: &str = "00000000000000000000000000000000";

/// The routes a request through the artifacts origin is refused.
const BLOCKED: [&str; 8] = [
    "/api/hub/shutdown",
    "/api/hub/stop-all",
    "/api/hub/update/check",
    "/api/hub/update/apply",
    "/api/hub/update/restart",
    "/api/hub/config/complete-setup",
    "/api/hub/cloud/connect",
    "/api/hub/cloud/disconnect",
];

/// `request` as the artifacts listener forwards it.
fn through_the_artifacts_origin(mut request: Request<Body>) -> Request<Body> {
    request.extensions_mut().insert(ArtifactsOrigin);
    request
}

fn request(method: Method, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn every_blocked_route_is_refused_through_the_artifacts_origin() {
    let mut h = Harness::new();
    for uri in BLOCKED {
        // The route is real: it answers a method it doesn't serve with 405,
        // not 404, so the refusal below isn't a missing route in disguise.
        let exists = h.status(request(Method::GET, uri)).await;
        assert_eq!(exists, StatusCode::METHOD_NOT_ALLOWED, "{uri}");

        for method in [Method::POST, Method::GET] {
            let (status, body) = h
                .send_body(through_the_artifacts_origin(request(method.clone(), uri)))
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
            let body: Value = serde_json::from_slice(&body).unwrap();
            let message = body["error"].as_str().unwrap();
            assert!(message.contains("Residuum app"), "{uri}: {message}");
        }
    }
    assert!(h.directory.calls().is_empty(), "no agent was stopped");
    assert!(h.shutdown_rx.try_recv().is_err(), "no shutdown was sent");
}

#[tokio::test]
async fn the_blocked_routes_work_without_the_marker() {
    let mut h = Harness::new();

    let shutdown = h.post_expect("/api/hub/shutdown", StatusCode::OK).await;
    assert_eq!(shutdown, json!({ "shutting_down": true }));
    assert!(h.shutdown_rx.try_recv().is_ok());

    h.post_expect("/api/hub/stop-all", StatusCode::OK).await;
    assert_eq!(h.directory.calls(), ["stop scout"]);

    let restart = h
        .post_expect("/api/hub/update/restart", StatusCode::OK)
        .await;
    assert_eq!(restart, json!({ "restarting": true }));

    // With no check made, there is no version to install.
    h.post_expect("/api/hub/update/apply", StatusCode::BAD_REQUEST)
        .await;

    // Onboarding's own refusal, not the block list's.
    let setup = h
        .expect(
            Method::POST,
            "/api/hub/config/complete-setup",
            Some(json!({
                "hub_config": "timezone = \"UTC\"\n",
                "agent_name": "Team",
                "config": "",
                "providers": "",
            })),
            StatusCode::BAD_REQUEST,
        )
        .await;
    assert_eq!(setup["valid"], false);

    let sign_in = h
        .expect(
            Method::POST,
            "/api/hub/cloud/connect",
            Some(json!({})),
            StatusCode::OK,
        )
        .await;
    assert!(sign_in["url"].as_str().unwrap().contains("state="));

    h.post_expect("/api/hub/cloud/disconnect", StatusCode::OK)
        .await;

    // `POST /api/hub/update/check` is left out: unmarked, it asks GitHub for
    // the latest release, which a test must not do. Its route exists (the
    // 405 above) and the block list's unit test covers its path.
}

#[tokio::test]
async fn a_page_on_the_artifacts_origin_cannot_start_a_cloud_sign_in() {
    let mut h = Harness::new();
    let connect = Request::builder()
        .method(Method::POST)
        .uri("/api/hub/cloud/connect")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let (status, body) = h.send_body(through_the_artifacts_origin(connect)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert!(body.get("url").is_none(), "{body}");

    // No state was handed out, so no callback can be completed with one.
    let (_, headers, _) = h
        .send(request(
            Method::GET,
            "/cloud/callback?token=rst_from_a_page&state=AAAAAAAAAAAAAAAAAAAAAA",
        ))
        .await;
    assert_eq!(
        headers["location"],
        "/home?settings=_all/cloud&cloud=not-started-here"
    );
    assert!(h.reload_rx.try_recv().is_err());
}

#[tokio::test]
async fn a_header_imitating_the_marker_changes_nothing() {
    let h = Harness::new();
    let forged = Request::builder()
        .method(Method::POST)
        .uri("/api/hub/stop-all")
        .header("x-residuum-artifacts-origin", "1")
        .header("x-residuum-artifact", "chart")
        .header("origin", "http://localhost:7702")
        .header("host", "localhost:7702")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        h.status(forged).await,
        StatusCode::OK,
        "a client can't mark its own request, so the gateway serves it as it always has"
    );
    assert_eq!(h.directory.calls(), ["stop scout"]);
}

#[tokio::test]
async fn everything_else_is_allowed_through_the_artifacts_origin() {
    let h = Harness::new();
    let allowed = [
        (Method::GET, "/api/hub/agents"),
        (Method::GET, "/api/hub/status"),
        (Method::GET, "/api/hub/update/status"),
        (Method::GET, "/api/agents/scout/status"),
        (Method::GET, "/api/team/workspace/files"),
        (Method::POST, "/api/hub/agents/scout/stop"),
        (Method::POST, "/api/hub/agents/quiet/start"),
        (Method::DELETE, "/api/hub/agents/quiet"),
    ];
    for (method, uri) in allowed {
        let status = h
            .status(through_the_artifacts_origin(request(method.clone(), uri)))
            .await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}");
    }
}

#[tokio::test]
async fn room_routes_are_refused_through_the_artifacts_origin() {
    let h = Harness::new();
    super::rooms::scout_with(&h, Ok("Here.".to_owned()), None);
    let created = h
        .expect(
            Method::POST,
            "/api/hub/rooms",
            Some(json!({ "name": "Private", "seat_ids": ["agent:scout"] })),
            StatusCode::CREATED,
        )
        .await;
    let room_id = created["room"]["id"].as_str().unwrap().to_owned();
    let room = format!("/api/hub/rooms/{room_id}");
    let routes = [
        (Method::GET, "/api/hub/rooms".to_owned(), StatusCode::OK),
        (
            Method::GET,
            "/api/hub/rooms/candidates".to_owned(),
            StatusCode::OK,
        ),
        (Method::GET, room.clone(), StatusCode::OK),
        (
            Method::GET,
            format!("{room}/attachments/{ATT}"),
            StatusCode::NOT_FOUND,
        ),
    ];

    // The routes are real: without the marker they answer as themselves.
    for (method, uri, want) in &routes {
        let status = h.status(request(method.clone(), uri)).await;
        assert_eq!(status, *want, "{method} {uri}");
    }

    // With the marker every room route, at and below the prefix, is refused.
    let mut refused: Vec<(Method, String)> = routes
        .iter()
        .map(|(m, u, _)| (m.clone(), u.clone()))
        .collect();
    refused.extend([
        (Method::POST, "/api/hub/rooms".to_owned()),
        (Method::PATCH, room.clone()),
        (Method::DELETE, room.clone()),
        (Method::POST, format!("{room}/attachments/{ATT}")),
    ]);
    for suffix in ["read", "messages", "continue", "stop", "archive", "reopen"] {
        refused.push((Method::POST, format!("{room}/{suffix}")));
    }
    for (method, uri) in refused {
        let payload = if method == Method::POST || method == Method::PATCH {
            Body::from("{}")
        } else {
            Body::empty()
        };
        let req = Request::builder()
            .method(method.clone())
            .uri(&uri)
            .header("content-type", "application/json")
            .body(payload)
            .unwrap();
        let (status, body) = h.send_body(through_the_artifacts_origin(req)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert!(parsed["error"].is_string(), "{method} {uri}: {parsed}");
    }
    // Nothing was changed by a refused request.
    assert_eq!(
        h.get_expect("/api/hub/rooms", StatusCode::OK).await["rooms"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

/// An agent whose workspace holds a session transcript and an episode,
/// with its state for the real workspace file API.
struct WorkspaceWithTranscript {
    _h: Harness,
    state: crate::web::ConfigApiState,
    sessions_dir: std::path::PathBuf,
}

impl WorkspaceWithTranscript {
    fn new() -> Self {
        let h = Harness::new();
        let sessions_dir = h.root.path().join("scout").join("memory").join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join("run-x.json"),
            b"[\"a meeting room turn\"]",
        )
        .unwrap();
        let episodes = h.root.path().join("scout").join("memory").join("episodes");
        std::fs::create_dir_all(&episodes).unwrap();
        std::fs::write(episodes.join("e.json"), b"[]").unwrap();
        let state = h.directory.config_state("scout", true);
        Self {
            _h: h,
            state,
            sessions_dir,
        }
    }

    /// `body` as the request's JSON, or none.
    fn json(body: Option<Value>) -> Body {
        Body::from(
            body.map(|b| serde_json::to_vec(&b).unwrap())
                .unwrap_or_default(),
        )
    }

    /// A workbench page's request to the agent's workspace file API.
    async fn page(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Self::json(body))
            .unwrap();
        request.extensions_mut().insert(ArtifactsOrigin);
        send_to_agent_api(self.state.clone(), request).await
    }

    /// The same from the Residuum app.
    async fn owner(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Self::json(body))
            .unwrap();
        send_to_agent_api(self.state.clone(), request).await
    }
}

/// `request` through the real agent API router (its workspace file
/// routes) behind the real middleware.
async fn send_to_agent_api(
    state: crate::web::ConfigApiState,
    request: Request<Body>,
) -> (StatusCode, Value) {
    use tower::ServiceExt;
    let app: Router = crate::web::agent_repair_api_router(state).layer(axum::middleware::from_fn(
        crate::http::artifacts_origin::refuse_blocked_artifact_calls,
    ));
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn the_marker_survives_dispatch_into_an_agent_router() {
    let h = Harness::new();
    for (marked, uri_marked) in [(true, true), (false, false)] {
        let mut req = request(Method::GET, "/api/agents/scout/artifacts-origin-probe");
        if marked {
            req = through_the_artifacts_origin(req);
        }
        let (status, body) = h.send_body(req).await;
        assert_eq!(status, StatusCode::OK);
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["marked"], uri_marked, "{body}");
    }
    // A client can't add it to an agent route by header either.
    let (status, body) = h
        .send_body(request(
            Method::GET,
            "/api/agents/scout/artifacts-origin-probe",
        ))
        .await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        (status, body["marked"].clone()),
        (StatusCode::OK, json!(false))
    );
}

#[tokio::test]
async fn a_workbench_page_cannot_read_session_transcripts() {
    let fx = WorkspaceWithTranscript::new();
    // Every kind of read is refused; a look-alike spelling doesn't get past it.
    for uri in [
        "/api/workspace/file?path=memory/sessions/run-x.json",
        "/api/workspace/raw?path=memory/sessions/run-x.json",
        "/api/workspace/file?path=./memory/sessions/run-x.json",
        "/api/workspace/file?path=memory//sessions/run-x.json",
        "/api/workspace/file?path=memory/other/../sessions/run-x.json",
    ] {
        let (status, _) = fx.page(Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    // The batch read answers, with the transcript among its refused files.
    let batch = fx
        .page(
            Method::POST,
            "/api/workspace/read",
            Some(json!({ "paths": ["memory/sessions/run-x.json", "memory/episodes/e.json"] })),
        )
        .await;
    assert_eq!(
        batch.0,
        StatusCode::OK,
        "the batch itself answers: {}",
        batch.1
    );
    let refused = batch.1.to_string();
    assert!(refused.contains("blocked"), "{refused}");
    assert!(
        !refused.contains("a meeting room turn"),
        "no transcript content reaches the page: {refused}"
    );

    // The Residuum app reads it, and a page reads everything else.
    let owner = fx
        .owner(
            Method::GET,
            "/api/workspace/file?path=memory/sessions/run-x.json",
            None,
        )
        .await;
    assert_eq!(owner.0, StatusCode::OK, "{}", owner.1);
    assert!(
        owner.1.to_string().contains("a meeting room turn"),
        "{}",
        owner.1
    );
    let page = fx
        .page(
            Method::GET,
            "/api/workspace/file?path=memory/episodes/e.json",
            None,
        )
        .await;
    assert_eq!(
        page.0,
        StatusCode::OK,
        "a workbench page reads everything else: {}",
        page.1
    );
}

#[tokio::test]
async fn a_workbench_pages_listings_and_tree_leave_session_transcripts_out() {
    let fx = WorkspaceWithTranscript::new();
    // The directory itself is refused outright.
    for uri in [
        "/api/workspace/files?path=memory/sessions",
        "/api/workspace/tree?path=memory/sessions",
    ] {
        let refused = fx.page(Method::GET, uri, None).await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN, "{uri}: {}", refused.1);
    }
    // An ancestor lists and walks, with the transcripts left out of it.
    for uri in [
        "/api/workspace/files?path=memory",
        "/api/workspace/files",
        "/api/workspace/tree?path=memory",
        "/api/workspace/tree",
    ] {
        let listed = fx.page(Method::GET, uri, None).await;
        assert_eq!(listed.0, StatusCode::OK, "{uri}: {}", listed.1);
        assert!(
            !listed.1.to_string().contains("run-x.json"),
            "{uri} leaves the transcript out: {}",
            listed.1
        );
    }
    // The tree really did walk: the episode is there.
    let tree = fx
        .page(Method::GET, "/api/workspace/tree?path=memory", None)
        .await;
    assert!(tree.1.to_string().contains("e.json"), "{}", tree.1);
}

#[tokio::test]
async fn a_workbench_page_cannot_touch_session_transcripts() {
    let fx = WorkspaceWithTranscript::new();
    for (method, uri, body) in [
        (
            Method::PUT,
            "/api/workspace/file",
            Some(json!({ "path": "memory/sessions/planted.json", "content": "[]" })),
        ),
        (
            Method::DELETE,
            "/api/workspace/file?path=memory/sessions/run-x.json",
            None,
        ),
        (
            Method::POST,
            "/api/workspace/dir",
            Some(json!({ "path": "memory/sessions/new" })),
        ),
        (
            Method::POST,
            "/api/workspace/move",
            Some(json!({ "from": "memory/sessions/run-x.json", "to": "memory/moved.json" })),
        ),
    ] {
        let (status, reply) = fx.page(method, uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    }
    assert!(
        fx.sessions_dir.join("run-x.json").exists(),
        "the transcript is still there"
    );
    assert!(
        !fx.sessions_dir.join("planted.json").exists(),
        "nothing was planted"
    );
}
