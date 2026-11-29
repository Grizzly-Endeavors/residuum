//! Services the hub builds once and passes into every agent it hosts.
//!
//! An agent depends on no process-wide mutable state: everything it reads
//! from the hub arrives here, as an explicit handle. Each field is either
//! cheap to clone (an `Arc`, a channel end) or a handle that is already
//! shared by construction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use tokio::sync::{Mutex, Semaphore, mpsc, watch};
use tracing::Instrument as _;

use crate::push::PushService;
use crate::update::SharedUpdateStatus;
use crate::uploads::UploadStore;
use residuum_a2a::SharedA2aKeys;
use residuum_a2a::client::A2aAgentEntry;
use residuum_bus::BusHandle;
use residuum_checkpoints::SharedCheckpointRepos;
use residuum_config::agent_keys::SharedAgentKeys;
use residuum_config::paths::TeamPaths;
use residuum_config::{HubConfig, HubPaths};
use residuum_core::util::FatalError;
use residuum_inference::EmbeddingProvider;
use residuum_inference::system_one::SystemOneService;
use residuum_memory::team_wiki::TeamWikiIndex;
use residuum_net::tunnel::TunnelStatus;
use residuum_tracing_service::TracingService;
use residuum_workspace::team_files::TeamWriteCoordinator;
use residuum_workspace::watch::WatchHealth;

/// The hub-level controls an agent's HTTP routes drive: the update status
/// and the requests to restart or shut down the whole process.
#[derive(Clone)]
pub struct HubControl {
    /// The running build. Every report of the running version reads it from
    /// here.
    pub build: residuum_core::build_info::BuildInfo,
    /// Latest result of the periodic version check.
    pub update_status: SharedUpdateStatus,
    /// Asks the hub to stop every agent and relaunch the binary.
    pub restart_tx: mpsc::Sender<()>,
    /// Asks the hub to stop every agent and exit.
    pub shutdown_tx: mpsc::Sender<()>,
}

impl HubControl {
    /// The controls of the running `build`, with a fresh update status for
    /// its version.
    pub(crate) fn new(
        build: residuum_core::build_info::BuildInfo,
        restart_tx: mpsc::Sender<()>,
        shutdown_tx: mpsc::Sender<()>,
    ) -> Self {
        Self {
            build,
            update_status: crate::update::shared_update_status(build.version),
            restart_tx,
            shutdown_tx,
        }
    }
}

/// The hub's one change feed over the team directory.
///
/// It publishes `WorkspaceEvent`s on `topics::Workspace` of its own bus, with
/// paths under the `team/` prefix. The hub WebSocket, every agent's
/// WebSocket (for clients watching `team/...`), and every agent's artifact
/// reload watcher read it, so a change to a team file is watched once no
/// matter how many agents are running.
///
/// The hub also watches the team workbench itself, from this feed, and
/// publishes a `WorkbenchEvent` on `topics::Workbench` of the same bus for
/// every artifact added, changed or removed. The hub WebSocket sends them as
/// artifact events, which therefore reach clients with no agent running.
pub struct TeamChangeFeed {
    /// The bus the feed publishes on.
    pub bus: BusHandle,
    /// Whether the feed is running, so a client that starts watching can be
    /// told when live updates are off.
    pub health: watch::Receiver<WatchHealth>,
    task: tokio::task::JoinHandle<()>,
    /// The hub's artifact watcher; `None` when it couldn't subscribe to the
    /// feed, which was logged.
    workbench_task: Option<tokio::task::JoinHandle<()>>,
}

impl TeamChangeFeed {
    /// Start the feed over `team_root`, creating the directory if it is
    /// missing so the watcher has something to watch.
    pub(crate) async fn start(team_root: PathBuf) -> Self {
        if let Err(e) = tokio::fs::create_dir_all(&team_root).await {
            tracing::warn!(error = %e, path = %team_root.display(), "failed to create the team directory; changes to team files may not appear live");
        }
        // The feed serves every agent, so the log lines of its broker and
        // watcher belong to the hub's team feed, not to any one agent.
        let span = tracing::info_span!("team_feed");
        let bus = span.in_scope(residuum_bus::spawn_broker);
        let (health_tx, health) = watch::channel(WatchHealth::Starting);
        // Subscribed before the feed starts, so no batch goes unseen.
        let workbench_task = crate::workbench_watcher::spawn_workbench_watcher(
            TeamPaths::new(team_root.clone()).workbench_dir(),
            &bus,
            bus.publisher(),
        )
        .instrument(span.clone())
        .await
        .inspect_err(|e| {
            tracing::warn!(error = %e, "failed to subscribe the hub's artifact watcher to the team change feed; artifact lists won't update on their own");
        })
        .ok();
        let task = span.in_scope(|| {
            residuum_workspace::watch::spawn_change_feed(
                team_root,
                Some(residuum_workspace::team_files::TEAM_PREFIX),
                bus.publisher(),
                health_tx,
            )
        });
        Self {
            bus,
            health,
            task,
            workbench_task,
        }
    }

    /// A feed that watches nothing, for tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn idle() -> Self {
        Self {
            bus: residuum_bus::spawn_broker(),
            health: watch::channel(WatchHealth::Native).1,
            task: tokio::spawn(std::future::ready(())),
            workbench_task: None,
        }
    }
}

impl Drop for TeamChangeFeed {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(task) = &self.workbench_task {
            task.abort();
        }
    }
}

/// Shared services handed to every agent's runtime.
#[derive(Clone)]
pub struct HubServices {
    /// The residuum root (`~/.residuum`): parent of `hub/`, `team/` and
    /// every agent directory.
    pub root: PathBuf,
    /// The hub's own directory (`~/.residuum/hub`).
    pub hub_dir: PathBuf,
    /// Coordinates writes to the team directory across all agents and the
    /// web API. Each agent takes its own view with
    /// [`TeamWriteCoordinator::view_for_agent`].
    pub team: TeamWriteCoordinator,
    /// The team wiki's search index. Opened once; every agent's searcher
    /// holds a clone of this handle.
    pub team_wiki: Arc<TeamWikiIndex>,
    /// Hub-wide budget for concurrently running session turns, sized by the
    /// hub's `[background] max_concurrent` and shared by every agent's
    /// session runtime.
    pub session_budget: Arc<Semaphore>,
    /// Status of the relay tunnel.
    pub tunnel_status_rx: watch::Receiver<TunnelStatus>,
    /// The shared agent-key store (credentials injected into commands and
    /// MCP servers).
    pub agent_keys: SharedAgentKeys,
    /// The shared store of A2A caller keys.
    pub a2a_keys: SharedA2aKeys,
    /// Trace export, bug reports, and the span buffer.
    pub tracing_service: Arc<TracingService>,
    /// The team and hub-config checkpoint repositories every agent's
    /// checkpoint engine records into.
    pub checkpoints: Arc<SharedCheckpointRepos>,
    /// Serializes writes to the secret store, which every agent's settings
    /// routes share.
    pub secret_lock: Arc<Mutex<()>>,
    /// Update and process-control handles.
    pub control: HubControl,
    /// Whether the workbench artifacts listener is running, and on which port.
    pub workbench_serving: residuum_net::workbench::WorkbenchServing,
    /// The one change feed over the team directory.
    pub team_feed: Arc<TeamChangeFeed>,
    /// Feeds relay-discovered sibling instances to every registered agent's
    /// A2A client hub. Each agent registers at start and unregisters at stop.
    pub sibling_fanout: Arc<residuum_a2a::SiblingFanout>,
    /// Carries `agent:` messages between the running agents. Each agent
    /// registers its messenger at start and unregisters at stop.
    pub team_router: Arc<residuum_background::team::TeamRouter>,
    /// The agent host, for agent tools that create or delete teammates. The
    /// host binds itself when it is built.
    pub directory: residuum_background::team::DirectoryHandle,
    /// The agent host as every agent's mailbox, for the agents' mail-aware
    /// inbox tools. The host binds itself when it is built.
    pub mailboxes: residuum_workspace::inbox::mail::MailboxDirectoryHandle,
    /// Web Push: registered devices and delivery. Triggers send through it.
    pub push: Arc<PushService>,
    /// The System 1 (decision model) client every agent shares, with its
    /// health. Rebuilt in place when `[system_one]` changes.
    pub system_one: Arc<SystemOneService>,
    /// Which browsers may reach this install through Residuum Cloud. The
    /// main router and the workbench listener share it.
    pub pairing: residuum_net::pairing::DevicePairing,
    /// Remote access over the secure tunnel: its status and actions. The
    /// tunnel task installs the running manager into it.
    pub remote_access: residuum_net::remote_access::slot::RemoteAccessSlot,
    /// The staged uploads, shared by the hub routes and every send that
    /// consumes one.
    pub uploads: UploadStore,
    /// Remote A2A client hub shared by Meeting Rooms: sibling hubs (fed by
    /// `sibling_fanout`) and the agents configured in `a2a.json`. Its own
    /// registry, separate from each agent's, so a room seat never depends on
    /// which agent happened to register a remote.
    pub rooms_a2a: Arc<residuum_a2a::A2aClientHub>,
    /// The last successfully parsed entries of every `a2a.json` that feeds
    /// `rooms_a2a`, per file. A file that later fails to parse keeps its seats
    /// listed from here until it parses again.
    rooms_a2a_sources: Arc<StdMutex<RoomsA2aSources>>,
    /// Multi-agent meeting room coordinator and store (`<hub_dir>/rooms`):
    /// local hub seats plus the `rooms_a2a` remote seats.
    pub rooms: Arc<residuum_rooms::RoomService>,
}

impl HubServices {
    /// Build the shared services for the hub rooted at `root`.
    ///
    /// `team_embedding` is the provider that embeds team wiki pages; `None`
    /// leaves wiki search text-only.
    ///
    /// # Errors
    /// Returns `FatalError` if the team wiki index or the shared checkpoint
    /// repositories cannot be opened.
    pub async fn open(
        root: &Path,
        hub: &HubConfig,
        tunnel_status_rx: watch::Receiver<TunnelStatus>,
        control: HubControl,
        workbench_serving: residuum_net::workbench::WorkbenchServing,
        pairing: residuum_net::pairing::DevicePairing,
        team_embedding: Option<Arc<dyn EmbeddingProvider>>,
    ) -> Result<Self, FatalError> {
        let hub_dir = hub.config_dir.clone();
        let team_paths = TeamPaths::new(residuum_config::paths::team_dir(root));
        let team = TeamWriteCoordinator::new(&team_paths);
        let team_wiki = TeamWikiIndex::open(&team_paths, team_embedding)
            .await
            .map_err(|e| FatalError::Gateway(format!("failed to open the team wiki index: {e}")))?;
        let agent_keys = residuum_config::agent_keys::AgentKeys::new_shared(&hub_dir);
        let tracing_service = Arc::new(
            TracingService::new(
                hub.tracing.clone(),
                residuum_core::util::telemetry::span_buffer(),
            )
            .with_agent_keys(Arc::clone(&agent_keys)),
        );
        let checkpoints_dir = HubPaths::new(&hub_dir).checkpoints_dir();
        let checkpoints = SharedCheckpointRepos::open(&hub_dir, &team_paths, &checkpoints_dir)
            .map_err(|e| {
                FatalError::Config(format!(
                    "failed to open checkpoint repositories at {}: {e}",
                    checkpoints_dir.display()
                ))
            })?;
        let team_feed = Arc::new(TeamChangeFeed::start(team_paths.root().to_path_buf()).await);
        let directory = residuum_background::team::DirectoryHandle::unbound();
        let remote_access = residuum_net::remote_access::slot::RemoteAccessSlot::new(&hub_dir);
        let uploads = UploadStore::open(&hub_dir).map_err(|e| {
            FatalError::Config(format!(
                "failed to open the upload store under {}: {e}",
                hub_dir.display()
            ))
        })?;
        if let Err(err) = uploads.prune(chrono::Utc::now()).await {
            tracing::warn!(error = %err, "failed to prune expired staged uploads at startup");
        }
        let sibling_fanout = residuum_a2a::SiblingFanout::new_shared();
        residuum_a2a::spawn_sibling_discovery(
            Arc::clone(&sibling_fanout),
            remote_access.discovery_receiver(),
        );
        let system_one = SystemOneService::new(hub.system_one.as_ref());
        // Created here, bound to the directory once agents are hosted below:
        // the room service only needs to look mailboxes up by agent name.
        let mailboxes = residuum_workspace::inbox::mail::MailboxDirectoryHandle::unbound();
        let (rooms_a2a, rooms) = Self::open_rooms(
            &hub_dir,
            &system_one,
            &team,
            mailboxes.clone(),
            &sibling_fanout,
        )
        .await?;
        let services = Self {
            root: root.to_path_buf(),
            a2a_keys: residuum_a2a::A2aKeys::new_shared(&hub_dir),
            push: PushService::new(&hub_dir, hub.push.contact.as_deref()),
            system_one,
            hub_dir,
            team,
            team_wiki,
            session_budget: Arc::new(Semaphore::new(hub.background.max_concurrent)),
            tunnel_status_rx,
            agent_keys,
            tracing_service,
            checkpoints,
            secret_lock: Arc::new(Mutex::new(())),
            control,
            workbench_serving,
            team_feed,
            sibling_fanout,
            team_router: residuum_background::team::TeamRouter::new_shared(directory.clone()),
            directory,
            mailboxes,
            pairing,
            remote_access,
            uploads,
            rooms_a2a,
            rooms_a2a_sources: Arc::new(StdMutex::new(RoomsA2aSources::new())),
            rooms,
        };
        // An `a2a.json` that names agents is read once here; later changes
        // arrive through each agent's config reload.
        services.sync_rooms_a2a().await;
        Ok(services)
    }

    /// Open Meeting Rooms under `hub_dir`: the room store, and the
    /// remote-agent registry the room service's seats are served from.
    ///
    /// That registry learns sibling hubs the way every agent's does (the
    /// fanout), keeps its cards current on its own schedule, and is held by
    /// the fanout and the returned services together, so its refresher lives
    /// exactly as long as they do. Remote replies' attachments persist under
    /// the store's root.
    async fn open_rooms(
        hub_dir: &Path,
        system_one: &Arc<SystemOneService>,
        team: &TeamWriteCoordinator,
        mailboxes: residuum_workspace::inbox::mail::MailboxDirectoryHandle,
        sibling_fanout: &residuum_a2a::SiblingFanout,
    ) -> Result<
        (
            Arc<residuum_a2a::A2aClientHub>,
            Arc<residuum_rooms::RoomService>,
        ),
        FatalError,
    > {
        let rooms_a2a = residuum_a2a::A2aClientHub::new_shared();
        sibling_fanout
            .register("__hub_rooms__", Arc::clone(&rooms_a2a))
            .await;
        rooms_a2a.spawn_background_refresh();
        let rooms_root = hub_dir.join("rooms");
        let room_store = residuum_rooms::RoomStore::open(rooms_root.clone())
            .await
            .map_err(|e| {
                FatalError::Config(format!(
                    "failed to open the room store under {}: {e}",
                    hub_dir.display()
                ))
            })?;
        let rooms = residuum_rooms::RoomService::new(
            room_store,
            Arc::clone(system_one),
            team.clone(),
            Arc::new(mailboxes),
        )
        .await
        .map_err(|e| {
            FatalError::Config(format!(
                "failed to start the room service under {}: {e}",
                hub_dir.display()
            ))
        })?
        .with_remote_driver(Arc::new(residuum_rooms::A2aRoomDriver::new(
            Arc::clone(&rooms_a2a),
            rooms_root,
        )));
        for err in rooms.load_errors() {
            tracing::warn!(
                room_id = %err.room_id,
                error = %err.error,
                "a room record could not be loaded; it is skipped"
            );
        }
        Ok((rooms_a2a, rooms))
    }

    /// Bring the rooms' configured external A2A agents in line with
    /// `<hub_dir>/a2a.json` and every local agent's `config/a2a.json`, the
    /// same sources each agent's own client hub reads. Sibling hubs are left
    /// alone: only the fanout changes those. A file that is missing is empty;
    /// one that cannot be read or parsed is skipped with a warning and its
    /// last successfully parsed entries stand.
    pub async fn sync_rooms_a2a(&self) {
        let snapshot = match self.agent_keys.snapshot().await {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "skipping the rooms A2A config sync: agent key store unavailable"
                );
                return;
            }
        };
        // The cache lock is released before anything is awaited.
        let desired = {
            let mut sources = self
                .rooms_a2a_sources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sync_rooms_a2a_sources(&self.hub_dir, &self.root, &snapshot.store, &mut sources)
        };
        for collision in &desired.collisions {
            tracing::warn!(
                agent = %collision.agent,
                kept = %collision.kept.display(),
                replaced = %collision.replaced.display(),
                "two a2a.json files define the same external agent with different urls or headers for rooms; the agent's own file wins"
            );
        }
        self.rooms_a2a.set_config_agents(desired.agents).await;
    }

    /// Shared services over a throwaway hub rooted at `root`, with a
    /// disconnected tunnel and a text-only team wiki, for tests.
    ///
    /// # Panics
    /// When the services cannot be opened under `root`.
    #[cfg(any(test, feature = "test-support"))]
    #[expect(
        clippy::unwrap_used,
        reason = "test-support helper: services that cannot be opened fail the test that asked for them"
    )]
    pub async fn for_tests(root: &Path, hub: &HubConfig) -> Self {
        let (_status_tx, tunnel_status_rx) = watch::channel(TunnelStatus::Disconnected);
        let (restart_tx, _restart_rx) = mpsc::channel(1);
        let (shutdown_tx, _shutdown_rx) = mpsc::channel(1);
        Self::open(
            root,
            hub,
            tunnel_status_rx,
            HubControl::new(
                residuum_core::testing::HARNESS_BUILD,
                restart_tx,
                shutdown_tx,
            ),
            residuum_net::workbench::WorkbenchServing::Unavailable {
                reason: "not started in tests".to_string(),
            },
            residuum_net::pairing::DevicePairing::open(&hub.config_dir),
            None,
        )
        .await
        .unwrap()
    }
}

/// The last successfully parsed entries of each `a2a.json` feeding the rooms'
/// A2A client hub, keyed by file.
#[derive(Debug, Default)]
struct RoomsA2aSources {
    per_file: HashMap<PathBuf, HashMap<String, A2aAgentEntry>>,
}

impl RoomsA2aSources {
    fn new() -> Self {
        Self::default()
    }
}

/// One `a2a.json` claiming an external agent another file already defines
/// with a different URL or headers: the later file wins, the other seat is
/// silently replaced, so it is reported for a warning.
#[derive(Debug, PartialEq, Eq)]
struct RoomsA2aCollision {
    agent: String,
    kept: PathBuf,
    replaced: PathBuf,
}

/// What the rooms' A2A client hub should carry after a sync, and which
/// file each agent came from (for collision reports).
#[derive(Debug, Default)]
struct RoomsA2aDesired {
    agents: HashMap<String, A2aAgentEntry>,
    origins: HashMap<String, PathBuf>,
    collisions: Vec<RoomsA2aCollision>,
}

/// Read every `a2a.json` the rooms' remote seats come from (the hub's own,
/// then each local agent's, in name order) and merge them. `sources` keeps
/// the last good parse per file: a file that fails to parse contributes its
/// cached entries instead of none, a valid one replaces them, and files of
/// agents that no longer exist are dropped. Missing files are empty.
fn sync_rooms_a2a_sources(
    hub_dir: &Path,
    root: &Path,
    agent_keys: &residuum_config::agent_keys::AgentKeyStore,
    sources: &mut RoomsA2aSources,
) -> RoomsA2aDesired {
    let agent_names = residuum_config::discover_agents(root).unwrap_or_default();
    let mut files: Vec<(PathBuf, Option<String>)> = vec![(hub_dir.join("a2a.json"), None)];
    files.extend(agent_names.iter().map(|name| {
        (
            residuum_config::WorkspaceLayout::new(residuum_config::paths::agent_dir(root, name))
                .a2a_agents_json(),
            Some(name.clone()),
        )
    }));
    let live: Vec<&PathBuf> = files.iter().map(|(path, _)| path).collect();
    sources.per_file.retain(|path, _| live.contains(&path));

    let mut desired = RoomsA2aDesired::default();
    for (path, agent) in files {
        match residuum_a2a::client::load_a2a_agents_map(&path, agent_keys) {
            Ok(map) => {
                // A missing or empty file has nothing worth keeping for a
                // later broken parse.
                if map.is_empty() {
                    sources.per_file.remove(&path);
                } else {
                    sources.per_file.insert(path.clone(), map);
                }
            }
            Err(err) => tracing::warn!(
                agent = agent.as_deref().unwrap_or("hub"),
                error = %err,
                path = %path.display(),
                "failed to read an a2a.json for rooms; keeping its last successfully parsed agents"
            ),
        }
        let Some(entries) = sources.per_file.get(&path) else {
            continue;
        };
        for (name, entry) in entries {
            if let Some(prev) = desired.agents.get(name)
                && (prev.url != entry.url || prev.headers != entry.headers)
            {
                desired.collisions.push(RoomsA2aCollision {
                    agent: name.clone(),
                    kept: path.clone(),
                    replaced: desired.origins.get(name).cloned().unwrap_or_default(),
                });
            }
            desired.origins.insert(name.clone(), path.clone());
            desired.agents.insert(name.clone(), entry.clone());
        }
    }
    desired
}

#[cfg(test)]
mod rooms_a2a_sync_tests {
    use super::*;

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    /// A hub dir and one local agent (`vex`) with a `config/a2a.json`.
    fn install(root: &Path) -> (PathBuf, PathBuf) {
        let hub_dir = root.join("hub");
        std::fs::create_dir_all(&hub_dir).unwrap();
        let agent = residuum_config::paths::agent_dir(root, "vex");
        write(&agent.join("config/config.toml"), "");
        let a2a_json = agent.join("config/a2a.json");
        write(
            &a2a_json,
            r#"{"agents":{"partner":{"url":"http://127.0.0.1:9/"}}}"#,
        );
        (hub_dir, a2a_json)
    }

    async fn keys(root: &Path) -> Arc<residuum_config::agent_keys::AgentKeysSnapshot> {
        residuum_config::agent_keys::AgentKeys::new_shared(root.join("keys"))
            .snapshot()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rooms_a2a_sync_keeps_the_last_good_entries_when_an_agents_file_breaks() {
        let root = tempfile::tempdir().unwrap();
        let (hub_dir, a2a_json) = install(root.path());
        let snapshot = keys(root.path()).await;
        let mut cache = RoomsA2aSources::new();

        let first = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert_eq!(
            first.agents.len(),
            1,
            "the partner loads: {:?}",
            first.agents
        );
        assert_eq!(first.collisions.len(), 0, "{:?}", first.collisions);

        // The agent's file becomes invalid JSON: its seat must not vanish.
        write(&a2a_json, "{ this is not json");
        let broken = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert_eq!(
            broken.agents.get("partner").map(|e| e.url.as_str()),
            Some("http://127.0.0.1:9/"),
            "a file that fails to parse keeps its previously loaded entries"
        );

        // A valid rewrite replaces the cached entries.
        write(
            &a2a_json,
            r#"{"agents":{"other":{"url":"http://127.0.0.1:10/"}}}"#,
        );
        let rewritten = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert_eq!(rewritten.agents.len(), 1);
        assert!(rewritten.agents.contains_key("other"));
        assert!(!rewritten.agents.contains_key("partner"));

        // A removed file is empty, and goes back to keeping "nothing" cached.
        std::fs::remove_file(&a2a_json).unwrap();
        let removed = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert!(removed.agents.is_empty(), "{:?}", removed.agents);

        // An agent directory that disappears takes its cached entries with it.
        write(
            &a2a_json,
            r#"{"agents":{"partner":{"url":"http://127.0.0.1:9/"}}}"#,
        );
        let _ = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        std::fs::remove_dir_all(residuum_config::paths::agent_dir(root.path(), "vex")).unwrap();
        let pruned = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert!(pruned.agents.is_empty(), "{:?}", pruned.agents);
        assert!(
            cache.per_file.is_empty(),
            "no stale source file lingers in the cache: {cache:?}"
        );
    }

    #[tokio::test]
    async fn rooms_a2a_sync_reports_external_agents_claimed_twice_with_different_targets() {
        let root = tempfile::tempdir().unwrap();
        let (hub_dir, a2a_json) = install(root.path());
        write(
            &hub_dir.join("a2a.json"),
            r#"{"agents":{"partner":{"url":"http://127.0.0.1:1/"},"shared":{"url":"http://127.0.0.1:2/"}}}"#,
        );
        let snapshot = keys(root.path()).await;

        // Same name, different URL: a collision, and the agent's file (read
        // after the hub's) wins.
        let mut cache = RoomsA2aSources::new();
        let desired = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert_eq!(desired.collisions.len(), 1, "{:?}", desired.collisions);
        let collision = desired.collisions.first().unwrap();
        assert_eq!(collision.agent, "partner");
        assert_eq!(
            desired.agents.get("partner").map(|e| e.url.as_str()),
            Some("http://127.0.0.1:9/")
        );
        assert_eq!(desired.agents.len(), 2, "shared is unaffected");

        // Same name and same URL: no collision.
        write(
            &a2a_json,
            r#"{"agents":{"shared":{"url":"http://127.0.0.1:2/"}}}"#,
        );
        let same = sync_rooms_a2a_sources(&hub_dir, root.path(), &snapshot.store, &mut cache);
        assert!(same.collisions.is_empty(), "{:?}", same.collisions);
        assert_eq!(same.agents.len(), 2);
    }
}
