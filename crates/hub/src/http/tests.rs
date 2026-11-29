//! Tests for the hub router, against a fake [`AgentDirectory`].

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::{any, get, post};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_tungstenite::tungstenite::Message as ClientMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tower::ServiceExt;

use super::{HubHttpState, hub_router};
use crate::agent_watch::AgentChangeFeed;
use crate::overview::{OverviewTracker, TeamOverview};
use crate::team_events::TeamEventLog;
use crate::web::{
    AgentFilesState, CheckpointAccess, ConfigApiState, UsageState, WorkspaceScope,
    agent_files_api_router as agent_files_router, agent_repair_api_router,
    agent_usage_api_router as agent_usage_router,
};
use crate::{
    AgentActivity, AgentDirectory, AgentFiles, AgentPatch, DeletedAgent, HubEvent,
    RestoreAgentRequest,
};
use residuum_background::team::{
    A2aVisibility, Actor, AgentState, AgentSummary, CreateAgentRequest, DeleteOutcome,
    LifecycleError, TeamDirectory,
};
use residuum_bus::control::ReloadSignal;
use residuum_bus::session::SessionInfo;
use residuum_bus::workspace_change::{WorkspaceChange, WorkspaceChangeKind};
use residuum_bus::{WorkspaceEvent, topics};
use residuum_checkpoints::CheckpointError;
use residuum_config::WorkspaceLayout;
use residuum_config::paths::TeamPaths;
use residuum_core::testing::wait;
use residuum_inference::{PriceTable, UsageRecorder};
use residuum_net::tunnel::TunnelStatus;
use residuum_workspace::team_files::TeamWriteCoordinator;
use residuum_workspace::watch::WatchHealth;

mod artifacts_origin;
mod context;
mod events;
mod mail;
mod overview;
mod overview_schedule;
mod pairing;
mod push;
mod rooms;
mod session_relay;
mod uploads;
mod usage;

/// The boot id every harness hub reports.
const TEST_BOOT_ID: &str = "boot-under-test";
const TEST_BUILD: residuum_core::build_info::BuildInfo = residuum_core::build_info::BuildInfo {
    version: "9.8.7",
    commit: None,
};

/// How long the harness overview gathers an agent's changes into a frame.
const OVERVIEW_WINDOW: Duration = Duration::from_millis(200);

fn summary(name: &str, state: AgentState) -> AgentSummary {
    AgentSummary {
        name: name.to_string(),
        display_name: name.to_string(),
        state,
        last_error: None,
        autostart: true,
        role: None,
        a2a_visibility: A2aVisibility::Private,
        teams_configured: false,
    }
}

/// An in-memory directory. Running agents serve a small router that echoes
/// what it was asked, plus the real file routes over their temp directory;
/// every agent's repair router and every non-running agent's file router are
/// the real ones over a temp directory.
struct FakeDirectory {
    root: PathBuf,
    agents: Mutex<Vec<AgentSummary>>,
    events: broadcast::Sender<HubEvent>,
    /// Handed out by the next `subscribe`, so a test can start a connection
    /// with events already lost.
    primed: Mutex<Option<broadcast::Receiver<HubEvent>>>,
    calls: Mutex<Vec<String>>,
    deleted: Mutex<Vec<DeletedAgent>>,
    /// How many times the hub asked for a non-running agent's file router.
    file_routers_built: AtomicUsize,
    /// How many times a file route opened an agent's checkpoint repositories.
    checkpoint_opens: Arc<AtomicUsize>,
    /// Makes those opens fail, as unreadable repositories would.
    checkpoints_unopenable: Arc<AtomicBool>,
    /// The hub timezone the directory reports, UTC until a test sets one.
    timezone: Mutex<chrono_tz::Tz>,
    /// What `activity()` reports.
    activity: Mutex<Vec<(String, AgentActivity)>>,
    /// What `stopping()` reports.
    stopping: Mutex<Vec<String>>,
    /// What `live_sessions()` reports, by agent.
    sessions: Mutex<Vec<(String, SessionInfo)>>,
}

impl FakeDirectory {
    fn new(root: &Path, agents: Vec<AgentSummary>) -> Arc<Self> {
        let (events, _rx) = broadcast::channel(8);
        Arc::new(Self {
            root: root.to_path_buf(),
            agents: Mutex::new(agents),
            events,
            primed: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
            file_routers_built: AtomicUsize::new(0),
            checkpoint_opens: Arc::new(AtomicUsize::new(0)),
            checkpoints_unopenable: Arc::new(AtomicBool::new(false)),
            timezone: Mutex::new(chrono_tz::UTC),
            activity: Mutex::new(Vec::new()),
            stopping: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn find(&self, name: &str) -> Result<AgentSummary, LifecycleError> {
        self.agents
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.name == name)
            .cloned()
            .ok_or_else(|| LifecycleError::NotFound(name.to_string()))
    }

    fn set_state(&self, name: &str, state: AgentState) -> Result<AgentSummary, LifecycleError> {
        let mut agents = self.agents.lock().unwrap();
        let agent = agents
            .iter_mut()
            .find(|a| a.name == name)
            .ok_or_else(|| LifecycleError::NotFound(name.to_string()))?;
        agent.state = state;
        Ok(agent.clone())
    }

    /// Make the next `subscribe` return a receiver that has already fallen
    /// behind.
    fn prime_a_lagged_receiver(&self) {
        let rx = self.events.subscribe();
        for i in 0..10 {
            self.events
                .send(HubEvent::AgentActivity {
                    name: "scout".to_string(),
                    activity: AgentActivity {
                        busy: i % 2 == 0,
                        busy_since: None,
                        unread: i,
                        restart_pending: false,
                    },
                })
                .unwrap();
        }
        *self.primed.lock().unwrap() = Some(rx);
    }

    /// A file registry over the agent's saved links, as the hub builds it.
    fn file_registry(&self, name: &str) -> crate::file_server::FileRegistry {
        crate::file_server::FileRegistry::for_agent(
            name,
            &WorkspaceLayout::new(self.root.join(name)),
        )
    }

    fn config_state(&self, name: &str, live: bool) -> ConfigApiState {
        let agent_dir = self.root.join(name);
        let team = TeamWriteCoordinator::new(&TeamPaths::new(self.root.join("team")));
        ConfigApiState {
            hub_dir: self.root.join("hub"),
            config_dir: agent_dir.join("config"),
            agent_name: name.to_string(),
            workspace_dir: agent_dir.clone(),
            memory_dir: Some(WorkspaceLayout::new(&agent_dir).memory_dir()),
            reload_tx: live.then(|| tokio::sync::mpsc::unbounded_channel().0),
            checkpoints: residuum_checkpoints::testing::test_engine(),
            team: Some(team.view_for_user(agent_dir)),
            scope: WorkspaceScope::Agent,
        }
    }
}

async fn echo_socket(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        if let AxumMessage::Text(text) = message
            && socket
                .send(AxumMessage::text(format!("echo:{text}")))
                .await
                .is_err()
        {
            return;
        }
    }
}

fn running_agent_router(name: &str) -> Router {
    let status_agent = name.to_string();
    let hook_agent = name.to_string();
    let session_agent = name.to_string();
    Router::new()
        .route(
            "/api/status",
            get(move || {
                let agent = status_agent.clone();
                async move { axum::Json(json!({ "agent": agent, "route": "running" })) }
            }),
        )
        .route(
            "/api/echo/{id}",
            get(|uri: axum::http::Uri| async move { uri.to_string() }),
        )
        .route(
            "/api/artifacts-origin-probe",
            get(
                |marked: Option<
                    axum::extract::Extension<residuum_net::workbench::ArtifactsOrigin>,
                >| async move { axum::Json(json!({ "marked": marked.is_some() })) },
            ),
        )
        .route(
            "/api/things/{id}/read",
            get(|axum::extract::Path(id): axum::extract::Path<String>| async move { id }),
        )
        .route(
            "/api/sessions",
            post(move |headers: HeaderMap| {
                let agent = session_agent.clone();
                async move {
                    let artifact = headers
                        .get("x-residuum-artifact")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    axum::Json(json!({ "agent": agent, "artifact": artifact }))
                }
            }),
        )
        .route(
            "/webhook/{hook}",
            post(
                move |axum::extract::Path(hook): axum::extract::Path<String>| {
                    let agent = hook_agent.clone();
                    async move { axum::Json(json!({ "agent": agent, "hook": hook })) }
                },
            ),
        )
        .route(
            "/ws",
            any(|ws: WebSocketUpgrade| async move { ws.on_upgrade(echo_socket) }),
        )
}

#[async_trait]
impl TeamDirectory for FakeDirectory {
    fn list(&self) -> Vec<AgentSummary> {
        self.agents.lock().unwrap().clone()
    }

    fn summary(&self, name: &str) -> Result<AgentSummary, LifecycleError> {
        self.find(name)
    }

    fn agent_a2a_router(&self, name: &str) -> Result<Router, LifecycleError> {
        Err(LifecycleError::Failed(format!(
            "{name} has no a2a router in this fake"
        )))
    }

    async fn create(
        &self,
        request: CreateAgentRequest,
        by: Actor,
    ) -> Result<AgentSummary, LifecycleError> {
        self.record(format!("create {} by {}", request.name, by.wire()));
        let display_name = residuum_config::canonicalize_display_name(&request.name)
            .map_err(LifecycleError::InvalidName)?;
        let slug = if residuum_config::validate_agent_name(&display_name).is_ok() {
            display_name.clone()
        } else {
            residuum_config::slug_base(&display_name)
        };
        if self.find(&slug).is_ok() {
            return Err(LifecycleError::AlreadyExists(display_name));
        }
        let mut created = summary(&slug, AgentState::Running);
        created.display_name = display_name;
        if let Some(visibility) = request.a2a_visibility {
            created.a2a_visibility = visibility;
        }
        self.agents.lock().unwrap().push(created.clone());
        Ok(created)
    }

    async fn delete(&self, name: &str, by: Actor) -> Result<DeleteOutcome, LifecycleError> {
        self.record(format!("delete {name} by {}", by.wire()));
        self.find(name)?;
        self.agents.lock().unwrap().retain(|a| a.name != name);
        Ok(DeleteOutcome {
            deleted: true,
            checkpoint_id: Some("cp-1".to_string()),
        })
    }
}

#[async_trait]
impl AgentDirectory for FakeDirectory {
    fn agent_router(&self, name: &str) -> Result<Router, LifecycleError> {
        let agent = self.find(name)?;
        if agent.state != AgentState::Running {
            return Err(LifecycleError::NotRunning {
                name: name.to_string(),
                state: agent.state,
            });
        }
        Ok(
            running_agent_router(name).merge(agent_files_router(AgentFilesState::running(
                &self.config_state(name, true),
                self.file_registry(name),
            ))),
        )
    }

    fn agent_repair_router(&self, name: &str) -> Result<Router, LifecycleError> {
        let agent = self.find(name)?;
        Ok(agent_repair_api_router(
            self.config_state(name, agent.state == AgentState::Running),
        ))
    }

    fn agent_file_router(&self, name: &str) -> Result<Router, LifecycleError> {
        self.find(name)?;
        self.file_routers_built.fetch_add(1, Ordering::SeqCst);
        let opens = Arc::clone(&self.checkpoint_opens);
        let unopenable = Arc::clone(&self.checkpoints_unopenable);
        let config = self.config_state(name, false);
        let usage = UsageState {
            recorder: UsageRecorder::new(&WorkspaceLayout::new(self.root.join(name))),
            prices: Arc::new(PriceTable::new(&std::collections::BTreeMap::new())),
        };
        Ok(agent_files_router(AgentFilesState {
            checkpoints: CheckpointAccess::lazy(move || {
                opens.fetch_add(1, Ordering::SeqCst);
                if unopenable.load(Ordering::SeqCst) {
                    Err(CheckpointError::Git(
                        "the repository is corrupt".to_string(),
                    ))
                } else {
                    Ok(residuum_checkpoints::testing::test_engine())
                }
            }),
            ..AgentFilesState::running(&config, self.file_registry(name))
        })
        .merge(agent_usage_router(usage)))
    }

    fn agent_files(&self, name: &str) -> Result<AgentFiles, LifecycleError> {
        self.find(name)?;
        Ok(AgentFiles {
            dir: self.root.join(name),
            timezone: *self.timezone.lock().unwrap(),
        })
    }

    fn activity(&self) -> Vec<(String, AgentActivity)> {
        self.activity.lock().unwrap().clone()
    }

    fn live_sessions(&self, name: &str) -> Vec<SessionInfo> {
        self.sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(agent, _)| agent == name)
            .map(|(_, info)| info.clone())
            .collect()
    }

    fn stopping(&self) -> Vec<String> {
        self.stopping.lock().unwrap().clone()
    }

    async fn list_deleted(&self) -> Result<Vec<DeletedAgent>, LifecycleError> {
        Ok(self.deleted.lock().unwrap().clone())
    }

    async fn restore(
        &self,
        request: RestoreAgentRequest,
        by: Actor,
    ) -> Result<AgentSummary, LifecycleError> {
        self.record(format!(
            "restore {} from {:?} by {}",
            request.name,
            request.checkpoint_id,
            by.wire()
        ));
        if self.find(&request.name).is_ok() {
            return Err(LifecycleError::AlreadyExists(request.name));
        }
        let mut deleted = self.deleted.lock().unwrap();
        let Some(position) = deleted.iter().position(|d| d.name == request.name) else {
            return Err(LifecycleError::NoDeletedAgent(request.name));
        };
        deleted.remove(position);
        let restored = summary(&request.name, AgentState::Running);
        self.agents.lock().unwrap().push(restored.clone());
        Ok(restored)
    }

    async fn start(&self, name: &str) -> Result<AgentSummary, LifecycleError> {
        self.record(format!("start {name}"));
        self.set_state(name, AgentState::Running)
    }

    async fn stop(&self, name: &str) -> Result<AgentSummary, LifecycleError> {
        self.record(format!("stop {name}"));
        self.set_state(name, AgentState::Stopped)
    }

    async fn restart(&self, name: &str) -> Result<AgentSummary, LifecycleError> {
        self.record(format!("restart {name}"));
        self.set_state(name, AgentState::Running)
    }

    async fn patch(&self, name: &str, patch: AgentPatch) -> Result<AgentSummary, LifecycleError> {
        self.record(format!("patch {name}"));
        let mut agents = self.agents.lock().unwrap();
        let agent = agents
            .iter_mut()
            .find(|a| a.name == name)
            .ok_or_else(|| LifecycleError::NotFound(name.to_string()))?;
        if let Some(autostart) = patch.autostart {
            agent.autostart = autostart;
        }
        if let Some(visibility) = patch.a2a_visibility {
            agent.a2a_visibility = visibility;
        }
        Ok(agent.clone())
    }

    fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.primed
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| self.events.subscribe())
    }
}

/// The harness's Meeting Rooms: no decision model, so a test that registers
/// a participant decides who speaks through `@mentions`. Minutes go to the
/// same team directory the router serves, and inbox items to each agent's
/// workspace under `root`. Remote (A2A) seats come from the returned client
/// hub, wired the way the real hub wires it but with no background refresher
/// spawned, so an idle test never touches the network.
fn test_rooms(
    hub_dir: &Path,
    root: &Path,
    system_one: &Arc<residuum_inference::system_one::SystemOneService>,
) -> (
    Arc<residuum_rooms::RoomService>,
    Arc<residuum_a2a::A2aClientHub>,
) {
    let rooms_a2a = residuum_a2a::A2aClientHub::new_shared();
    let rooms_root = hub_dir.join("rooms");
    let room_store = residuum_rooms::RoomStore::open_empty_sync(rooms_root.clone()).unwrap();
    let rooms = residuum_rooms::RoomService::new_empty_sync(
        room_store,
        Arc::clone(system_one),
        TeamWriteCoordinator::new(&TeamPaths::new(root.join("team"))),
        Arc::new(test_mailboxes(root)),
    )
    .with_remote_driver(Arc::new(residuum_rooms::A2aRoomDriver::new(
        Arc::clone(&rooms_a2a),
        rooms_root,
    )));
    (rooms, rooms_a2a)
}

/// A hub router over a fake directory and temp directories, with the
/// receiving ends of the channels the hub signals on.
struct Harness {
    app: Router,
    directory: Arc<FakeDirectory>,
    push: Arc<crate::push::PushService>,
    pairing: residuum_net::pairing::DevicePairing,
    root: tempfile::TempDir,
    /// The upload store the hub serves, for a test to resolve what it staged.
    uploads: crate::uploads::UploadStore,
    /// Meeting rooms coordinator used by `/api/hub/rooms/*` and `/api/hub/ws`.
    rooms: Arc<residuum_rooms::RoomService>,
    /// The rooms' remote-seat registry: sibling and external A2A agents a
    /// test registers directly, as the hub does at startup and on reload.
    rooms_a2a: Arc<residuum_a2a::A2aClientHub>,
    reload_rx: mpsc::UnboundedReceiver<ReloadSignal>,
    shutdown_rx: mpsc::Receiver<()>,
    team_bus: residuum_bus::BusHandle,
    /// The log the hub serves; a test records into it the way the recorder does.
    team_events: Arc<TeamEventLog>,
    /// The overview the hub serves, gathering an agent's changes for
    /// `OVERVIEW_WINDOW`.
    overview: Arc<TeamOverview>,
    /// Where the agents' changes are published, for a tracker to read.
    changes: Arc<AgentChangeFeed>,
    _tunnel_tx: watch::Sender<TunnelStatus>,
    health_tx: watch::Sender<WatchHealth>,
    _restart_rx: mpsc::Receiver<()>,
}

/// One mailbox per agent the harness hosts, each in its own workspace under
/// `root`, for inbox items written to those agents.
fn test_mailboxes(root: &Path) -> residuum_workspace::testing::StaticMailboxDirectory {
    residuum_workspace::testing::StaticMailboxDirectory::new(["scout", "quiet"].map(|agent| {
        residuum_workspace::inbox::mail::Mailbox {
            agent: agent.to_owned(),
            dir: root.join(agent),
            timezone: chrono_tz::UTC,
        }
    }))
}

impl Harness {
    fn new() -> Self {
        Self::over_team_bus(residuum_bus::spawn_broker())
    }

    /// A harness whose hub reads the team change feed from `team_bus`.
    fn over_team_bus(team_bus: residuum_bus::BusHandle) -> Self {
        let root = tempfile::tempdir().unwrap();
        let hub_dir = root.path().join("hub");
        std::fs::create_dir_all(&hub_dir).unwrap();
        std::fs::write(hub_dir.join("config.toml"), "timezone = \"UTC\"\n").unwrap();
        std::fs::create_dir_all(root.path().join("team")).unwrap();
        let directory = FakeDirectory::new(
            root.path(),
            vec![
                summary("scout", AgentState::Running),
                summary("quiet", AgentState::Stopped),
            ],
        );

        let (reload_tx, reload_rx) = mpsc::unbounded_channel();
        let (restart_tx, restart_rx) = mpsc::channel(1);
        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        let (tunnel_tx, tunnel_rx) = watch::channel(TunnelStatus::Disconnected);
        let (health_tx, health_rx) = watch::channel(WatchHealth::Native);
        let changes = AgentChangeFeed::new();
        let team_events = TeamEventLog::new(TEST_BOOT_ID);
        let (_layer, span_buffer) = residuum_core::util::telemetry::SpanBufferLayer::new(
            &residuum_core::util::telemetry::SpanBufferConfig::default(),
        );
        let shared: Arc<dyn AgentDirectory> = Arc::<FakeDirectory>::clone(&directory);
        let overview =
            TeamOverview::with_window(TEST_BOOT_ID, Arc::clone(&shared), OVERVIEW_WINDOW);
        let push = crate::push::PushService::new(&hub_dir, None);
        let pairing = residuum_net::pairing::DevicePairing::open(&hub_dir);
        let uploads = crate::uploads::UploadStore::open(&hub_dir).unwrap();
        let system_one = residuum_inference::system_one::SystemOneService::new(None);
        let (rooms, rooms_a2a) = test_rooms(&hub_dir, root.path(), &system_one);
        let hub = HubHttpState {
            assets: crate::testing::fixture_assets,
            hub_dir: hub_dir.clone(),
            reload_tx,
            setup_done: None,
            secret_lock: Arc::new(tokio::sync::Mutex::new(())),
            checkpoints: residuum_checkpoints::testing::test_engine(),
            tunnel_status_rx: tunnel_rx,
            build: TEST_BUILD,
            update_status: crate::update::shared_update_status(TEST_BUILD.version),
            restart_tx,
            shutdown_tx,
            tracing_service: Arc::new(residuum_tracing_service::TracingService::new(
                residuum_config::TracingConfig::default(),
                span_buffer,
            )),
            client_context: Arc::new(residuum_tracing_service::ClientContext {
                version: "test".to_string(),
                commit: None,
                os: "test-os".to_string(),
                arch: "test-arch".to_string(),
                model_provider: None,
                model_name: None,
                active_subagents: Vec::new(),
                config_flags: std::collections::BTreeMap::new(),
                agent: None,
            }),
            active_subagents: Arc::new(Vec::new),
            workbench_serving: residuum_net::workbench::WorkbenchServing::Unavailable {
                reason: "not started in tests".to_string(),
            },
            team: TeamWriteCoordinator::new(&TeamPaths::new(root.path().join("team"))),
            team_bus: team_bus.clone(),
            team_watch_health: health_rx,
            started_at: std::time::Instant::now(),
            push: Arc::clone(&push),
            team_events: Arc::clone(&team_events),
            overview: Arc::clone(&overview),
            agent_changes: Arc::clone(&changes),
            system_one: Arc::clone(&system_one),
            pairing: pairing.clone(),
            remote_access: residuum_net::remote_access::slot::RemoteAccessSlot::new(root.path()),
            uploads: uploads.clone(),
            rooms: Arc::clone(&rooms),
        };
        let app = hub_router(shared, hub);
        Self {
            app,
            directory,
            push,
            pairing,
            root,
            uploads,
            rooms,
            rooms_a2a,
            reload_rx,
            shutdown_rx,
            team_bus,
            team_events,
            overview,
            changes,
            _tunnel_tx: tunnel_tx,
            health_tx,
            _restart_rx: restart_rx,
        }
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, body.to_vec())
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let (status, _headers, bytes) = self.send(builder.body(body).unwrap()).await;
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, value)
    }

    /// The status of the response to `request`.
    async fn status(&self, request: Request<Body>) -> StatusCode {
        self.send(request).await.0
    }

    /// The status and body of the response to `request`.
    async fn send_body(&self, request: Request<Body>) -> (StatusCode, Vec<u8>) {
        let (status, _headers, body) = self.send(request).await;
        (status, body)
    }

    /// Make a request, assert its status, and return the JSON body (or the
    /// text of a body that isn't JSON).
    async fn expect(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
        want: StatusCode,
    ) -> Value {
        let (status, reply) = self.call(method.clone(), uri, body).await;
        assert_eq!(status, want, "{method} {uri}: {reply}");
        reply
    }

    async fn get_expect(&self, uri: &str, want: StatusCode) -> Value {
        self.expect(Method::GET, uri, None, want).await
    }

    async fn post_expect(&self, uri: &str, want: StatusCode) -> Value {
        self.expect(Method::POST, uri, None, want).await
    }

    /// Send a request with a text body, assert that it answered `200`, and
    /// return the headers and body bytes.
    async fn request_ok(&self, method: Method, uri: &str, body: &str) -> (HeaderMap, Vec<u8>) {
        let (status, headers, bytes) = self
            .send(
                Request::builder()
                    .method(method.clone())
                    .uri(uri)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{method} {uri}: {}",
            String::from_utf8_lossy(&bytes)
        );
        (headers, bytes)
    }

    /// The directory of agent `name` on disk.
    fn agent_dir(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// Add a failed agent `broken` beside the running `scout` and the
    /// stopped `quiet`.
    fn add_failed_agent(&self) {
        self.directory
            .agents
            .lock()
            .unwrap()
            .push(summary("broken", AgentState::Failed));
    }

    /// Start keeping the overview current from the directory's events and the
    /// harness's feed of agent changes. It stops when the result is dropped.
    fn track_overview(&self) -> OverviewTracker {
        OverviewTracker::spawn(
            Arc::clone(&self.overview),
            self.directory.subscribe(),
            self.changes.subscribe(),
        )
    }

    /// Serve the app on a local port, for the WebSocket tests.
    async fn serve(&self) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = self.app.clone();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        addr
    }

    /// Serve the app the way a workbench page reaches it: with the artifacts
    /// listener's marker on every request, for the WebSocket tests.
    async fn serve_as_workbench_page(&self) -> SocketAddr {
        let app = self.app.clone().layer(axum::middleware::from_fn(
            |mut req: Request<Body>, next: axum::middleware::Next| async move {
                req.extensions_mut()
                    .insert(residuum_net::workbench::ArtifactsOrigin);
                next.run(req).await
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        addr
    }
}

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(addr: SocketAddr, path: &str) -> ClientSocket {
    let (socket, _response) = tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
        .await
        .unwrap();
    socket
}

/// Open the hub socket and read its `hub_boot` and `system_one_status`
/// frames, which come first.
async fn connect_hub(addr: SocketAddr) -> ClientSocket {
    let mut socket = connect(addr, "/api/hub/ws").await;
    let boot = next_frame(&mut socket).await;
    assert_eq!(boot["type"], "hub_boot");
    let system_one = next_frame(&mut socket).await;
    assert_eq!(system_one["type"], "system_one_status");
    socket
}

async fn next_frame(socket: &mut ClientSocket) -> Value {
    let message = wait::guarded("a frame on the socket", socket.next())
        .await
        .expect("socket closed")
        .expect("socket error");
    match message {
        ClientMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other @ (ClientMessage::Binary(_)
        | ClientMessage::Ping(_)
        | ClientMessage::Pong(_)
        | ClientMessage::Close(_)
        | ClientMessage::Frame(_)) => panic!("expected a text frame, got {other:?}"),
    }
}

async fn send_client(socket: &mut ClientSocket, frame: &Value) {
    socket
        .send(ClientMessage::text(frame.to_string()))
        .await
        .unwrap();
}

// ---- lifecycle API -------------------------------------------------------

fn agent_names(list: &Value) -> Vec<&str> {
    list["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn agent_list_is_sorted_by_name() {
    let h = Harness::new();
    let list = h.get_expect("/api/hub/agents", StatusCode::OK).await;
    assert_eq!(agent_names(&list), ["quiet", "scout"]);
    assert_eq!(list["agents"][0]["state"], "stopped");
    assert_eq!(list["agents"][0]["last_error"], Value::Null);
}

#[tokio::test]
async fn agent_list_carries_every_agents_activity_and_the_stopping_set() {
    let h = Harness::new();
    let since = Utc::now();
    *h.directory.activity.lock().unwrap() = vec![
        (
            "scout".to_string(),
            AgentActivity {
                busy: true,
                busy_since: Some(since),
                unread: 1,
                restart_pending: false,
            },
        ),
        ("quiet".to_string(), AgentActivity::default()),
    ];
    *h.directory.stopping.lock().unwrap() = vec!["scout".to_string()];

    let list = h.get_expect("/api/hub/agents", StatusCode::OK).await;

    assert_eq!(agent_names(&list), ["quiet", "scout"]);
    assert_eq!(
        list["activity"],
        json!({
            "quiet": { "busy": false, "busy_since": null, "unread": 0 },
            "scout": { "busy": true, "busy_since": since, "unread": 1 },
        })
    );
    assert_eq!(list["stopping"], json!(["scout"]));
}

#[tokio::test]
async fn an_empty_hub_lists_no_agents() {
    let h = Harness::new();
    h.directory.agents.lock().unwrap().clear();
    let list = h.get_expect("/api/hub/agents", StatusCode::OK).await;
    assert_eq!(
        list,
        json!({ "agents": [], "activity": {}, "stopping": [] })
    );
}

#[tokio::test]
async fn create_answers_201_with_the_summary_and_attributes_the_user() {
    let h = Harness::new();
    let created = h
        .expect(
            Method::POST,
            "/api/hub/agents",
            Some(json!({ "name": "nova", "models_from": "scout", "a2a_visibility": "public" })),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(created["name"], "nova");
    assert_eq!(created["a2a_visibility"], "public");
    assert_eq!(h.directory.calls(), ["create nova by user"]);
}

#[tokio::test]
async fn create_answers_400_for_an_invalid_name_and_409_for_an_existing_one() {
    let h = Harness::new();
    let invalid = h
        .expect(
            Method::POST,
            "/api/hub/agents",
            Some(json!({ "name": "Not Valid!" })),
            StatusCode::BAD_REQUEST,
        )
        .await;
    assert!(invalid["error"].as_str().unwrap().contains("Not Valid"));

    let duplicate = h
        .expect(
            Method::POST,
            "/api/hub/agents",
            Some(json!({ "name": "scout" })),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(duplicate["error"], "an agent named 'scout' already exists");
}

#[tokio::test]
async fn create_answers_400_for_a_body_it_cannot_read() {
    let h = Harness::new();
    let (status, bytes) = h
        .send_body(
            Request::builder()
                .method(Method::POST)
                .uri("/api/hub/agents")
                .header("content-type", "application/json")
                .body(Body::from("{ not json"))
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let refusal: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(refusal["error"].as_str().unwrap().contains("request body"));
    let actual = &h.directory.calls();
    assert!(actual.is_empty(), "expected {actual:?} to be empty");
}

#[tokio::test]
async fn delete_reports_the_checkpoint_and_404s_for_an_unknown_agent() {
    let h = Harness::new();
    let deleted = h
        .expect(
            Method::DELETE,
            "/api/hub/agents/quiet",
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(deleted, json!({ "deleted": true, "checkpoint_id": "cp-1" }));

    let missing = h
        .expect(
            Method::DELETE,
            "/api/hub/agents/ghost",
            None,
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(missing, json!({ "error": "no agent named 'ghost'" }));
}

#[tokio::test]
async fn the_deleted_list_names_each_agent_with_its_deletion_time_and_checkpoint() {
    let h = Harness::new();
    let empty = h
        .get_expect("/api/hub/agents/deleted", StatusCode::OK)
        .await;
    assert_eq!(empty, json!({ "agents": [] }));

    h.directory.deleted.lock().unwrap().push(DeletedAgent {
        name: "nova".to_string(),
        display_name: "nova".to_string(),
        deleted_at: "2026-09-01T12:00:00Z".parse().unwrap(),
        checkpoint_id: "cp-9".to_string(),
    });
    let listed = h
        .get_expect("/api/hub/agents/deleted", StatusCode::OK)
        .await;
    assert_eq!(
        listed,
        json!({ "agents": [{
            "name": "nova",
            "display_name": "nova",
            "deleted_at": "2026-09-01T12:00:00Z",
            "checkpoint_id": "cp-9",
        }] })
    );
}

#[tokio::test]
async fn restore_answers_201_with_the_summary_and_attributes_the_user() {
    let h = Harness::new();
    h.directory.deleted.lock().unwrap().push(DeletedAgent {
        name: "nova".to_string(),
        display_name: "nova".to_string(),
        deleted_at: "2026-09-01T12:00:00Z".parse().unwrap(),
        checkpoint_id: "cp-9".to_string(),
    });

    let restored = h
        .expect(
            Method::POST,
            "/api/hub/agents/restore",
            Some(json!({ "name": "nova", "checkpoint_id": "cp-9" })),
            StatusCode::CREATED,
        )
        .await;

    assert_eq!(restored["name"], "nova");
    assert_eq!(restored["state"], "running");
    assert_eq!(
        h.directory.calls(),
        ["restore nova from Some(\"cp-9\") by user"]
    );
    let listed = h
        .get_expect("/api/hub/agents/deleted", StatusCode::OK)
        .await;
    assert_eq!(listed, json!({ "agents": [] }));
}

#[tokio::test]
async fn restore_answers_404_without_history_409_for_a_taken_name_and_400_for_a_bad_body() {
    let h = Harness::new();
    let unknown = h
        .expect(
            Method::POST,
            "/api/hub/agents/restore",
            Some(json!({ "name": "ghost" })),
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(
        unknown,
        json!({ "error": "there is no deleted agent named 'ghost' to restore" })
    );

    let taken = h
        .expect(
            Method::POST,
            "/api/hub/agents/restore",
            Some(json!({ "name": "scout" })),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(taken["error"], "an agent named 'scout' already exists");

    let malformed = h
        .expect(
            Method::POST,
            "/api/hub/agents/restore",
            Some(json!({ "checkpoint_id": "cp-9" })),
            StatusCode::BAD_REQUEST,
        )
        .await;
    assert!(
        malformed["error"]
            .as_str()
            .unwrap()
            .contains("request body")
    );
}

#[tokio::test]
async fn start_stop_and_restart_answer_the_new_summary() {
    let h = Harness::new();
    let started = h
        .post_expect("/api/hub/agents/quiet/start", StatusCode::OK)
        .await;
    assert_eq!(started["state"], "running");
    let stopped = h
        .post_expect("/api/hub/agents/quiet/stop", StatusCode::OK)
        .await;
    assert_eq!(stopped["state"], "stopped");
    let restarted = h
        .post_expect("/api/hub/agents/quiet/restart", StatusCode::OK)
        .await;
    assert_eq!(restarted["state"], "running");
    assert_eq!(
        h.directory.calls(),
        ["start quiet", "stop quiet", "restart quiet"]
    );

    for action in ["start", "stop", "restart"] {
        let missing = h
            .post_expect(
                &format!("/api/hub/agents/ghost/{action}"),
                StatusCode::NOT_FOUND,
            )
            .await;
        assert_eq!(missing["error"], "no agent named 'ghost'", "{action}");
    }
}

#[tokio::test]
async fn patch_changes_autostart_and_visibility() {
    let h = Harness::new();
    let patched = h
        .expect(
            Method::PATCH,
            "/api/hub/agents/scout",
            Some(json!({ "autostart": false, "a2a_visibility": "public" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(patched["autostart"], false);
    assert_eq!(patched["a2a_visibility"], "public");

    h.expect(
        Method::PATCH,
        "/api/hub/agents/ghost",
        Some(json!({ "autostart": true })),
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
async fn patch_needs_a_field_and_a_known_value() {
    let h = Harness::new();
    let empty = h
        .expect(
            Method::PATCH,
            "/api/hub/agents/scout",
            Some(json!({})),
            StatusCode::BAD_REQUEST,
        )
        .await;
    assert!(empty["error"].as_str().unwrap().contains("at least one"));

    h.expect(
        Method::PATCH,
        "/api/hub/agents/scout",
        Some(json!({ "a2a_visibility": "secret" })),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let actual_2 = &h.directory.calls();
    assert!(actual_2.is_empty(), "expected {actual_2:?} to be empty");
}

#[tokio::test]
async fn status_reports_version_uptime_tunnel_and_counts() {
    let h = Harness::new();
    h.directory
        .agents
        .lock()
        .unwrap()
        .push(summary("broken", AgentState::Failed));
    let hub_status = h.get_expect("/api/hub/status", StatusCode::OK).await;
    assert_eq!(hub_status["version"], TEST_BUILD.version);
    assert!(hub_status["uptime_secs"].is_u64());
    assert_eq!(hub_status["tunnel"]["status"], "disconnected");
    assert_eq!(hub_status["tunnel"]["enabled"], false);
    assert_eq!(hub_status["agents"]["running"], 1);
    assert_eq!(hub_status["agents"]["stopped"], 1);
    assert_eq!(hub_status["agents"]["failed"], 1);
    assert_eq!(hub_status["agents"]["starting"], 0);
}

// ---- agent dispatch ------------------------------------------------------

#[tokio::test]
async fn agent_requests_reach_the_agents_router_without_the_hub_prefix() {
    let h = Harness::new();
    let agent_status = h
        .get_expect("/api/agents/scout/status", StatusCode::OK)
        .await;
    assert_eq!(
        agent_status,
        json!({ "agent": "scout", "route": "running" })
    );

    // The path moves under `/api` in the agent's table and the query survives.
    let echoed_uri = h
        .get_expect("/api/agents/scout/echo/abc?x=1&y=two", StatusCode::OK)
        .await;
    assert_eq!(echoed_uri, json!("/api/echo/abc?x=1&y=two"));
}

#[tokio::test]
async fn an_agents_own_path_parameters_still_extract_behind_dispatch() {
    let h = Harness::new();
    let id = h
        .get_expect("/api/agents/scout/things/xyz/read", StatusCode::OK)
        .await;
    assert_eq!(id, json!("xyz"));
}

#[tokio::test]
async fn unknown_and_stopped_agents_get_the_contract_errors() {
    let h = Harness::new();
    let unknown = h
        .get_expect("/api/agents/ghost/status", StatusCode::NOT_FOUND)
        .await;
    assert_eq!(unknown, json!({ "error": "no agent named 'ghost'" }));

    let stopped = h
        .get_expect("/api/agents/quiet/status", StatusCode::CONFLICT)
        .await;
    assert_eq!(
        stopped,
        json!({ "error": "quiet is stopped", "state": "stopped" })
    );

    h.directory
        .agents
        .lock()
        .unwrap()
        .push(summary("broken", AgentState::Failed));
    let failed = h
        .get_expect("/api/agents/broken/sessions", StatusCode::CONFLICT)
        .await;
    assert_eq!(failed["state"], "failed");
}

#[tokio::test]
async fn repair_routes_use_the_repair_router_so_a_stopped_agent_can_be_fixed() {
    let h = Harness::new();
    let config_dir = h.root.path().join("quiet/config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("config.toml"), "# quiet's config\n").unwrap();

    let (read_status, read_bytes) = h
        .send_body(
            Request::get("/api/agents/quiet/config/raw")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(read_status, StatusCode::OK);
    assert_eq!(String::from_utf8(read_bytes).unwrap(), "# quiet's config\n");

    // A repair write lands on disk for the stopped agent too.
    let write_status = h
        .status(
            Request::put("/api/agents/quiet/config/raw")
                .body(Body::from("# fixed\n"))
                .unwrap(),
        )
        .await;
    assert_eq!(write_status, StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(config_dir.join("config.toml")).unwrap(),
        "# fixed\n"
    );

    // Workspace files and checkpoints are repair routes as well.
    h.get_expect("/api/agents/quiet/workspace/files", StatusCode::OK)
        .await;
    h.get_expect(
        "/api/agents/quiet/checkpoints?repo=workspace",
        StatusCode::OK,
    )
    .await;

    // Anything else still needs the agent to be running.
    let needs_running = h
        .get_expect("/api/agents/quiet/status", StatusCode::CONFLICT)
        .await;
    assert_eq!(needs_running["state"], "stopped");
}

#[tokio::test]
async fn an_unknown_agent_is_a_404_on_repair_routes_too() {
    let h = Harness::new();
    let missing = h
        .get_expect("/api/agents/ghost/config/raw", StatusCode::NOT_FOUND)
        .await;
    assert_eq!(missing["error"], "no agent named 'ghost'");
}

#[tokio::test]
async fn an_agents_checkpoint_routes_refuse_the_hub_repositories() {
    let h = Harness::new();
    for repo in ["hub", "team"] {
        h.get_expect(
            &format!("/api/agents/scout/checkpoints?repo={repo}"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
}

// ---- file-only agent routes ----------------------------------------------

/// A running, a stopped and a failed agent: the file-only routes answer all
/// of them the same way.
const EVERY_STATE: [&str; 3] = ["scout", "quiet", "broken"];

/// Write two episodes and one recent message into the agent's memory.
async fn seed_history(agent_dir: &Path, name: &str) {
    use residuum_inference::Message;
    use residuum_memory::episode_store::write_episode_transcript;
    use residuum_memory::recent_messages::append_recent_messages;
    use residuum_memory::types::{Episode, Visibility};

    let layout = WorkspaceLayout::new(agent_dir);
    tokio::fs::create_dir_all(layout.episodes_dir())
        .await
        .unwrap();
    append_recent_messages(
        &layout.recent_messages_json(),
        &[Message::user(format!("hello from {name}"))],
        Visibility::User,
        chrono_tz::UTC,
        Some("turn-1"),
    )
    .await
    .unwrap();
    for (id, day, text) in [("ep-001", 19, "oldest"), ("ep-002", 20, "newest")] {
        let episode = Episode {
            id: id.to_string(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 2, day).unwrap(),
            observations: vec![],
        };
        write_episode_transcript(
            &layout.episodes_dir(),
            &episode,
            &[Message::user(format!("{text} of {name}"))],
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn chat_history_and_usage_are_served_from_disk_in_every_agent_state() {
    let h = Harness::new();
    h.add_failed_agent();
    let mut totals = residuum_bus::usage::SessionUsageTotals::default();
    totals.accumulate(Some(residuum_inference::Usage {
        uncached_input_tokens: Some(300),
        output_tokens: Some(60),
        ..Default::default()
    }));

    for name in EVERY_STATE {
        seed_history(&h.agent_dir(name), name).await;
        residuum_agent::usage::save_session_usage_totals(
            &WorkspaceLayout::new(h.agent_dir(name)).usage_totals_json(),
            &totals,
        )
        .await;
        let history = format!("/api/agents/{name}/chat/history");

        let recent = h.get_expect(&history, StatusCode::OK).await;
        assert_eq!(recent["kind"], "recent", "{name}");
        assert_eq!(recent["messages"][0]["role"], "user", "{name}");
        assert_eq!(
            recent["messages"][0]["content"],
            format!("hello from {name}"),
            "{name}"
        );
        assert_eq!(recent["messages"][0]["turn_id"], "turn-1", "{name}");
        assert_eq!(recent["next_cursor"], "ep-002", "{name}");

        let newest = h
            .get_expect(&format!("{history}?episode=ep-002"), StatusCode::OK)
            .await;
        assert_eq!(newest["kind"], "episode", "{name}");
        assert_eq!(newest["episode_id"], "ep-002", "{name}");
        assert_eq!(newest["date"], "2026-02-20", "{name}");
        assert_eq!(
            newest["messages"][0]["content"],
            format!("newest of {name}"),
            "{name}"
        );
        assert_eq!(newest["next_cursor"], "ep-001", "{name}");

        let oldest = h
            .get_expect(&format!("{history}?episode=ep-001"), StatusCode::OK)
            .await;
        assert_eq!(oldest["next_cursor"], Value::Null, "{name}");
        h.get_expect(&format!("{history}?episode=ep-404"), StatusCode::NOT_FOUND)
            .await;

        let usage = h
            .get_expect(&format!("/api/agents/{name}/usage"), StatusCode::OK)
            .await;
        assert_eq!(usage, serde_json::to_value(totals).unwrap(), "{name}");
    }
}

#[tokio::test]
async fn a_stopped_agent_with_no_history_answers_empty_not_an_error() {
    let h = Harness::new();
    let history = h
        .get_expect("/api/agents/quiet/chat/history", StatusCode::OK)
        .await;
    assert_eq!(
        history,
        json!({ "kind": "recent", "messages": [], "next_cursor": null })
    );
    let usage = h
        .get_expect("/api/agents/quiet/usage", StatusCode::OK)
        .await;
    assert_eq!(
        usage,
        serde_json::to_value(residuum_bus::usage::SessionUsageTotals::default()).unwrap()
    );
}

/// Write the active user-inbox item `id`, with one attachment holding
/// `attachment` bytes under the file name `note.txt`.
async fn seed_inbox_item(agent_dir: &Path, id: &str, title: &str, attachment: &[u8]) {
    let layout = WorkspaceLayout::new(agent_dir);
    let item_dir = layout.user_inbox_attachments_dir().join(id);
    tokio::fs::create_dir_all(&item_dir).await.unwrap();
    tokio::fs::write(item_dir.join("note.txt"), attachment)
        .await
        .unwrap();
    let item = residuum_workspace::inbox::InboxItem {
        title: title.to_string(),
        body: format!("body of {title}"),
        source: "test".to_string(),
        timestamp: chrono::NaiveDate::from_ymd_opt(2026, 9, 30)
            .unwrap()
            .and_hms_opt(8, 15, 0)
            .unwrap(),
        read: false,
        attachments: vec![PathBuf::from(format!(
            "inbox/user/attachments/{id}/note.txt"
        ))],
        in_reply_to: None,
    };
    residuum_workspace::testing::save_item_for_tests(
        &layout.user_inbox_dir(),
        &format!("{id}.json"),
        &item,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn inbox_attachments_are_served_from_disk_in_every_agent_state() {
    let h = Harness::new();
    h.add_failed_agent();

    for name in EVERY_STATE {
        seed_inbox_item(&h.agent_dir(name), "item1", "First", b"hello").await;
        let attachment = format!("/api/agents/{name}/inbox/item1/attachments/0");
        let (headers, bytes) = h.request_ok(Method::GET, &attachment, "").await;
        assert_eq!(bytes, b"hello", "{name}");
        assert_eq!(headers["content-type"], "text/plain", "{name}");
        assert_eq!(
            headers["content-disposition"], "inline; filename=\"note.txt\"",
            "{name}"
        );
        h.get_expect(
            &format!("/api/agents/{name}/inbox/ghost/attachments/0"),
            StatusCode::NOT_FOUND,
        )
        .await;
        h.get_expect(
            &format!("/api/agents/{name}/inbox/agent/ghost/attachments/0"),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
}

#[tokio::test]
async fn the_raw_a2a_settings_are_read_and_saved_in_every_agent_state() {
    let h = Harness::new();
    h.add_failed_agent();
    let saved = r#"{"agents":{"laptop":{"url":"https://laptop.example.com"}}}"#;

    for name in EVERY_STATE {
        let uri = format!("/api/agents/{name}/a2a/agents/raw");
        let path = h.agent_dir(name).join("config/a2a.json");

        // Nothing saved yet: the template.
        let (headers, template) = h.request_ok(Method::GET, &uri, "").await;
        assert_eq!(headers["content-type"], "application/json", "{name}");
        assert_eq!(template, br#"{"agents":{}}"#, "{name}");

        let (_, saved_report) = h.request_ok(Method::PUT, &uri, saved).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&saved_report).unwrap(),
            json!({ "valid": true }),
            "{name}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved, "{name}");
        let (_, read_back) = h.request_ok(Method::GET, &uri, "").await;
        assert_eq!(read_back, saved.as_bytes(), "{name}");

        // An invalid file is saved anyway and reported.
        let (_, invalid_report) = h.request_ok(Method::PUT, &uri, "not json").await;
        let report: Value = serde_json::from_slice(&invalid_report).unwrap();
        assert_eq!(report["valid"], false, "{name}");
        assert!(
            !report["diagnostics"].as_array().unwrap().is_empty(),
            "{name}: {report}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "not json",
            "{name}"
        );
    }
}

#[tokio::test]
async fn routes_that_describe_the_live_agent_still_need_it_running() {
    let h = Harness::new();
    h.add_failed_agent();

    // The running agent's own `status` answers.
    let status = h
        .get_expect("/api/agents/scout/status", StatusCode::OK)
        .await;
    assert_eq!(status, json!({ "agent": "scout", "route": "running" }));

    for (name, state) in [("quiet", "stopped"), ("broken", "failed")] {
        for (method, route) in [
            (Method::GET, "status"),
            (Method::GET, "sessions"),
            (Method::GET, "scheduled/actions"),
            (Method::POST, "scheduled/pulses/watch/fires/fire-1/stop"),
            (Method::POST, "agent-inbox"),
            (Method::GET, "a2a/agents"),
            (Method::GET, "a2a/status"),
            (Method::GET, "a2a/card"),
            (Method::GET, "a2a/outbound"),
            (Method::GET, "memory/search"),
        ] {
            let uri = format!("/api/agents/{name}/{route}");
            let refused = h
                .expect(method.clone(), &uri, None, StatusCode::CONFLICT)
                .await;
            assert_eq!(
                refused,
                json!({ "error": format!("{name} is {state}"), "state": state }),
                "{method} {uri}"
            );
        }
    }
}

/// The file routes a reader hits, none of which writes.
const FILE_READ_ROUTES: [&str; 4] = [
    "chat/history",
    "usage",
    "inbox/item1/attachments/0",
    "a2a/agents/raw",
];

#[tokio::test]
async fn reading_the_file_routes_opens_no_checkpoint_repositories() {
    let h = Harness::new();
    h.add_failed_agent();
    for name in EVERY_STATE {
        seed_history(&h.agent_dir(name), name).await;
        seed_inbox_item(&h.agent_dir(name), "item1", "First", b"hello").await;
    }
    let opens = || h.directory.checkpoint_opens.load(Ordering::SeqCst);
    let routers_built = || h.directory.file_routers_built.load(Ordering::SeqCst);

    // A running agent answers from its own router, which the hub never asks
    // the directory to build.
    for route in FILE_READ_ROUTES {
        h.request_ok(Method::GET, &format!("/api/agents/scout/{route}"), "")
            .await;
    }
    assert_eq!(routers_built(), 0, "a running agent serves its own routes");
    assert_eq!(opens(), 0);

    // A stopped or failed agent gets the file router, and reading through it
    // works whether or not its repositories could be opened.
    for unopenable in [false, true] {
        h.directory
            .checkpoints_unopenable
            .store(unopenable, Ordering::SeqCst);
        for name in ["quiet", "broken"] {
            for route in FILE_READ_ROUTES {
                h.request_ok(Method::GET, &format!("/api/agents/{name}/{route}"), "")
                    .await;
            }
        }
    }
    assert!(routers_built() > 0, "stopped agents use the file router");
    assert_eq!(
        opens(),
        0,
        "history, usage and inbox attachments never touch the repositories"
    );
}

#[tokio::test]
async fn saving_the_a2a_settings_opens_the_repositories_once_and_saves_without_them() {
    let h = Harness::new();
    let opens = || h.directory.checkpoint_opens.load(Ordering::SeqCst);
    let uri = "/api/agents/quiet/a2a/agents/raw";
    let saved = r#"{"agents":{"laptop":{"url":"https://laptop.example.com"}}}"#;

    h.request_ok(Method::PUT, uri, saved).await;
    assert_eq!(opens(), 1, "a write takes a checkpoint, so it opens them");

    h.directory
        .checkpoints_unopenable
        .store(true, Ordering::SeqCst);
    let replaced = r#"{"agents":{}}"#;
    let (_, report) = h.request_ok(Method::PUT, uri, replaced).await;
    assert_eq!(opens(), 2);
    assert_eq!(
        serde_json::from_slice::<Value>(&report).unwrap(),
        json!({ "valid": true })
    );
    assert_eq!(
        std::fs::read_to_string(h.agent_dir("quiet").join("config/a2a.json")).unwrap(),
        replaced,
        "the write goes ahead without a checkpoint"
    );
}

#[tokio::test]
async fn a_websocket_upgrade_passes_through_dispatch() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect(addr, "/api/agents/scout/ws").await;
    socket.send(ClientMessage::text("hello")).await.unwrap();
    let reply = wait::guarded("the echo", socket.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, ClientMessage::text("echo:hello"));
}

#[tokio::test]
async fn a_websocket_to_a_stopped_agent_is_refused_with_the_state() {
    let h = Harness::new();
    let addr = h.serve().await;
    let refusal = tokio_tungstenite::connect_async(format!("ws://{addr}/api/agents/quiet/ws"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &refusal,
            tokio_tungstenite::tungstenite::Error::Http(response)
                if response.status() == StatusCode::CONFLICT
        ),
        "expected a 409 refusal, got {refusal:?}"
    );
}

#[tokio::test]
async fn webhooks_reach_the_named_agents_webhook_route() {
    let h = Harness::new();
    let delivered = h.post_expect("/webhook/scout/deploy", StatusCode::OK).await;
    assert_eq!(delivered, json!({ "agent": "scout", "hook": "deploy" }));

    let stopped = h
        .post_expect("/webhook/quiet/deploy", StatusCode::CONFLICT)
        .await;
    assert_eq!(stopped["state"], "stopped");

    let unknown = h
        .post_expect("/webhook/ghost/deploy", StatusCode::NOT_FOUND)
        .await;
    assert_eq!(unknown["error"], "no agent named 'ghost'");
}

/// A browser opening `uri` in a tab.
fn tab(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header("sec-fetch-dest", "document")
        .header("sec-fetch-mode", "navigate")
        .header("accept", "text/html,*/*;q=0.8")
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn a_webhook_address_opened_in_a_tab_goes_to_its_settings() {
    let h = Harness::new();
    for (uri, expected) in [
        (
            "/webhook/scout/deploy",
            "/agent/scout?settings=scout%2Fconnections&notice=webhook-address",
        ),
        (
            "/webhook/scout",
            "/agent/scout?settings=scout%2Fconnections&notice=webhook-address",
        ),
        ("/webhook", "/home?notice=webhook-address"),
        ("/webhook/Bad_Name/x", "/home?notice=webhook-address"),
    ] {
        let (status, headers, _) = h.send(tab(uri)).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(headers["location"], expected, "{uri}");
    }
}

#[tokio::test]
async fn a_script_reading_a_webhook_address_is_told_it_takes_posts() {
    let h = Harness::new();
    let refused = h
        .get_expect("/webhook/scout/deploy", StatusCode::METHOD_NOT_ALLOWED)
        .await;
    assert_eq!(
        refused["error"],
        "Webhooks receive POST requests from other services."
    );
    let incomplete = h.post_expect("/webhook/scout", StatusCode::NOT_FOUND).await;
    assert!(
        incomplete["error"]
            .as_str()
            .is_some_and(|e| e.contains("/webhook/{agent}/{name}")),
        "{incomplete}"
    );
}

#[tokio::test]
async fn a_link_to_a_stopped_or_missing_agent_opened_in_a_tab_goes_to_the_app() {
    let h = Harness::new();
    for (uri, expected) in [
        (
            "/api/agents/quiet/sessions",
            "/agent/quiet?notice=agent-stopped",
        ),
        ("/api/agents/ghost/files/abc", "/agent/ghost"),
    ] {
        let (status, headers, _) = h.send(tab(uri)).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(headers["location"], expected, "{uri}");
    }
    // A script still gets the contract errors.
    h.get_expect("/api/agents/quiet/sessions", StatusCode::CONFLICT)
        .await;
}

#[tokio::test]
async fn a_workspace_file_link_is_served_while_the_agent_is_stopped_or_failed() {
    let h = Harness::new();
    h.add_failed_agent();
    // The workspace is the agent's directory. The secret sits beside it, so
    // a link that climbs out of the workspace would reach it.
    tokio::fs::write(h.root.path().join("secret.txt"), "the secret contents")
        .await
        .unwrap();
    for name in EVERY_STATE {
        let notes = h.agent_dir(name).join("notes");
        tokio::fs::create_dir_all(&notes).await.unwrap();
        tokio::fs::write(notes.join("plan.md"), format!("plan of {name}"))
            .await
            .unwrap();
    }
    let opens = || h.directory.checkpoint_opens.load(Ordering::SeqCst);

    for name in EVERY_STATE {
        let link = format!("/api/agents/{name}/files/workspace?path=notes%2Fplan.md");
        let (_, body) = h.request_ok(Method::GET, &link, "").await;
        assert_eq!(body, format!("plan of {name}").into_bytes(), "{link}");

        let climbing = format!("/api/agents/{name}/files/workspace?path=..%2Fsecret.txt");
        let (status, refused) = h
            .send_body(Request::get(&climbing).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{climbing}");
        assert!(
            !String::from_utf8_lossy(&refused).contains("the secret contents"),
            "{climbing}"
        );

        let missing = format!("/api/agents/{name}/files/workspace?path=notes%2Fgone.md");
        h.get_expect(&missing, StatusCode::NOT_FOUND).await;
    }
    assert_eq!(
        opens(),
        0,
        "serving a workspace file never opens the repositories"
    );
}

#[tokio::test]
async fn a_workspace_file_link_opened_in_a_tab_on_a_stopped_agent_shows_the_file() {
    let h = Harness::new();
    let notes = h.agent_dir("quiet").join("notes");
    tokio::fs::create_dir_all(&notes).await.unwrap();
    tokio::fs::write(notes.join("plan.md"), "the plan")
        .await
        .unwrap();

    let (served_status, served_headers, served_body) = h
        .send(tab(
            "/api/agents/quiet/files/workspace?path=notes%2Fplan.md",
        ))
        .await;
    assert_eq!(served_status, StatusCode::OK);
    assert_eq!(served_body, b"the plan");
    assert_eq!(served_headers["content-type"], "text/markdown");

    let (missing_status, missing_headers, _) = h
        .send(tab(
            "/api/agents/quiet/files/workspace?path=notes%2Fgone.md",
        ))
        .await;
    assert_eq!(missing_status, StatusCode::SEE_OTHER);
    assert_eq!(
        missing_headers["location"],
        "/agent/quiet/files?panel=file%3Anotes%2Fgone.md"
    );
}

#[tokio::test]
async fn a_token_link_the_agent_saved_is_served_while_it_is_stopped_or_failed() {
    let h = Harness::new();
    h.add_failed_agent();
    // The attachment sits outside every agent's workspace.
    let outside = h.root.path().join("outside");
    tokio::fs::create_dir_all(&outside).await.unwrap();
    let opens = || h.directory.checkpoint_opens.load(Ordering::SeqCst);

    for name in EVERY_STATE {
        tokio::fs::create_dir_all(h.agent_dir(name)).await.unwrap();
        let file = outside.join(format!("{name}.html"));
        tokio::fs::write(&file, format!("<p>report of {name}</p>"))
            .await
            .unwrap();
        // The registry that registered the link is gone; the link lives on
        // in the registrations it saved.
        let id = h
            .directory
            .file_registry(name)
            .register(file, "text/html".to_string(), format!("{name}.html"))
            .await;
        let link = format!("/api/agents/{name}/files/{id}");

        let (status, headers, body) = h.send(tab(&link)).await;
        assert_eq!(status, StatusCode::OK, "{link}");
        assert_eq!(
            body,
            format!("<p>report of {name}</p>").into_bytes(),
            "{link}"
        );
        assert_eq!(
            headers["content-security-policy"],
            "sandbox allow-scripts allow-popups allow-downloads",
            "{link}"
        );
        assert_eq!(headers["x-content-type-options"], "nosniff", "{link}");

        let unknown = format!("/api/agents/{name}/files/not-a-token");
        let (landing_status, landing_headers, _) = h.send(tab(&unknown)).await;
        assert_eq!(landing_status, StatusCode::SEE_OTHER, "{unknown}");
        assert_eq!(
            landing_headers["location"],
            format!("/agent/{name}?notice=file-link-expired"),
            "{unknown}"
        );
        h.get_expect(&unknown, StatusCode::NOT_FOUND).await;
    }
    assert_eq!(
        opens(),
        0,
        "serving a token link never opens the repositories"
    );
}

#[tokio::test]
async fn a_workspace_file_link_for_an_unknown_agent_is_not_found() {
    let h = Harness::new();
    let refused = h
        .get_expect(
            "/api/agents/ghost/files/workspace?path=notes%2Fplan.md",
            StatusCode::NOT_FOUND,
        )
        .await;
    assert_eq!(refused["error"], "no agent named 'ghost'", "{refused}");
}

// ---- artifact sessions ---------------------------------------------------

#[tokio::test]
async fn a_session_start_that_names_no_agent_is_refused_with_an_explanation() {
    let h = Harness::new();
    let refusal = h
        .post_expect("/api/sessions", StatusCode::BAD_REQUEST)
        .await;
    let message = refusal["error"].as_str().unwrap();
    assert!(message.contains("/api/agents/<name>/sessions"), "{message}");
}

#[tokio::test]
async fn a_session_start_needs_a_running_agent() {
    let h = Harness::new();
    let start = |name: &str| {
        Request::post(format!("/api/agents/{name}/sessions"))
            .header("x-residuum-artifact", "chart")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "prompt": "go" }).to_string()))
            .unwrap()
    };

    let (unknown_status, unknown_bytes) = h.send_body(start("ghost")).await;
    assert_eq!(unknown_status, StatusCode::NOT_FOUND);
    assert_eq!(
        serde_json::from_slice::<Value>(&unknown_bytes).unwrap(),
        json!({ "error": "no agent named 'ghost'" })
    );

    let (stopped_status, stopped_bytes) = h.send_body(start("quiet")).await;
    assert_eq!(stopped_status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&stopped_bytes).unwrap(),
        json!({ "error": "quiet is stopped", "state": "stopped" })
    );

    // The running agent sees the artifact identity header intact.
    let (running_status, running_bytes) = h.send_body(start("scout")).await;
    assert_eq!(running_status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&running_bytes).unwrap(),
        json!({ "agent": "scout", "artifact": "chart" })
    );
}

// ---- guards --------------------------------------------------------------

fn cross_site(method: Method, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap()
}

/// `method uri` as a paired browser's same-origin request arrives through
/// the tunnel: with the transport's mark and the credential of a device paired
/// just now.
async fn through_the_tunnel(h: &Harness, method: Method, uri: &str) -> Request<Body> {
    let (cookie, _workbench) = h.pairing.pair_device_for_tests("test browser").await;
    Request::builder()
        .method(method)
        .uri(uri)
        .extension(residuum_net::pairing::RemoteTransport {
            peer_ip: Some("203.0.113.7".to_string()),
            origin: None,
        })
        .header("sec-fetch-site", "same-origin")
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn the_cross_site_guard_covers_the_whole_app() {
    let h = Harness::new();
    for uri in [
        "/api/hub/agents/scout/stop",
        "/api/agents/scout/sessions",
        "/webhook/scout/deploy",
        "/api/hub/secrets",
        "/api/team/workspace/file",
    ] {
        let write_status = h.status(cross_site(Method::POST, uri)).await;
        assert_eq!(write_status, StatusCode::FORBIDDEN, "{uri}");
    }
    let actual_3 = &h.directory.calls();
    assert!(actual_3.is_empty(), "expected {actual_3:?} to be empty");

    // Reads are side-effect free and stay open; a cross-site WebSocket
    // upgrade is not.
    let read_status = h.status(cross_site(Method::GET, "/api/hub/agents")).await;
    assert_eq!(read_status, StatusCode::OK);
    let upgrade = Request::get("/api/hub/ws")
        .header("sec-fetch-site", "cross-site")
        .header("upgrade", "websocket")
        .body(Body::empty())
        .unwrap();
    let upgrade_status = h.status(upgrade).await;
    assert_eq!(upgrade_status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_remote_control_guard_refuses_shutdown_and_disconnect_over_the_tunnel() {
    let mut h = Harness::new();
    for uri in ["/api/hub/shutdown", "/api/hub/cloud/disconnect"] {
        let guarded_status = h
            .status(through_the_tunnel(&h, Method::POST, uri).await)
            .await;
        assert_eq!(guarded_status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert!(h.directory.calls().is_empty(), "no agent was stopped");
    assert!(h.shutdown_rx.try_recv().is_err(), "no shutdown was sent");

    // Other lifecycle routes stay reachable remotely.
    let open_status = h
        .status(through_the_tunnel(&h, Method::POST, "/api/hub/agents/scout/stop").await)
        .await;
    assert_eq!(open_status, StatusCode::OK);
}

#[tokio::test]
async fn stop_all_is_reachable_over_the_tunnel() {
    let h = Harness::new();
    let status = h
        .status(through_the_tunnel(&h, Method::POST, "/api/hub/stop-all").await)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h.directory.calls(), ["stop scout"]);
}

#[tokio::test]
async fn shutdown_and_stop_all_work_locally() {
    let mut h = Harness::new();
    let shutdown = h.post_expect("/api/hub/shutdown", StatusCode::OK).await;
    assert_eq!(shutdown, json!({ "shutting_down": true }));
    assert!(h.shutdown_rx.try_recv().is_ok());

    let stop_all = h.post_expect("/api/hub/stop-all", StatusCode::OK).await;
    assert_eq!(stop_all["stopped"].as_array().unwrap().len(), 1);
    assert_eq!(stop_all["stopped"][0]["name"], "scout");
    assert_eq!(stop_all["failed"], json!([]));
    assert_eq!(
        h.directory.calls(),
        ["stop scout"],
        "stopped agents are left alone"
    );
}

#[tokio::test]
async fn cloud_disconnect_works_locally_and_asks_the_hub_to_reload() {
    let mut h = Harness::new();
    std::fs::write(
        h.root.path().join("hub/config.toml"),
        "[cloud]\nenabled = true\ntoken = \"secret:cloud_token\"\n",
    )
    .unwrap();
    let disconnected = h
        .post_expect("/api/hub/cloud/disconnect", StatusCode::OK)
        .await;
    assert_eq!(disconnected, json!({ "ok": true }));
    assert!(matches!(h.reload_rx.try_recv(), Ok(ReloadSignal::Hub)));
}

// ---- hub-level routes ----------------------------------------------------

#[tokio::test]
async fn hub_config_secrets_and_keys_live_under_api_hub() {
    let mut h = Harness::new();

    let config = h.get_expect("/api/hub/config/raw", StatusCode::OK).await;
    assert_eq!(config, json!("timezone = \"UTC\"\n"));
    let put_status = h
        .status(
            Request::put("/api/hub/config/raw")
                .body(Body::from("timezone = \"UTC\"\n# edited\n"))
                .unwrap(),
        )
        .await;
    assert_eq!(put_status, StatusCode::OK);
    assert!(matches!(h.reload_rx.try_recv(), Ok(ReloadSignal::Hub)));

    let stored = h
        .expect(
            Method::POST,
            "/api/hub/secrets",
            Some(json!({ "name": "fw", "value": "sk-literal" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(stored["reference"], "secret:fw");
    let secrets = h.get_expect("/api/hub/secrets", StatusCode::OK).await;
    assert_eq!(secrets["names"], json!(["fw"]));

    h.get_expect("/api/hub/agent-keys", StatusCode::OK).await;
    h.expect(
        Method::POST,
        "/api/hub/a2a/keys",
        Some(json!({ "name": "laptop" })),
        StatusCode::OK,
    )
    .await;
    h.get_expect("/api/hub/a2a/keys", StatusCode::OK).await;
    h.expect(
        Method::DELETE,
        "/api/hub/a2a/keys/laptop",
        None,
        StatusCode::OK,
    )
    .await;
}

#[tokio::test]
async fn the_relocated_routes_are_gone_from_their_old_paths() {
    let h = Harness::new();
    for (method, uri) in [
        (Method::GET, "/api/secrets"),
        (Method::GET, "/api/agent-keys"),
        (Method::GET, "/api/a2a/keys"),
        (Method::GET, "/api/cloud/status"),
        (Method::POST, "/api/shutdown"),
        (Method::GET, "/api/update/status"),
        (Method::GET, "/api/tracing/status"),
        (Method::GET, "/api/system/timezone"),
        (Method::GET, "/api/mcp-catalog"),
        (Method::GET, "/api/workbench/info"),
        (Method::GET, "/api/workspace/files"),
        (Method::GET, "/api/checkpoints?repo=hub"),
        (Method::POST, "/api/config/complete-setup"),
        (Method::GET, "/api/status"),
    ] {
        h.expect(method.clone(), uri, None, StatusCode::NOT_FOUND)
            .await;
    }
}

#[tokio::test]
async fn hub_info_routes_answer_under_api_hub() {
    let h = Harness::new();
    for uri in [
        "/api/hub/update/status",
        "/api/hub/tracing/status",
        "/api/hub/system/timezone",
        "/api/hub/mcp-catalog",
    ] {
        h.get_expect(uri, StatusCode::OK).await;
    }
    let cloud = h.get_expect("/api/hub/cloud/status", StatusCode::OK).await;
    assert_eq!(cloud["status"], "disconnected");
}

#[tokio::test]
async fn provider_models_are_listed_without_an_agent() {
    let h = Harness::new();
    let hub_listing = h
        .expect(
            Method::POST,
            "/api/hub/providers/models",
            Some(json!({ "provider": "not-a-provider" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(hub_listing["error"], "unknown provider: not-a-provider");

    let agent_listing = h
        .expect(
            Method::POST,
            "/api/agents/quiet/providers/models",
            Some(json!({ "provider": "not-a-provider" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(agent_listing["error"], "unknown provider: not-a-provider");
}

#[tokio::test]
async fn hub_checkpoints_serve_only_the_hub_and_team_repositories() {
    let h = Harness::new();
    for repo in ["hub", "team"] {
        h.get_expect(&format!("/api/hub/checkpoints?repo={repo}"), StatusCode::OK)
            .await;
        h.get_expect(
            &format!("/api/hub/checkpoints/stats?repo={repo}"),
            StatusCode::OK,
        )
        .await;
    }
    for repo in ["workspace", "agent_config"] {
        let refusal = h
            .get_expect(
                &format!("/api/hub/checkpoints?repo={repo}"),
                StatusCode::BAD_REQUEST,
            )
            .await;
        assert!(
            refusal.as_str().unwrap().contains("hub or team"),
            "{refusal}"
        );
    }
}

#[tokio::test]
async fn onboarding_is_a_hub_route() {
    let h = Harness::new();
    let refusal = h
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
    assert_eq!(refusal["valid"], false);
}

// ---- team routes ---------------------------------------------------------

#[tokio::test]
async fn team_files_are_addressed_relative_to_the_team_directory() {
    let h = Harness::new();
    h.expect(
        Method::PUT,
        "/api/team/workspace/file",
        Some(json!({ "path": "wiki/plan.md", "content": "# plan" })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(h.root.path().join("team/wiki/plan.md")).unwrap(),
        "# plan"
    );

    let root_listing = h
        .get_expect("/api/team/workspace/files", StatusCode::OK)
        .await;
    let root_names: Vec<&str> = root_listing
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(root_names, ["wiki"], "the team root lists its own contents");

    let wiki_listing = h
        .get_expect("/api/team/workspace/files?path=wiki", StatusCode::OK)
        .await;
    assert_eq!(wiki_listing[0]["name"], "plan.md");

    let (read_status, read_bytes) = h
        .send_body(
            Request::get("/api/team/workspace/file?path=wiki/plan.md")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(read_status, StatusCode::OK);
    assert!(String::from_utf8(read_bytes).unwrap().contains("# plan"));
}

#[tokio::test]
async fn team_files_cannot_escape_the_team_directory() {
    let h = Harness::new();
    std::fs::write(h.root.path().join("hub/secret.txt"), "hidden").unwrap();
    let (status, bytes) = h
        .send_body(
            Request::get("/api/team/workspace/file?path=../hub/secret.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&bytes).contains("hidden"));
}

#[tokio::test]
async fn the_workbench_lives_under_the_team() {
    let h = Harness::new();
    let info = h
        .get_expect("/api/team/workbench/info", StatusCode::OK)
        .await;
    assert_eq!(info["unavailable_reason"], "not started in tests");
    let artifacts = h
        .get_expect("/api/team/workbench/artifacts", StatusCode::OK)
        .await;
    assert_eq!(artifacts, json!([]));
}

// ---- static app and root routes ------------------------------------------

#[tokio::test]
async fn client_routes_get_the_app_shell_and_unknown_api_paths_404() {
    let h = Harness::new();
    let (shell_status, shell_headers, _bytes) = h
        .send(
            Request::get("/agent/scout/chat")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(shell_status, StatusCode::OK);
    assert!(
        shell_headers["content-type"]
            .to_str()
            .unwrap()
            .contains("html")
    );

    h.get_expect("/api/nothing-here", StatusCode::NOT_FOUND)
        .await;
}

#[tokio::test]
async fn only_the_embedded_app_is_cached_and_compressed() {
    let h = Harness::new();
    let accepting = |uri: &str| {
        Request::get(uri)
            .header("accept-encoding", "br, gzip")
            .body(Body::empty())
            .unwrap()
    };

    let (icon_status, icon_headers, _icon) = h.send(accepting("/favicon.svg")).await;
    assert_eq!(icon_status, StatusCode::OK);
    assert!(icon_headers.contains_key("content-encoding"));
    assert_eq!(icon_headers["cache-control"], "no-cache");
    assert!(icon_headers.contains_key("etag"));

    let (shell_status, shell_headers, _shell) = h.send(accepting("/agent/scout/chat")).await;
    assert_eq!(shell_status, StatusCode::OK);
    assert!(
        !shell_headers.contains_key("content-encoding"),
        "the app shell is never compressed"
    );
    assert_eq!(shell_headers["cache-control"], "no-cache");
    assert!(
        !shell_headers.contains_key("etag"),
        "the app shell has no validator, so it is never answered with a 304"
    );

    let (api_status, api_headers, api_body) = h.send(accepting("/api/hub/agents")).await;
    assert_eq!(api_status, StatusCode::OK);
    assert!(
        !api_headers.contains_key("content-encoding"),
        "API responses are left as they are"
    );
    assert!(!api_headers.contains_key("cache-control"));
    assert!(serde_json::from_slice::<Value>(&api_body).is_ok());
}

#[tokio::test]
async fn the_cross_site_guard_covers_the_embedded_app() {
    let h = Harness::new();
    let status = h
        .status(cross_site(Method::POST, "/agent/scout/chat"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Start a sign-in the way Connect does, and return the `state` the hub put
/// in the relay's sign-in address.
async fn start_cloud_sign_in(h: &Harness) -> String {
    let (status, body) = h
        .call(
            Method::POST,
            "/api/hub/cloud/connect",
            Some(json!({ "relay_url": "", "port": "7700" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let url = url::Url::parse(body["url"].as_str().unwrap()).unwrap();
    url.query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.into_owned())
        .unwrap()
}

/// Whether the hub has saved a cloud sign-in: the token secret, or `[cloud]`.
fn cloud_sign_in_saved(h: &Harness) -> bool {
    let hub_dir = h.root.path().join("hub");
    let store = residuum_config::secrets::SecretStore::load(&hub_dir).unwrap();
    let config = std::fs::read_to_string(hub_dir.join("config.toml")).unwrap();
    store.get("cloud_token").is_some() || config.contains("[cloud]")
}

#[tokio::test]
async fn connect_answers_with_the_relays_sign_in_address_and_a_fresh_state() {
    let h = Harness::new();
    let (status, body) = h
        .call(
            Method::POST,
            "/api/hub/cloud/connect",
            Some(json!({ "relay_url": "ws://127.0.0.1:8080/tunnel/v2/register", "port": "7701" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let url = url::Url::parse(body["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.origin().ascii_serialization(), "http://127.0.0.1:8080");
    assert_eq!(url.path(), "/connect");
    let query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let [(port_key, port), (state_key, state)] = query.as_slice() else {
        panic!("expected port and state, got {query:?}");
    };
    assert_eq!((port_key.as_str(), port.as_str()), ("port", "7701"));
    assert_eq!(state_key, "state");
    assert!(
        regex::Regex::new("^[A-Za-z0-9_-]{16,128}$")
            .unwrap()
            .is_match(state),
        "{state}"
    );

    let (_, defaults) = h
        .call(Method::POST, "/api/hub/cloud/connect", Some(json!({})))
        .await;
    let again = url::Url::parse(defaults["url"].as_str().unwrap()).unwrap();
    assert_eq!(
        again.origin().ascii_serialization(),
        "https://agent-residuum.com"
    );
    assert_eq!(
        again
            .query_pairs()
            .find(|(key, _)| key == "port")
            .unwrap()
            .1,
        "7700"
    );
    assert_ne!(
        again
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1,
        state.as_str()
    );
}

#[tokio::test]
async fn connect_refuses_a_relay_or_port_it_cannot_build_an_address_from() {
    let h = Harness::new();
    for body in [
        json!({ "relay_url": "relay.example.com" }),
        json!({ "relay_url": "https://relay.example.com" }),
        json!({ "port": "seventy-seven" }),
        json!({ "port": "0" }),
    ] {
        let (status, answer) = h
            .call(Method::POST, "/api/hub/cloud/connect", Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(answer["error"].as_str().is_some(), "{answer}");
    }
}

#[tokio::test]
async fn connect_is_refused_to_another_site() {
    let h = Harness::new();
    let status = h
        .status(cross_site(Method::POST, "/api/hub/cloud/connect"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_cloud_callback_saves_a_sign_in_connect_started_and_hands_off_to_settings() {
    let mut h = Harness::new();
    let state = start_cloud_sign_in(&h).await;
    let (status, headers, _) = h
        .send(
            Request::get(format!("/cloud/callback?token=rst_signed_in&state={state}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers["location"],
        "/home?settings=_all/cloud&cloud=connecting"
    );

    let hub_dir = h.root.path().join("hub");
    let store = residuum_config::secrets::SecretStore::load(&hub_dir).unwrap();
    assert_eq!(store.get("cloud_token"), Some("rst_signed_in"));
    let config = std::fs::read_to_string(hub_dir.join("config.toml")).unwrap();
    assert!(config.contains("enabled = true"), "{config}");
    assert!(
        config.contains("token = \"secret:cloud_token\""),
        "{config}"
    );
    assert!(matches!(h.reload_rx.try_recv(), Ok(ReloadSignal::Hub)));
}

#[tokio::test]
async fn a_cloud_callback_without_a_state_connect_started_saves_nothing() {
    let mut h = Harness::new();
    let open = start_cloud_sign_in(&h).await;
    for uri in [
        "/cloud/callback?token=rst_attacker".to_string(),
        "/cloud/callback?token=rst_attacker&state=".to_string(),
        "/cloud/callback?token=rst_attacker&state=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
            .to_string(),
        format!("/cloud/callback?token=rst_attacker&state={open}x"),
    ] {
        let (status, headers, _) = h
            .send(Request::get(&uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(
            headers["location"], "/home?settings=_all/cloud&cloud=not-started-here",
            "{uri}"
        );
    }
    assert!(!cloud_sign_in_saved(&h));
    assert!(h.reload_rx.try_recv().is_err());

    // The sign-in that was open is still there for the real callback.
    let (_, headers, _) = h
        .send(
            Request::get(format!("/cloud/callback?token=rst_mine&state={open}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(
        headers["location"],
        "/home?settings=_all/cloud&cloud=connecting"
    );
}

#[tokio::test]
async fn a_cloud_callback_state_works_once() {
    let mut h = Harness::new();
    let state = start_cloud_sign_in(&h).await;
    let first = format!("/cloud/callback?token=rst_first&state={state}");
    let (_, first_answer, _) = h
        .send(Request::get(&first).body(Body::empty()).unwrap())
        .await;
    assert_eq!(
        first_answer["location"],
        "/home?settings=_all/cloud&cloud=connecting"
    );
    assert!(matches!(h.reload_rx.try_recv(), Ok(ReloadSignal::Hub)));

    let replay = format!("/cloud/callback?token=rst_replayed&state={state}");
    let (_, replay_answer, _) = h
        .send(Request::get(&replay).body(Body::empty()).unwrap())
        .await;
    assert_eq!(
        replay_answer["location"],
        "/home?settings=_all/cloud&cloud=not-started-here"
    );
    let store = residuum_config::secrets::SecretStore::load(&h.root.path().join("hub")).unwrap();
    assert_eq!(store.get("cloud_token"), Some("rst_first"));
    assert!(h.reload_rx.try_recv().is_err());
}

#[tokio::test]
async fn a_cloud_callback_without_a_usable_token_hands_off_to_settings() {
    let mut h = Harness::new();
    for query in ["", "&token=", "&token&token", "&%zz=%"] {
        let state = start_cloud_sign_in(&h).await;
        let uri = format!("/cloud/callback?state={state}{query}");
        let (status, headers, _) = h
            .send(Request::get(&uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(
            headers["location"], "/home?settings=_all/cloud&cloud=missing-token",
            "{uri}"
        );
    }
    assert!(!cloud_sign_in_saved(&h));
    assert!(h.reload_rx.try_recv().is_err());
}

// ---- hub websocket -------------------------------------------------------

#[tokio::test]
async fn the_hub_socket_opens_with_a_snapshot_then_forwards_events() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;

    let snapshot = next_frame(&mut socket).await;
    assert_eq!(snapshot["type"], "agents_snapshot");
    assert_eq!(agent_names(&snapshot), ["quiet", "scout"]);

    let events = [
        HubEvent::AgentState {
            agent: summary("scout", AgentState::Stopped),
        },
        HubEvent::AgentCreated {
            agent: summary("nova", AgentState::Running),
            by: Actor::Agent("scout".to_string()),
        },
        HubEvent::AgentActivity {
            name: "scout".to_string(),
            activity: AgentActivity {
                busy: true,
                busy_since: Some(Utc::now()),
                unread: 3,
                restart_pending: false,
            },
        },
        HubEvent::AgentDeleted {
            name: "nova".to_string(),
            by: Actor::User,
        },
        HubEvent::AgentRestored {
            agent: summary("nova", AgentState::Running),
            by: Actor::User,
        },
    ];
    for event in &events {
        h.directory.events.send(event.clone()).unwrap();
    }
    for event in &events {
        assert_eq!(
            next_frame(&mut socket).await,
            serde_json::to_value(event).unwrap()
        );
    }

    h.directory
        .events
        .send(HubEvent::notice(
            crate::types::NoticeLevel::Warn,
            "watch out".to_string(),
            Some("scout".to_string()),
        ))
        .unwrap();
    assert_eq!(
        next_frame(&mut socket).await,
        json!({ "type": "notice", "level": "warn", "message": "watch out", "agent": "scout" })
    );

    h.directory
        .events
        .send(HubEvent::Notice {
            level: crate::types::NoticeLevel::Warn,
            message: "gateway rebind failed (0.0.0.0:7700): in use".to_string(),
            agent: None,
            kind: Some(crate::types::HubNoticeKind::GatewayRebindFailed),
        })
        .unwrap();
    assert_eq!(
        next_frame(&mut socket).await,
        json!({
            "type": "notice",
            "level": "warn",
            "message": "gateway rebind failed (0.0.0.0:7700): in use",
            "kind": "gateway_rebind_failed",
        })
    );
}

#[tokio::test]
async fn the_hub_socket_sends_hub_boot_first_on_every_connection() {
    let h = Harness::new();
    let addr = h.serve().await;
    for _connection in 0..2 {
        let mut socket = connect(addr, "/api/hub/ws").await;
        assert_eq!(
            next_frame(&mut socket).await,
            json!({ "type": "hub_boot", "boot_id": TEST_BOOT_ID })
        );
        assert_eq!(
            next_frame(&mut socket).await,
            json!({
                "type": "system_one_status",
                "status": { "configured": false, "provider": null, "model": null, "outage": null }
            })
        );
        assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");
    }
}

#[tokio::test]
async fn a_clean_client_close_completes_with_the_clients_code() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    next_frame(&mut socket).await; // agents_snapshot

    socket
        .send(ClientMessage::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "bye".into(),
        })))
        .await
        .unwrap();

    let reply = wait::guarded("the hub to answer the close", socket.next())
        .await
        .expect("the socket closed without answering the close")
        .expect("socket error while waiting for the close reply");
    match reply {
        ClientMessage::Close(Some(frame)) => {
            assert_eq!(
                frame.code,
                CloseCode::Normal,
                "the hub must echo the client's close code, not drop to 1006"
            );
        }
        ClientMessage::Close(None) => panic!("the hub answered with a Close frame but no code"),
        other @ (ClientMessage::Text(_)
        | ClientMessage::Binary(_)
        | ClientMessage::Ping(_)
        | ClientMessage::Pong(_)
        | ClientMessage::Frame(_)) => {
            panic!("expected the hub to answer with a Close frame, got {other:?}")
        }
    }
}

#[tokio::test]
async fn the_snapshot_carries_every_agents_activity_and_the_stopping_set() {
    let h = Harness::new();
    let since = Utc::now();
    *h.directory.activity.lock().unwrap() = vec![
        (
            "scout".to_string(),
            AgentActivity {
                busy: true,
                busy_since: Some(since),
                unread: 2,
                restart_pending: false,
            },
        ),
        ("quiet".to_string(), AgentActivity::default()),
    ];
    *h.directory.stopping.lock().unwrap() = vec!["scout".to_string()];
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;

    let snapshot = next_frame(&mut socket).await;

    assert_eq!(snapshot["type"], "agents_snapshot");
    assert_eq!(
        snapshot["activity"],
        json!({
            "quiet": { "busy": false, "busy_since": null, "unread": 0 },
            "scout": { "busy": true, "busy_since": since, "unread": 2 },
        })
    );
    assert_eq!(snapshot["stopping"], json!(["scout"]));
}

#[tokio::test]
async fn a_config_reload_frame_reaches_the_socket_beside_the_events() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    for (ok, changed, message) in [
        (true, true, Some("hub configuration reloaded: timezone")),
        (true, false, None),
        (
            false,
            false,
            Some("hub config reload failed (keeping current hub config): bad toml"),
        ),
    ] {
        h.directory
            .events
            .send(HubEvent::HubConfigReloaded {
                ok,
                changed,
                message: message.map(str::to_string),
            })
            .unwrap();
        assert_eq!(
            next_frame(&mut socket).await,
            json!({ "type": "hub_config_reloaded", "ok": ok, "changed": changed, "message": message })
        );
    }
}

#[tokio::test]
async fn an_agent_that_is_stopping_reaches_the_socket_as_its_own_frame() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    h.directory
        .events
        .send(HubEvent::AgentStopping {
            name: "scout".to_string(),
        })
        .unwrap();

    assert_eq!(
        next_frame(&mut socket).await,
        json!({ "type": "agent_stopping", "name": "scout" })
    );
}

#[tokio::test]
async fn a_lagging_hub_socket_gets_a_fresh_snapshot_instead_of_silence() {
    let h = Harness::new();
    h.directory.prime_a_lagged_receiver();
    let addr = h.serve().await;
    let mut socket = connect(addr, "/api/hub/ws").await;

    // The boot id, the connect snapshot, then a second one because events
    // were lost, then the events that were still buffered.
    assert_eq!(next_frame(&mut socket).await["type"], "hub_boot");
    assert_eq!(next_frame(&mut socket).await["type"], "system_one_status");
    let connect_snapshot = next_frame(&mut socket).await;
    assert_eq!(connect_snapshot["type"], "agents_snapshot");
    let resnapshot = next_frame(&mut socket).await;
    assert_eq!(resnapshot["type"], "agents_snapshot");
    assert_eq!(resnapshot["agents"].as_array().unwrap().len(), 2);
    let buffered = next_frame(&mut socket).await;
    assert_eq!(buffered["type"], "agent_activity");
}

fn team_change(path: &str) -> WorkspaceChange {
    WorkspaceChange {
        path: path.to_string(),
        kind: WorkspaceChangeKind::Modified,
    }
}

/// Replace what the socket watches, and wait until the hub has applied it:
/// the socket handles a client's messages in order, so the answer to a
/// `ping` sent after the request means the request has taken effect.
async fn watch_team(socket: &mut ClientSocket, prefixes: Value) {
    send_client(
        socket,
        &json!({ "type": "watch_team", "prefixes": prefixes }),
    )
    .await;
    send_client(socket, &json!({ "type": "ping" })).await;
    assert_eq!(next_frame(socket).await, json!({ "type": "pong" }));
}

/// Publish one batch of team `changes` on the team bus.
async fn publish_team_changes(h: &Harness, changes: &[&str]) {
    let batch: Vec<WorkspaceChange> = changes.iter().map(|p| team_change(p)).collect();
    h.team_bus
        .publisher()
        .publish(topics::Workspace, WorkspaceEvent::Changed(batch.into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn watched_team_paths_are_forwarded_and_others_are_not() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    watch_team(&mut socket, json!(["team/wiki"])).await;
    publish_team_changes(&h, &["team/wiki/a.md", "team/skills/s.md", "memory/m.md"]).await;
    assert_eq!(
        next_frame(&mut socket).await,
        json!({
            "type": "workspace_changed",
            "changes": [{ "path": "team/wiki/a.md", "kind": "modified" }],
        })
    );

    // Watching nothing stops the frames. The wiki change below is followed
    // on the same feed by a skills change the next watch forwards; the feed
    // keeps its order, so a forwarded wiki frame would arrive first. Neither
    // watch takes the wiki path, so the order of the watch and the change
    // doesn't matter.
    watch_team(&mut socket, json!([])).await;
    publish_team_changes(&h, &["team/wiki/a.md"]).await;
    watch_team(&mut socket, json!(["team/skills"])).await;
    publish_team_changes(&h, &["team/skills/s.md"]).await;
    assert_eq!(
        next_frame(&mut socket).await,
        json!({
            "type": "workspace_changed",
            "changes": [{ "path": "team/skills/s.md", "kind": "modified" }],
        }),
        "no frame for the wiki change once nothing was watched"
    );
}

#[tokio::test]
async fn a_watch_outside_team_is_refused_visibly() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    send_client(
        &mut socket,
        &json!({ "type": "watch_team", "prefixes": ["wiki"] }),
    )
    .await;
    let refusal = next_frame(&mut socket).await;
    assert_eq!(refusal["type"], "notice");
    assert_eq!(refusal["level"], "warn");
    assert!(refusal["message"].as_str().unwrap().contains("team/"));

    send_client(&mut socket, &json!({ "type": "nonsense" })).await;
    let unreadable = next_frame(&mut socket).await;
    assert_eq!(unreadable["type"], "notice");
}

#[tokio::test]
async fn watching_while_live_updates_are_off_says_so() {
    let h = Harness::new();
    h.health_tx.send_replace(WatchHealth::Off);
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");

    send_client(
        &mut socket,
        &json!({ "type": "watch_team", "prefixes": ["team"] }),
    )
    .await;
    let unavailable = next_frame(&mut socket).await;
    assert_eq!(unavailable["type"], "workspace_watch_unavailable");
}

#[tokio::test]
async fn a_resync_reaches_a_watching_client() {
    let h = Harness::new();
    let addr = h.serve().await;
    let mut socket = connect_hub(addr).await;
    assert_eq!(next_frame(&mut socket).await["type"], "agents_snapshot");
    watch_team(&mut socket, json!(["team"])).await;

    h.team_bus
        .publisher()
        .publish(
            topics::Workspace,
            WorkspaceEvent::Resync(residuum_bus::workspace_change::WorkspaceResyncReason::Overflow),
        )
        .await
        .unwrap();
    assert_eq!(
        next_frame(&mut socket).await,
        json!({ "type": "workspace_resync", "reason": "overflow" })
    );
}
