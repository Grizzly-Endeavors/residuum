//! Validated runtime configuration structs for each subsystem.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::RetryConfig;

use super::constants::{
    DEFAULT_AGENT_MODIFY_CHANNELS, DEFAULT_AGENT_MODIFY_MCP, DEFAULT_EPISODE_SKIP_TOKEN_FLOOR,
    DEFAULT_FEEDBACK_ENDPOINT, DEFAULT_GATEWAY_BIND, DEFAULT_GATEWAY_PORT, DEFAULT_HOP_HARD_LIMIT,
    DEFAULT_HOP_SOFT_LIMIT, DEFAULT_IDLE_TIMEOUT_ARTIFACT_MINUTES,
    DEFAULT_IDLE_TIMEOUT_EXTERNAL_MINUTES, DEFAULT_IDLE_TIMEOUT_MINUTES,
    DEFAULT_IDLE_TIMEOUT_SCHEDULED_MINUTES, DEFAULT_IDLE_TIMEOUT_SPAWNED_MINUTES,
    DEFAULT_LEARNING_COOLDOWN_MINUTES, DEFAULT_LEARNING_NUDGE_AFTER_TURNS,
    DEFAULT_MAX_CONCURRENT_BACKGROUND, DEFAULT_OBSERVER_COOLDOWN_SECS,
    DEFAULT_OBSERVER_FAILURE_ALERT_AFTER, DEFAULT_OBSERVER_FORCE_THRESHOLD,
    DEFAULT_OBSERVER_THRESHOLD, DEFAULT_REFLECTOR_THRESHOLD, DEFAULT_REPEAT_CALL_STEER_AFTER,
    DEFAULT_REPEAT_CALL_STOP_AFTER, DEFAULT_SEARCH_CANDIDATE_MULTIPLIER, DEFAULT_SEARCH_MIN_SCORE,
    DEFAULT_SEARCH_TEMPORAL_DECAY, DEFAULT_SEARCH_TEMPORAL_DECAY_HALF_LIFE_DAYS,
    DEFAULT_SEARCH_TEXT_WEIGHT, DEFAULT_SEARCH_VECTOR_WEIGHT, DEFAULT_SUBAGENT_DEPTH_CAP,
    DEFAULT_SUBCONSCIOUS_EVERY_N_ITERATIONS, DEFAULT_SUBCONSCIOUS_MAX_TRANSCRIPT_TOKENS,
    WEB_UI_ENDPOINT,
};
use super::provider::ProviderSpec;

/// Validated gateway configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayConfig {
    /// Address to bind the WebSocket server to.
    pub bind: String,
    /// Port for the WebSocket server.
    pub port: u16,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            bind: DEFAULT_GATEWAY_BIND.to_string(),
            port: DEFAULT_GATEWAY_PORT,
        }
    }
}

impl GatewayConfig {
    /// The full socket address string (e.g. `"127.0.0.1:7700"`).
    #[must_use]
    pub fn addr(&self) -> String {
        format!("{}:{}", self.bind, self.port)
    }
}

/// Validated memory subsystem configuration (thresholds only).
///
/// Provider assignments for observer/reflector are on `Config` directly.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryConfig {
    /// Token threshold before the observer fires.
    pub observer_threshold_tokens: usize,
    /// Token threshold before the reflector compresses, estimated on the observation log as the main prompt displays it.
    pub reflector_threshold_tokens: usize,
    /// Cooldown period in seconds after the soft threshold is crossed.
    pub observer_cooldown_secs: u64,
    /// Token threshold that forces immediate observation (bypasses cooldown).
    pub observer_force_threshold_tokens: usize,
    /// Consecutive automatic observer failures after which the owner and the agent are alerted.
    pub observer_failure_alert_after: u32,
    /// Hybrid search configuration.
    pub search: SearchConfig,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            observer_threshold_tokens: DEFAULT_OBSERVER_THRESHOLD,
            reflector_threshold_tokens: DEFAULT_REFLECTOR_THRESHOLD,
            observer_cooldown_secs: DEFAULT_OBSERVER_COOLDOWN_SECS,
            observer_force_threshold_tokens: DEFAULT_OBSERVER_FORCE_THRESHOLD,
            observer_failure_alert_after: DEFAULT_OBSERVER_FAILURE_ALERT_AFTER,
            search: SearchConfig::default(),
        }
    }
}

/// Validated hybrid search configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchConfig {
    /// Weight for vector similarity scores in hybrid merge; sums to 1.0 with `text_weight`.
    pub vector_weight: f64,
    /// Weight for BM25 text scores in hybrid merge; sums to 1.0 with `vector_weight`.
    pub text_weight: f64,
    /// Minimum hybrid score threshold for results.
    pub min_score: f64,
    /// Multiplier on limit for candidate retrieval before merge.
    pub candidate_multiplier: usize,
    /// Whether temporal decay is enabled (default: false).
    pub temporal_decay: bool,
    /// Half-life in days for temporal decay (default: 30.0).
    pub temporal_decay_half_life_days: f64,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            vector_weight: DEFAULT_SEARCH_VECTOR_WEIGHT,
            text_weight: DEFAULT_SEARCH_TEXT_WEIGHT,
            min_score: DEFAULT_SEARCH_MIN_SCORE,
            candidate_multiplier: DEFAULT_SEARCH_CANDIDATE_MULTIPLIER,
            temporal_decay: DEFAULT_SEARCH_TEMPORAL_DECAY,
            temporal_decay_half_life_days: DEFAULT_SEARCH_TEMPORAL_DECAY_HALF_LIFE_DAYS,
        }
    }
}

/// Validated cloud tunnel configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudConfig {
    /// Relay server WebSocket URL.
    pub relay_url: String,
    /// Authentication token.
    pub token: String,
    /// Settings for end-to-end encrypted remote access.
    pub remote: RemoteAccessSettings,
}

/// Production Let's Encrypt directory.
pub const ACME_PRODUCTION_DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";

/// Let's Encrypt staging directory.
pub const ACME_STAGING_DIRECTORY: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";

/// Validated settings for end-to-end encrypted remote access (`[cloud]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAccessSettings {
    /// Domain the relay serves hosts under; every host name is derived from
    /// it and the stored user and slug.
    pub base_domain: String,
    /// ACME directory certificates are ordered from.
    pub acme_directory: String,
    /// Extra PEM root the ACME directory's TLS certificate may chain to, for
    /// a private test CA.
    pub acme_root_ca: Option<std::path::PathBuf>,
    /// Base URL of the pin service.
    pub pin_service_url: String,
    /// Public DNS resolver used to see which CAA records the world sees.
    pub caa_resolver: std::net::SocketAddr,
}

impl Default for RemoteAccessSettings {
    fn default() -> Self {
        Self {
            base_domain: "agent-residuum.com".to_string(),
            acme_directory: ACME_PRODUCTION_DIRECTORY.to_string(),
            acme_root_ca: None,
            pin_service_url: "https://pins.agent-residuum.com".to_string(),
            caa_resolver: std::net::SocketAddr::from(([1, 1, 1, 1], 53)),
        }
    }
}

/// Validated Discord bot configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscordConfig {
    /// Bot token for the Discord API.
    pub token: String,
    /// Whether people other than the owner can talk to the agent.
    pub respond_to_others: bool,
    /// How many earlier unmentioned server messages to hand the agent on @mention.
    pub context_messages: usize,
    /// Whether text the agent writes before a tool call goes to the chat as
    /// its own message. Off: the chat gets only each turn's final reply.
    pub deliver_intermediate: bool,
}

impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordConfig")
            .field("token", &"[redacted]")
            .field("respond_to_others", &self.respond_to_others)
            .field("context_messages", &self.context_messages)
            .field("deliver_intermediate", &self.deliver_intermediate)
            .finish()
    }
}

/// Validated Telegram bot configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct TelegramConfig {
    /// Bot token for the Telegram API.
    pub token: String,
    /// Whether people other than the owner can talk to the agent.
    pub respond_to_others: bool,
    /// How many earlier unmentioned group messages to hand the agent when addressed.
    pub context_messages: usize,
    /// Whether text the agent writes before a tool call goes to the chat as
    /// its own message. Off: the chat gets only each turn's final reply.
    pub deliver_intermediate: bool,
}

impl std::fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramConfig")
            .field("token", &"[redacted]")
            .field("respond_to_others", &self.respond_to_others)
            .field("context_messages", &self.context_messages)
            .field("deliver_intermediate", &self.deliver_intermediate)
            .finish()
    }
}

/// Validated Microsoft Teams bot configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct TeamsConfig {
    /// Bot (Entra app) ID; the audience of inbound tokens.
    pub app_id: String,
    /// Client secret used to obtain outbound Bot Connector tokens.
    pub app_password: String,
    /// Directory (tenant) ID; inbound activities from other tenants are rejected.
    pub tenant_id: String,
    /// Whether people other than the owner can talk to the agent.
    pub respond_to_others: bool,
    /// How many earlier group chat / channel messages to hand the agent on @mention.
    pub context_messages: usize,
    /// Whether text the agent writes before a tool call goes to the chat as
    /// its own message. Off: the chat gets only each turn's final reply.
    pub deliver_intermediate: bool,
    /// Port for the dedicated messaging listener (bound on the gateway's address).
    ///
    /// Kept separate from the gateway port so a public tunnel pointed at it
    /// exposes only the signature-checked Teams endpoint, never the config API.
    pub port: u16,
}

impl std::fmt::Debug for TeamsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamsConfig")
            .field("app_id", &self.app_id)
            .field("app_password", &"[redacted]")
            .field("tenant_id", &self.tenant_id)
            .field("respond_to_others", &self.respond_to_others)
            .field("context_messages", &self.context_messages)
            .field("deliver_intermediate", &self.deliver_intermediate)
            .field("port", &self.port)
            .finish()
    }
}

/// Who can reach an A2A-enabled agent without presenting a caller key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum A2aVisibility {
    /// The Agent Card and every route answer unauthenticated requests
    /// (still subject to the auth layer's per-request caller checks for
    /// anything beyond the card).
    #[default]
    Public,
    /// Every route, including the Agent Card, answers a plain 404 to a
    /// caller without a valid key — indistinguishable
    /// from an agent that doesn't exist.
    Private,
}

impl A2aVisibility {
    /// Lowercase label, as stored in config and shown in status output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

impl std::fmt::Display for A2aVisibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validated `Agent2Agent` (A2A) protocol configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct A2aConfig {
    /// Whether the A2A listener runs at all.
    pub enabled: bool,
    /// Port for the dedicated A2A protocol listener (bound on the gateway's address).
    pub port: u16,
    /// Public URL other agents should use to reach this instance's A2A
    /// interfaces, when this instance runs its own tunnel/reverse proxy
    /// rather than relying on the relay's origin.
    pub public_url: Option<String>,
    /// Who may reach this agent without a caller key.
    pub visibility: A2aVisibility,
}

impl Default for A2aConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: super::constants::DEFAULT_A2A_PORT,
            public_url: None,
            visibility: A2aVisibility::default(),
        }
    }
}

/// Routing target for a named webhook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WebhookRouting {
    /// Route to the default inbox.
    #[default]
    Inbox,
    /// Route to a sub-agent running the named skill.
    Agent(String),
}

impl fmt::Display for WebhookRouting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inbox => f.write_str("inbox"),
            Self::Agent(name) => write!(f, "agent:{name}"),
        }
    }
}

impl std::str::FromStr for WebhookRouting {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "inbox" => Ok(Self::Inbox),
            other => match other.strip_prefix("agent:") {
                Some(name) if !name.is_empty() => Ok(Self::Agent(name.to_string())),
                _ => Err(format!(
                    "invalid webhook routing '{s}': must be \"inbox\" or \"agent:<name>\""
                )),
            },
        }
    }
}

/// Payload format for a named webhook.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WebhookFormat {
    /// Parse JSON body and extract specific fields (default).
    #[default]
    Parsed,
    /// Pass the full HTTP body as-is.
    Raw,
}

impl fmt::Display for WebhookFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parsed => f.write_str("parsed"),
            Self::Raw => f.write_str("raw"),
        }
    }
}

impl std::str::FromStr for WebhookFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "parsed" => Ok(Self::Parsed),
            "raw" => Ok(Self::Raw),
            other => Err(format!(
                "invalid webhook format '{other}': must be \"parsed\" or \"raw\""
            )),
        }
    }
}

/// Validated configuration for a single named webhook endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookEntry {
    /// Optional bearer token for authenticating incoming requests.
    pub secret: Option<String>,
    /// Where to route incoming messages.
    pub routing: WebhookRouting,
    /// Payload extraction format.
    pub format: WebhookFormat,
    /// JSON dot-path fields to extract (only used with `Parsed` format).
    pub content_fields: Option<Vec<String>>,
}

/// Which layer a skill was discovered in.
///
/// Layers are searched in the order agent, team, configured; the first skill
/// with a given name wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    /// From the agent's own `skills/` directory.
    Agent,
    /// From the shared `team/skills/` directory.
    Team,
    /// From an extra directory configured in `[skills].dirs`.
    Configured,
}

impl fmt::Display for SkillSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Agent => write!(f, "agent"),
            Self::Team => write!(f, "team"),
            Self::Configured => write!(f, "configured"),
        }
    }
}

/// A directory to scan for skills, tagged with the layer it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDir {
    /// Directory holding one subfolder per skill.
    pub path: PathBuf,
    /// Layer skills found here are attributed to.
    pub source: SkillSource,
}

impl SkillDir {
    /// A directory in the given layer.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, source: SkillSource) -> Self {
        Self {
            path: path.into(),
            source,
        }
    }

    /// The agent's own skills directory.
    #[must_use]
    pub fn agent(path: impl Into<PathBuf>) -> Self {
        Self::new(path, SkillSource::Agent)
    }

    /// The shared team skills directory.
    #[must_use]
    pub fn team(path: impl Into<PathBuf>) -> Self {
        Self::new(path, SkillSource::Team)
    }

    /// A directory from `[skills].dirs`.
    #[must_use]
    pub fn configured(path: impl Into<PathBuf>) -> Self {
        Self::new(path, SkillSource::Configured)
    }
}

/// Validated skills subsystem configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillsConfig {
    /// Directories to scan for skills, in priority order (agent, team,
    /// then configured), each tagged with its layer.
    pub dirs: Vec<SkillDir>,
}

/// Validated runtime tool PATH configuration.
///
/// These directories are prepended to the `PATH` of every child process
/// Residuum spawns (MCP stdio servers and the `exec` tool), so tools become
/// resolvable at runtime without rebuilding the image. Ordered highest
/// precedence first: configured `[tools].path` entries, then the default
/// persistent `~/.residuum/bin`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsConfig {
    /// Directories prepended to child `PATH` (resolved, expanded paths).
    pub dirs: Vec<PathBuf>,
}

impl ToolsConfig {
    /// The effective `PATH` for spawned children: the tool dirs prepended to
    /// the inherited process `PATH`.
    ///
    /// Returns `None` when there are no tool dirs (no override needed).
    /// Uses [`std::env::split_paths`]/[`std::env::join_paths`] so the platform
    /// path separator is handled correctly; returns an `OsString` to avoid a
    /// lossy conversion of non-UTF-8 paths.
    #[must_use]
    pub fn effective_path(&self) -> Option<OsString> {
        if self.dirs.is_empty() {
            return None;
        }
        let mut parts: Vec<PathBuf> = self.dirs.clone();
        if let Some(inherited) = std::env::var_os("PATH") {
            parts.extend(std::env::split_paths(&inherited));
        }
        // join_paths only fails if a path contains the separator char; in that
        // case fall back to no override rather than a malformed PATH.
        std::env::join_paths(parts).ok()
    }
}

/// Shared, reloadable effective `PATH` for spawned children.
///
/// Holds the tool-dir-prepended `PATH` (see [`ToolsConfig::effective_path`]),
/// or `None` when no override applies. Read at spawn time by the `exec` tool and
/// MCP stdio spawner so config reloads take effect without rebuilding registries.
pub type SharedToolsPath = Arc<RwLock<Option<OsString>>>;

/// Give `cmd` the configured tools `PATH`, read live so a config reload
/// applies to the next spawn. Leaves the inherited `PATH` alone when no
/// override is configured.
pub async fn apply_tools_path(cmd: &mut tokio::process::Command, tools_path: &SharedToolsPath) {
    if let Some(path) = tools_path.read().await.as_ref() {
        cmd.env("PATH", path);
    }
}

/// Validated agent ability gates and turn limits.
///
/// Controls what the agent is allowed to modify at runtime, and bounds how
/// long a single turn's tool loop may run.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentAbilitiesConfig {
    /// Whether the agent can add/remove MCP servers.
    pub modify_mcp: bool,
    /// Whether the agent can add/remove notification channels.
    pub modify_channels: bool,
    /// Maximum tool-call iterations a turn may run before it stops itself
    /// gracefully. `None` means unlimited — the user's own Cancel /
    /// `stop_agent` is the intended safety valve for a runaway turn.
    pub max_tool_iterations: Option<usize>,
    /// The main model's context window in tokens. When set, a main-agent
    /// request estimated past 90% of it is sent with its oldest messages left
    /// out instead of being sent whole. `None` means requests are never
    /// trimmed.
    pub context_limit_tokens: Option<usize>,
    /// Guards against a model repeating the exact same tool call over and
    /// over (see [`RepeatCallGuardConfig`]).
    pub repeat_call_guard: RepeatCallGuardConfig,
}

impl Default for AgentAbilitiesConfig {
    fn default() -> Self {
        Self {
            modify_mcp: DEFAULT_AGENT_MODIFY_MCP,
            modify_channels: DEFAULT_AGENT_MODIFY_CHANNELS,
            max_tool_iterations: None,
            context_limit_tokens: None,
            repeat_call_guard: RepeatCallGuardConfig::default(),
        }
    }
}

/// Thresholds for the consecutive-identical-tool-call guard in the turn loop.
///
/// Observed failure this guards against: GLM 5.3 Flash has been seen calling
/// a tool with byte-identical arguments hundreds of times in a row, spinning
/// instead of making progress — the result cannot change, so repeating the
/// call again never helps. `steer_after` consecutive identical calls appends
/// a steering note to the call's own result nudging the model to try
/// something else; the call still runs. `stop_after` ends the turn instead
/// of running the call again, with a cancelled-style result for that call
/// and a notice naming the repeated tool. Set `enabled = false` to turn the
/// guard off entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatCallGuardConfig {
    /// Master switch.
    pub enabled: bool,
    /// Consecutive identical calls at which a steering note is appended.
    pub steer_after: u32,
    /// Consecutive identical calls at which the turn ends instead of
    /// running the call again.
    pub stop_after: u32,
}

impl Default for RepeatCallGuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            steer_after: DEFAULT_REPEAT_CALL_STEER_AFTER,
            stop_after: DEFAULT_REPEAT_CALL_STOP_AFTER,
        }
    }
}

/// Validated `[auto_mode]`: plain-language rules a decision model checks
/// every tool call against before it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoModeConfig {
    pub enabled: bool,
    /// What the agent isn't allowed to do. A call matching one is blocked.
    pub deny: Vec<String>,
    /// Exceptions: a call matching one of these runs even if it matches a
    /// deny rule.
    pub allow: Vec<String>,
    /// Probability (exclusive 0 to inclusive 1) at which a rule matches.
    pub threshold: f64,
}

/// The probability at which an Auto Mode rule counts as matching.
pub const DEFAULT_AUTO_MODE_THRESHOLD: f64 = 0.5;

impl Default for AutoModeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            deny: Vec::new(),
            allow: Vec::new(),
            threshold: DEFAULT_AUTO_MODE_THRESHOLD,
        }
    }
}

impl AutoModeConfig {
    /// Whether any call would be checked: enabled with at least one deny rule.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.enabled && !self.deny.is_empty()
    }
}

/// Validated idle system configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct IdleConfig {
    /// Inactivity timeout. `Duration::ZERO` means disabled.
    pub timeout: Duration,
    /// Endpoint that agent-started main turns go to once the owner is idle:
    /// `ws` (the web UI) unless the config names a chat interface.
    pub idle_channel: String,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_MINUTES * 60),
            idle_channel: WEB_UI_ENDPOINT.to_string(),
        }
    }
}

/// Validated subconscious classifier settings.
///
/// Opt-in: `enabled` defaults to `false` because the classifier adds latency
/// and token cost to every evaluated turn.
#[derive(Debug, Clone, PartialEq)]
pub struct SubconsciousSettings {
    /// Whether the subconscious classifier is enabled.
    pub enabled: bool,
    /// Whether the mid-turn watch runs during the tool loop.
    pub mid_turn: bool,
    /// Evaluate every N tool-loop iterations.
    pub every_n_iterations: usize,
    /// Token cap for the transcript sent to the classifier.
    pub max_transcript_tokens: usize,
    /// Whether the activity-triggered learning loop is enabled (surfaces `learn`
    /// findings and spawns the `learner` sub-agent). Opt-in, default false.
    pub learning: bool,
    /// Minimum minutes between learner sub-agent spawns (shared by both the
    /// subconscious signal path and the turn-count fallback).
    pub learning_cooldown_minutes: u64,
}

impl Default for SubconsciousSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mid_turn: true,
            every_n_iterations: DEFAULT_SUBCONSCIOUS_EVERY_N_ITERATIONS,
            max_transcript_tokens: DEFAULT_SUBCONSCIOUS_MAX_TRANSCRIPT_TOKENS,
            learning: false,
            learning_cooldown_minutes: DEFAULT_LEARNING_COOLDOWN_MINUTES,
        }
    }
}

impl SubconsciousSettings {
    /// The learner spawn cooldown as a `Duration`.
    #[must_use]
    pub fn learning_cooldown(&self) -> Duration {
        Duration::from_secs(self.learning_cooldown_minutes.saturating_mul(60))
    }
}

/// Validated activity-triggered learning loop settings.
///
/// The subconscious signal path (spawning the `learner` when `learn` findings
/// appear) is configured under `[subconscious]`. This section only carries the
/// dumb turn-count fallback for users running with the subconscious off.
#[derive(Debug, Clone, PartialEq)]
pub struct LearningConfig {
    /// Spawn the learner after this many foreground turns when the subconscious
    /// learning path is inactive. `0` disables the fallback (the default).
    pub nudge_after_turns: u32,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            nudge_after_turns: DEFAULT_LEARNING_NUDGE_AFTER_TURNS,
        }
    }
}

/// Validated background task configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundConfig {
    /// Maximum number of concurrent running session turns.
    pub max_concurrent: usize,
    /// Model tier assignments for background tasks.
    pub models: BackgroundModelsConfig,
    /// How long a `scheduled` session (pulses, actions) lingers idle before
    /// completing. Webhook sessions (`external`) also use this timeout.
    pub idle_timeout_scheduled: Duration,
    /// How long a `spawned` session (`subagent_spawn`, the learner) lingers
    /// idle before completing.
    pub idle_timeout_spawned: Duration,
    /// How long a non-webhook `external` session lingers idle before
    /// completing.
    pub idle_timeout_external: Duration,
    /// How long an `artifact` session (started by a workbench artifact)
    /// lingers idle before completing.
    pub idle_timeout_artifact: Duration,
    /// Token floor below which a completed run with nothing staged produces
    /// no episode (its transcript is still kept in the session store).
    pub episode_skip_token_floor: usize,
    /// Maximum depth a `subagent_spawn`-created session may have. Main is
    /// depth 0, a `scheduled`/`external` session is depth 1, and a spawned
    /// session is its spawner's depth plus 1; spawning past this cap is
    /// refused.
    pub subagent_depth_cap: u32,
    /// Hop count at or above which a delivered agent message carries a note
    /// asking the receiver to reply only if a reply is actually needed.
    pub hop_soft_limit: u32,
    /// Hop count at or above which agent message delivery is refused
    /// outright, to bound message loops.
    pub hop_hard_limit: u32,
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            max_concurrent: DEFAULT_MAX_CONCURRENT_BACKGROUND,
            models: BackgroundModelsConfig::default(),
            idle_timeout_scheduled: Duration::from_secs(
                DEFAULT_IDLE_TIMEOUT_SCHEDULED_MINUTES * 60,
            ),
            idle_timeout_spawned: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SPAWNED_MINUTES * 60),
            idle_timeout_external: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_EXTERNAL_MINUTES * 60),
            idle_timeout_artifact: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_ARTIFACT_MINUTES * 60),
            episode_skip_token_floor: DEFAULT_EPISODE_SKIP_TOKEN_FLOOR,
            subagent_depth_cap: DEFAULT_SUBAGENT_DEPTH_CAP,
            hop_soft_limit: DEFAULT_HOP_SOFT_LIMIT,
            hop_hard_limit: DEFAULT_HOP_HARD_LIMIT,
        }
    }
}

/// Model tier assignments for background tasks.
///
/// Each tier can be explicitly assigned a model chain (failover). Unset tiers
/// fall back to the next tier up, ultimately falling back to main.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackgroundModelsConfig {
    /// Small/fast model chain for simple tasks.
    pub small: Option<Vec<ProviderSpec>>,
    /// Medium model chain for typical tasks (default tier).
    pub medium: Option<Vec<ProviderSpec>>,
    /// Large model chain for complex tasks.
    pub large: Option<Vec<ProviderSpec>>,
}

impl BackgroundModelsConfig {
    /// Resolve a specific tier to a concrete provider chain.
    ///
    /// Fallback chain: tier → next tier up → main.
    #[must_use]
    pub fn resolve_tier(
        &self,
        tier: &BackgroundModelTier,
        main: &[ProviderSpec],
    ) -> Vec<ProviderSpec> {
        match tier {
            BackgroundModelTier::Small => self
                .small
                .as_ref()
                .or(self.medium.as_ref())
                .or(self.large.as_ref())
                .cloned()
                .unwrap_or_else(|| main.to_vec()),
            BackgroundModelTier::Medium => self
                .medium
                .as_ref()
                .or(self.large.as_ref())
                .cloned()
                .unwrap_or_else(|| main.to_vec()),
            BackgroundModelTier::Large => self.large.clone().unwrap_or_else(|| main.to_vec()),
        }
    }
}

/// Which model tier a background task requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundModelTier {
    /// Small/fast model for simple tasks.
    Small,
    /// Medium model for typical tasks.
    #[default]
    Medium,
    /// Large model for complex tasks.
    Large,
}

impl std::fmt::Display for BackgroundModelTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Small => f.write_str("small"),
            Self::Medium => f.write_str("medium"),
            Self::Large => f.write_str("large"),
        }
    }
}

impl std::str::FromStr for BackgroundModelTier {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "small" => Ok(Self::Small),
            "medium" => Ok(Self::Medium),
            "large" => Ok(Self::Large),
            other => Err(format!(
                "invalid model tier '{other}': must be small, medium, or large"
            )),
        }
    }
}

/// Which model a background session runs on: the agent's primary `main`
/// persona chain, one of the `[background.models]` tiers, or one explicit
/// `provider/model` id.
///
/// Written and stored as a plain string: `main`, `small`, `medium`, or `large`
/// names a chain, and anything of the form `provider/model` (the format
/// `providers.toml`'s `[models]` uses, where `provider` is a `[providers]`
/// entry or a provider type) names a model. A tier or `main` resolves to its
/// failover chain; an explicit model runs that one model with no failover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSelector {
    /// The agent's primary `main` persona model chain.
    Main,
    /// A configured background tier.
    Tier(BackgroundModelTier),
    /// An explicit `provider/model` id.
    Explicit(String),
}

impl ModelSelector {
    /// The `main` persona model chain.
    pub const MAIN: Self = Self::Main;
    /// The `small` tier.
    pub const SMALL: Self = Self::Tier(BackgroundModelTier::Small);
    /// The `medium` tier.
    pub const MEDIUM: Self = Self::Tier(BackgroundModelTier::Medium);
    /// The `large` tier.
    pub const LARGE: Self = Self::Tier(BackgroundModelTier::Large);
}

impl Default for ModelSelector {
    fn default() -> Self {
        Self::MEDIUM
    }
}

impl From<BackgroundModelTier> for ModelSelector {
    fn from(tier: BackgroundModelTier) -> Self {
        Self::Tier(tier)
    }
}

impl fmt::Display for ModelSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Main => f.write_str("main"),
            Self::Tier(tier) => tier.fmt(f),
            Self::Explicit(id) => f.write_str(id),
        }
    }
}

impl std::str::FromStr for ModelSelector {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "main" {
            return Ok(Self::Main);
        }
        if let Ok(tier) = s.parse::<BackgroundModelTier>() {
            return Ok(Self::Tier(tier));
        }
        let looks_like_model_id = s.split_once('/').is_some_and(|(provider, model)| {
            !provider.is_empty() && !model.is_empty() && !s.contains(char::is_whitespace)
        });
        if looks_like_model_id {
            Ok(Self::Explicit(s.to_string()))
        } else {
            Err(format!(
                "invalid model '{s}': use \"main\", a tier (small, medium, or large), or a model \
                 id in provider/model form, such as anthropic/claude-haiku-4-5"
            ))
        }
    }
}

impl Serialize for ModelSelector {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ModelSelector {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// Per-role overrides for temperature and thinking.
///
/// When set, these override the global `temperature` / `thinking` values
/// from `config.toml` for a specific role.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RoleOverrides {
    /// Sampling temperature override (0.0–2.0).
    pub temperature: Option<f32>,
    /// Thinking/reasoning configuration override.
    pub thinking: Option<crate::ThinkingConfig>,
}

/// Log detail level for daemon file output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogLevel {
    /// Standard operational logging.
    Info,
    /// Detailed debugging for residuum crates.
    #[default]
    Debug,
    /// Maximum verbosity for residuum crates.
    Trace,
}

impl LogLevel {
    /// The `EnvFilter` directive string for this level.
    #[must_use]
    pub fn filter_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Debug => "residuum=debug,warn",
            Self::Trace => "residuum=trace,warn",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Info => f.write_str("info"),
            Self::Debug => f.write_str("debug"),
            Self::Trace => f.write_str("trace"),
        }
    }
}

impl std::str::FromStr for LogLevel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "info" => Ok(Self::Info),
            "debug" => Ok(Self::Debug),
            "trace" => Ok(Self::Trace),
            other => Err(format!(
                "invalid log level '{other}': must be info, debug, or trace"
            )),
        }
    }
}

/// A configured OTEL endpoint for trace export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtelEndpoint {
    /// OTLP HTTP endpoint URL.
    pub url: String,
    /// Human-readable name for this endpoint.
    pub name: Option<String>,
    /// Additional HTTP headers (e.g. auth tokens).
    pub headers: HashMap<String, String>,
}

/// Validated tracing and observability configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct TracingConfig {
    /// Log detail level for daemon file output.
    pub log_level: LogLevel,
    /// Whether to automatically report errors to the developer endpoint.
    pub auto_error_reporting: bool,
    /// Whether to redact sensitive content in trace exports.
    pub sanitize_content: bool,
    /// OTEL endpoints for trace export.
    pub otel_endpoints: Vec<OtelEndpoint>,
    /// Upstream relay base URL for bug-report and feedback submissions.
    /// Override in `config.toml` to point at a local mock during development.
    pub feedback_endpoint: String,
}

impl Default for TracingConfig {
    fn default() -> Self {
        Self {
            log_level: LogLevel::default(),
            auto_error_reporting: false,
            sanitize_content: true,
            otel_endpoints: Vec::new(),
            feedback_endpoint: DEFAULT_FEEDBACK_ENDPOINT.to_string(),
        }
    }
}

/// Validated web search configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebSearchConfig {
    /// Provider-native search config (set when main provider supports it).
    pub provider_native: Option<ProviderNativeSearchConfig>,
    /// Standalone backend name for MCP resolution (e.g. `"brave"`, `"tavily"`, `"ollama"`).
    pub standalone_backend: Option<StandaloneBackendConfig>,
}

/// Provider-native search overrides (Anthropic, `OpenAI`, Gemini).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderNativeSearchConfig {
    /// Maximum web search invocations per request (Anthropic).
    pub max_uses: Option<u32>,
    /// Restrict search to these domains (Anthropic).
    pub allowed_domains: Option<Vec<String>>,
    /// Exclude these domains from search (Anthropic).
    pub blocked_domains: Option<Vec<String>>,
    /// Search context size (`OpenAI`: `"low"`, `"medium"`, `"high"`).
    pub search_context_size: Option<String>,
    /// Domains to exclude from Google Search grounding (Gemini).
    pub exclude_domains: Option<Vec<String>>,
}

/// Standalone web search backend configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct StandaloneBackendConfig {
    /// Backend name (`"brave"`, `"tavily"`, or `"ollama"`).
    pub name: String,
    /// API key for the backend.
    pub api_key: String,
    /// Base URL (only used by Ollama Cloud).
    pub base_url: Option<String>,
}

/// Validated runtime configuration for one agent.
///
/// All provider roles are fully resolved at load time. Consumers read fields
/// directly — no fallback chains needed.
///
/// A handful of fields (`gateway`, `cloud`, `tracing`, `timezone`,
/// `a2a.enabled`/`a2a.port`/`a2a.public_url`, and
/// `background.max_concurrent`/`background.hop_soft_limit`/
/// `background.hop_hard_limit`) belong to the hub: they live in
/// `hub/config.toml` (see [`crate::HubConfig`]) and are copied in
/// here at resolve time so the rest of the codebase reads one flat `Config`.
/// Every other field is resolved from this agent's own files.
#[derive(Clone, PartialEq)]
pub struct Config {
    /// This agent's name — its directory name and identity everywhere
    /// (addresses, A2A path segment).
    pub agent_name: String,
    /// Whether this agent starts automatically when the hub starts.
    pub autostart: bool,
    /// Fully resolved main agent provider chain (failover).
    pub main: Vec<ProviderSpec>,
    /// Fully resolved observer provider chain (failover).
    pub observer: Vec<ProviderSpec>,
    /// Fully resolved reflector provider chain (failover).
    pub reflector: Vec<ProviderSpec>,
    /// Fully resolved pulse provider chain (failover).
    pub pulse: Vec<ProviderSpec>,
    /// Fully resolved subconscious provider chain (failover).
    pub subconscious: Vec<ProviderSpec>,
    /// Fully resolved embedding provider (None if not configured).
    pub embedding: Option<ProviderSpec>,
    /// Path to this agent's workspace root directory (`~/.residuum/<name>`).
    pub workspace_dir: PathBuf,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
    /// Maximum tokens for model responses.
    pub max_tokens: u32,
    /// Memory subsystem configuration (thresholds only).
    pub memory: MemoryConfig,
    /// Whether the pulse system is enabled.
    pub pulse_enabled: bool,
    /// Subconscious classifier settings.
    pub subconscious_settings: SubconsciousSettings,
    /// Activity-triggered learning loop settings (turn-count fallback).
    pub learning: LearningConfig,
    /// WebSocket gateway configuration. Hub-owned; copied from `HubConfig`.
    pub gateway: GatewayConfig,
    /// IANA timezone, shared by every agent. Hub-owned; copied from `HubConfig`.
    pub timezone: chrono_tz::Tz,
    /// Cloud tunnel configuration. Hub-owned; copied from `HubConfig`.
    pub cloud: Option<CloudConfig>,
    /// Discord bot configuration (None if `[discord]` section absent or no token).
    pub discord: Option<DiscordConfig>,
    /// Telegram bot configuration (None if `[telegram]` section absent or no token).
    pub telegram: Option<TelegramConfig>,
    /// Microsoft Teams bot configuration (None if `[teams]` section absent).
    pub teams: Option<TeamsConfig>,
    /// `Agent2Agent` (A2A) protocol configuration. `enabled`/`port`/`public_url`
    /// are hub-owned (copied from `HubConfig`); `visibility` is this agent's own.
    pub a2a: A2aConfig,
    /// Named webhook endpoint configurations.
    pub webhooks: HashMap<String, WebhookEntry>,
    /// Skills subsystem configuration.
    pub skills: SkillsConfig,
    /// Runtime tool PATH configuration.
    pub tools: ToolsConfig,
    /// Retry configuration for model provider calls.
    pub retry: RetryConfig,
    /// Background task configuration. `max_concurrent`/`hop_soft_limit`/
    /// `hop_hard_limit` are hub-owned (copied from `HubConfig`); everything
    /// else is this agent's own.
    pub background: BackgroundConfig,
    /// Agent ability gates.
    pub agent: AgentAbilitiesConfig,
    /// Auto Mode rules for tool calls.
    pub auto_mode: AutoModeConfig,
    /// Idle system configuration.
    pub idle: IdleConfig,
    /// Sampling temperature for model completions.
    pub temperature: Option<f32>,
    /// Thinking/reasoning configuration for model completions.
    pub thinking: Option<crate::ThinkingConfig>,
    /// Web search configuration.
    pub web_search: WebSearchConfig,
    /// Tracing and observability configuration. Hub-owned; copied from `HubConfig`.
    pub tracing: TracingConfig,
    /// Per-role overrides for temperature and thinking.
    pub role_overrides: HashMap<String, RoleOverrides>,
    /// The providers an explicit `provider/model` id (a pulse's or scheduled
    /// action's `model_tier`, `subagent_spawn`'s `model`) resolves against.
    pub model_catalog: super::model_catalog::ModelCatalog,
    /// Directory this config was loaded from (`<agent>/config`).
    pub config_dir: PathBuf,
    /// User-facing notices describing what was skipped or degraded while
    /// loading this config — an unknown key, a dropped fallback provider,
    /// a disabled optional feature, and so on. Populated by
    /// `resolve::from_file_and_env` and `Config::load_at`; empty for a
    /// config that loaded with nothing to report.
    pub load_notices: Vec<String>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("agent_name", &self.agent_name)
            .field("autostart", &self.autostart)
            .field("main", &self.main)
            .field("observer", &self.observer)
            .field("reflector", &self.reflector)
            .field("pulse", &self.pulse)
            .field("subconscious", &self.subconscious)
            .field("embedding", &self.embedding)
            .field("workspace_dir", &self.workspace_dir)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_tokens", &self.max_tokens)
            .field("memory", &self.memory)
            .field("pulse_enabled", &self.pulse_enabled)
            .field("subconscious_settings", &self.subconscious_settings)
            .field("learning", &self.learning)
            .field("gateway", &self.gateway)
            .field("timezone", &self.timezone)
            .field("cloud", &self.cloud.as_ref().map(|_| "[configured]"))
            .field("discord", &self.discord.as_ref().map(|_| "[configured]"))
            .field("telegram", &self.telegram.as_ref().map(|_| "[configured]"))
            .field("teams", &self.teams)
            .field("a2a", &self.a2a)
            .field(
                "webhooks",
                &format_args!("{} configured", self.webhooks.len()),
            )
            .field("skills", &self.skills)
            .field("tools", &self.tools)
            .field("retry", &self.retry)
            .field("background", &self.background)
            .field("agent", &self.agent)
            .field("auto_mode", &self.auto_mode)
            .field("idle", &self.idle)
            .field("temperature", &self.temperature)
            .field("thinking", &self.thinking)
            .field("web_search", &self.web_search)
            .field("tracing", &self.tracing)
            .field("role_overrides", &self.role_overrides)
            .field("model_catalog", &self.model_catalog)
            .field("config_dir", &self.config_dir)
            .field("load_notices", &self.load_notices)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_selector_parses_tiers() {
        assert_eq!("main".parse(), Ok(ModelSelector::MAIN));
        assert_eq!("small".parse(), Ok(ModelSelector::SMALL));
        assert_eq!("medium".parse(), Ok(ModelSelector::MEDIUM));
        assert_eq!("large".parse(), Ok(ModelSelector::LARGE));
        assert_eq!(ModelSelector::MAIN.to_string(), "main");
    }

    #[test]
    fn model_selector_parses_explicit_ids() {
        assert_eq!(
            "anthropic/claude-haiku-4-5".parse(),
            Ok(ModelSelector::Explicit(
                "anthropic/claude-haiku-4-5".to_string()
            ))
        );
        assert_eq!(
            "router/meta-llama/llama-3".parse(),
            Ok(ModelSelector::Explicit(
                "router/meta-llama/llama-3".to_string()
            ))
        );
    }

    #[test]
    fn model_selector_rejects_anything_else_naming_the_value() {
        for bad in ["smal", "SMALL", "", "/model", "provider/", "a b/c"] {
            let err = bad.parse::<ModelSelector>().unwrap_err();
            assert!(err.contains(&format!("'{bad}'")), "{err}");
            assert!(
                err.contains("use \"main\", a tier (small, medium, or large)"),
                "parse error should distinguish \"main\" from background tiers: {err}"
            );
        }
    }

    #[test]
    fn model_selector_round_trips_as_a_plain_string() {
        for selector in [
            ModelSelector::MAIN,
            ModelSelector::LARGE,
            ModelSelector::Explicit("local/qwen3:8b".to_string()),
        ] {
            let json = serde_json::to_string(&selector).unwrap();
            assert_eq!(json, format!("\"{selector}\""));
            let back: ModelSelector = serde_json::from_str(&json).unwrap();
            assert_eq!(back, selector);
        }
        assert_eq!(
            serde_json::to_string(&ModelSelector::MAIN).unwrap(),
            "\"main\""
        );
        assert!(serde_json::from_str::<ModelSelector>("\"huge\"").is_err());
    }

    #[test]
    fn effective_path_empty_dirs_is_none() {
        let cfg = ToolsConfig { dirs: vec![] };
        assert!(
            cfg.effective_path().is_none(),
            "no tool dirs means no PATH override"
        );
    }

    #[test]
    fn effective_path_prepends_dirs_in_order() {
        let cfg = ToolsConfig {
            dirs: vec![
                PathBuf::from("/opt/tools"),
                PathBuf::from("/home/x/.residuum/bin"),
            ],
        };
        let path = cfg.effective_path().unwrap();
        let entries: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(
            entries.first(),
            Some(&PathBuf::from("/opt/tools")),
            "configured dir comes first"
        );
        assert_eq!(
            entries.get(1),
            Some(&PathBuf::from("/home/x/.residuum/bin")),
            "default bin comes after configured dirs"
        );
        // The inherited PATH (if any) follows the tool dirs.
        if let Some(inherited) = std::env::var_os("PATH") {
            let inherited_first = std::env::split_paths(&inherited).next();
            if let Some(first) = inherited_first {
                assert_eq!(
                    entries.get(2),
                    Some(&first),
                    "inherited PATH follows the tool dirs"
                );
            }
        }
    }

    #[test]
    fn from_str_valid_tiers() {
        assert_eq!(
            "small".parse::<BackgroundModelTier>().unwrap(),
            BackgroundModelTier::Small
        );
        assert_eq!(
            "medium".parse::<BackgroundModelTier>().unwrap(),
            BackgroundModelTier::Medium
        );
        assert_eq!(
            "large".parse::<BackgroundModelTier>().unwrap(),
            BackgroundModelTier::Large
        );
    }

    #[test]
    fn from_str_invalid() {
        assert!("invalid".parse::<BackgroundModelTier>().is_err());
        assert!("SMALL".parse::<BackgroundModelTier>().is_err());
        assert!("".parse::<BackgroundModelTier>().is_err());
    }

    #[test]
    fn display_round_trips() {
        for tier in [
            BackgroundModelTier::Small,
            BackgroundModelTier::Medium,
            BackgroundModelTier::Large,
        ] {
            let s = tier.to_string();
            assert_eq!(s.parse::<BackgroundModelTier>().unwrap(), tier);
        }
    }

    #[test]
    fn webhook_routing_from_str() {
        assert_eq!(
            "inbox".parse::<super::WebhookRouting>().unwrap(),
            super::WebhookRouting::Inbox
        );
        assert_eq!(
            "agent:code_reviewer"
                .parse::<super::WebhookRouting>()
                .unwrap(),
            super::WebhookRouting::Agent("code_reviewer".to_string())
        );
        assert!("agent:".parse::<super::WebhookRouting>().is_err());
        assert!("invalid".parse::<super::WebhookRouting>().is_err());
        assert!("".parse::<super::WebhookRouting>().is_err());
    }

    #[test]
    fn webhook_routing_display_round_trips() {
        for routing in [
            super::WebhookRouting::Inbox,
            super::WebhookRouting::Agent("test".to_string()),
        ] {
            let s = routing.to_string();
            assert_eq!(s.parse::<super::WebhookRouting>().unwrap(), routing);
        }
    }

    #[test]
    fn webhook_format_from_str() {
        assert_eq!(
            "parsed".parse::<super::WebhookFormat>().unwrap(),
            super::WebhookFormat::Parsed
        );
        assert_eq!(
            "raw".parse::<super::WebhookFormat>().unwrap(),
            super::WebhookFormat::Raw
        );
        assert!("invalid".parse::<super::WebhookFormat>().is_err());
    }

    #[test]
    fn webhook_format_display_round_trips() {
        for fmt in [super::WebhookFormat::Parsed, super::WebhookFormat::Raw] {
            let s = fmt.to_string();
            assert_eq!(s.parse::<super::WebhookFormat>().unwrap(), fmt);
        }
    }

    fn dummy_spec(tier: &str) -> ProviderSpec {
        use super::super::provider::{ModelSpec, ProviderKind};

        ProviderSpec {
            name: format!("dummy-{tier}"),
            model: ModelSpec {
                kind: ProviderKind::OpenAi,
                model: format!("{tier}-model"),
            },
            provider_url: "http://dummy".to_string(),
            api_key: None,
            keep_alive: None,
            session_affinity: None,
            image_input: crate::ImageInput::Undeclared,
        }
    }

    #[test]
    fn resolve_tier_tests() {
        let p_small = dummy_spec("small");
        let p_medium = dummy_spec("medium");
        let p_large = dummy_spec("large");
        let p_main = dummy_spec("main");

        let main_slice = std::slice::from_ref(&p_main);

        // All present -> resolves to specific tier
        let config_full = BackgroundModelsConfig {
            small: Some(vec![p_small.clone()]),
            medium: Some(vec![p_medium.clone()]),
            large: Some(vec![p_large.clone()]),
        };
        assert_eq!(
            config_full.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_small.clone()]
        );
        assert_eq!(
            config_full.resolve_tier(&BackgroundModelTier::Medium, main_slice),
            vec![p_medium.clone()]
        );
        assert_eq!(
            config_full.resolve_tier(&BackgroundModelTier::Large, main_slice),
            vec![p_large.clone()]
        );

        // Missing small -> small falls back to medium
        let config_no_small = BackgroundModelsConfig {
            small: None,
            medium: Some(vec![p_medium.clone()]),
            large: Some(vec![p_large.clone()]),
        };
        assert_eq!(
            config_no_small.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_medium.clone()]
        );

        // Missing small and medium -> small and medium fall back to large
        let config_only_large = BackgroundModelsConfig {
            small: None,
            medium: None,
            large: Some(vec![p_large.clone()]),
        };
        assert_eq!(
            config_only_large.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_large.clone()]
        );
        assert_eq!(
            config_only_large.resolve_tier(&BackgroundModelTier::Medium, main_slice),
            vec![p_large.clone()]
        );

        // Empty config -> all fall back to main
        let config_empty = BackgroundModelsConfig::default();
        assert_eq!(
            config_empty.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_main.clone()]
        );
        assert_eq!(
            config_empty.resolve_tier(&BackgroundModelTier::Medium, main_slice),
            vec![p_main.clone()]
        );
        assert_eq!(
            config_empty.resolve_tier(&BackgroundModelTier::Large, main_slice),
            vec![p_main.clone()]
        );
    }

    #[test]
    fn resolve_tier_only_small_and_only_medium() {
        use super::super::provider::{ModelSpec, ProviderKind};

        let p_small = ProviderSpec {
            name: "dummy-small".to_string(),
            model: ModelSpec {
                kind: ProviderKind::OpenAi,
                model: "small-model".to_string(),
            },
            provider_url: "http://dummy".to_string(),
            api_key: None,
            keep_alive: None,
            session_affinity: None,
            image_input: crate::ImageInput::Undeclared,
        };
        let p_medium = ProviderSpec {
            name: "dummy-medium".to_string(),
            model: ModelSpec {
                kind: ProviderKind::OpenAi,
                model: "medium-model".to_string(),
            },
            provider_url: "http://dummy".to_string(),
            api_key: None,
            keep_alive: None,
            session_affinity: None,
            image_input: crate::ImageInput::Undeclared,
        };
        let p_main = ProviderSpec {
            name: "dummy-main".to_string(),
            model: ModelSpec {
                kind: ProviderKind::OpenAi,
                model: "main-model".to_string(),
            },
            provider_url: "http://dummy".to_string(),
            api_key: None,
            keep_alive: None,
            session_affinity: None,
            image_input: crate::ImageInput::Undeclared,
        };

        let main_slice = std::slice::from_ref(&p_main);

        // Only small -> requesting Medium should fall back to main (not small)
        let config_only_small = BackgroundModelsConfig {
            small: Some(vec![p_small.clone()]),
            medium: None,
            large: None,
        };
        assert_eq!(
            config_only_small.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_small.clone()]
        );
        assert_eq!(
            config_only_small.resolve_tier(&BackgroundModelTier::Medium, main_slice),
            vec![p_main.clone()]
        );
        assert_eq!(
            config_only_small.resolve_tier(&BackgroundModelTier::Large, main_slice),
            vec![p_main.clone()]
        );

        // Only medium -> Small falls back to medium, Large falls back to main
        let config_only_medium = BackgroundModelsConfig {
            small: None,
            medium: Some(vec![p_medium.clone()]),
            large: None,
        };
        assert_eq!(
            config_only_medium.resolve_tier(&BackgroundModelTier::Small, main_slice),
            vec![p_medium.clone()]
        );
        assert_eq!(
            config_only_medium.resolve_tier(&BackgroundModelTier::Medium, main_slice),
            vec![p_medium.clone()]
        );
        assert_eq!(
            config_only_medium.resolve_tier(&BackgroundModelTier::Large, main_slice),
            vec![p_main.clone()]
        );
    }
}
