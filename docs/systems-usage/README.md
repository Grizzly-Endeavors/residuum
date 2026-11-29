# Systems Usage — Intent & Ownership

This directory documents how each Residuum system is **intended to be used**, by both the agent and the user. It serves as the authoritative reference when writing onboarding content, reference skills, or default workspace files.

## Ownership Model

Everything inside the workspace directory is **agent-owned by default**. The agent creates, reads, updates, and evolves these files as part of normal operation. The user provides initial guidance during onboarding and occasional course corrections, but the goal is that users rarely need to intervene after the first conversation.

The prompt is assembled from two places. `SOUL.md` and `BOOTSTRAP.md` come from the agent's own directory. `AGENTS.md`, `USER.md` and the wiki index (`team/wiki/index.md`) come from the team layer, `team/` beside the agent directories, and are the same for every agent. The order is `SOUL.md`, `AGENTS.md`, `HARNESS`, `BOOTSTRAP.md`, `USER.md`, `WIKI_INDEX`, then memory and skills. A missing file is left out of the prompt. Files are re-read every turn; if a read fails, the previous turn's snapshot is used. The subconscious classifier and session forks read the same sources.

Every agent's file tools and the web file API see the team layer under a `team/` prefix, and writes to team files are checked so agents and the user can't silently overwrite each other. See [Team files](team-files.md).

### Agent-owned files

| File | Churn | Notes |
|------|-------|-------|
| `team/wiki/` | High | Team layer, shared by every agent. Open Knowledge Format bundle — one concept per page, plus `index.md` files, an append-only `log.md`, and a role page per agent in `agents/`. Agents maintain pages and indexes by hand. See [Team Directory](team-directory.md). |
| `team/USER.md` | Medium | Team layer, shared by every agent. Core facts only (capped list, replace-don't-append) — user preferences, communication style, active interests. Longer-form knowledge lives in wiki pages. |
| `team/workbench/` | Medium | Interactive artifacts the agents build for the user, shared by every agent, each a page or a folder, plus each artifact's `<name>.*` data files. See [Workbench](workbench.md). |
| `HEARTBEAT.yml` | Medium | Agent creates during onboarding, evolves autonomously (adds/removes pulses, adjusts schedules, moves routing). |
| `SOUL.md` | Rare | Foundational identity. Agent may refine wording but shouldn't overhaul without user input. |
| `team/AGENTS.md` | Rare | Team layer, shared by every agent. Behavioral rules. Same as SOUL.md — low-churn, foundational. |
| `memory/OBSERVER.md` | Low | Observer extraction prompt. Agent can improve over time via self-analysis. |
| `memory/REFLECTOR.md` | Low | Reflector compression prompt. Same — agent self-improves. |
| `scheduled_actions.json` | Managed via tools | Never edited directly. Created/removed by `schedule_action` / `cancel_action`. |
| `pulse_state.json` | Managed by gateway | Each pulse's last-run timestamp, last delivered output (for `context_from`) and the outcome of its last fire that ran no session (see [heartbeats.md](heartbeats.md#pulse-fires)). Persisted across restarts. Never edited directly. |
| `file_links.json` | Managed by gateway | The token links to files outside the workspace the agent sent on the web UI, each with its file's path and its expiry an hour after sending, so the links survive a restart and open while the agent is stopped. Expired entries are dropped every ten minutes. Never edited directly. See [Notifications](notifications.md). |
| `teams_state.json` | Managed by the Teams interface | Teams owner and conversation references for proactive messages. Edit only to reset the owner (see [Microsoft Teams](teams.md)). |
| `discord_state.json` | Managed by the Discord interface | Discord owner and the conversations the bot has seen. Edit only to reset the owner (see [Discord](discord.md)). |
| `telegram_state.json` | Managed by the Telegram interface | Telegram owner and the chats the bot has seen. Edit only to reset the owner (see [Telegram](telegram.md)). |
| `config/agent-card.json` | Low | What this agent advertises to other agents over A2A: name, description, and skills. Bootstrapped with a generic placeholder and an empty skill list. See [A2A](a2a.md). |

### User-owned files

| File | Notes |
|------|-------|
| `hub/config.toml` | The hub's config (timezone, gateway, cloud, the A2A listener, tracing, the decision model, session budget and hop limits), outside every agent's directory. Edited through Settings → All agents (the install-wide scope, which an agent's own settings never write), `PATCH /api/hub/config/patch`, or `PUT /api/hub/config/raw`; the agent can also edit it by absolute path. See [Config](config.md). |
| `config/config.toml`, `config/providers.toml` | The agent's own config, in the `config/` directory of its workspace. The agent may edit both directly with the file tools on the user's behalf — a reload picks up the change like any other edit — and should prefer a targeted edit over rewriting the whole file, per the residuum-system skill's config guidance. Both the agent's `write_file`/`edit_file` and the `POST /api/agents/{name}/workspace/validate` endpoint surface diagnostics from the same validators the loader uses (`crates/a2a/src/diagnostics_dispatch.rs`). The web UI's Settings edits both (Settings → (agent)) through `PATCH /api/agents/{name}/config/patch` / `PATCH /api/agents/{name}/providers/patch` (`crates/config/src/patch.rs`), which merge only the fields the form changed into the file already on disk — comments, unmodeled sections, and unmodeled keys survive. The Settings modal's Raw config section PUTs whole-file text the user typed directly through `PUT /api/agents/{name}/config/raw` / `PUT /api/agents/{name}/providers/raw`, which always save the file even when it fails validation — a config reload that can't load the new file keeps the gateway running on its current config and publishes a notice, so the save is reported with diagnostics rather than rejected. |
| `config/config.example.toml`, `config/providers.example.toml`, `hub/config.example.toml` | Reference templates, regenerated from Residuum's compiled-in defaults on every startup. Write-blocked by `PathPolicy` — an edit would be silently overwritten at the next restart, so the refusal points at `config.toml`/`providers.toml` instead. |
| `hub/config.last-known-good.toml`, `hub/<agent>.config.last-known-good.toml`, `hub/<agent>.providers.last-known-good.toml` | Gateway-owned, kept in `hub/` so the copies (which may hold plaintext provider keys) never enter an agent's workspace. Not user-edited — the gateway copies the live files here after a successful start or reload, and falls back to these copies if the live files later fail to load or start the gateway. See [Config Loading & Startup Fallback](config-loading.md). |
| `agent-keys.toml.enc` | Encrypted agent key store in `hub/`, outside the workspace directory. Managed with `residuum agent-keys` or Settings → All agents → Saved keys; the agent adds only keys it mints. Write-blocked by `PathPolicy`, like `secrets.toml.enc`. See [Agent keys](agent-keys.md). |
| `remote-access/` | End-to-end remote access state: the identity this install enrolled as, a recovery code until it is saved, the ACME account key and the certificate with its private key (all mode 0600), in `hub/`. Managed by Residuum; `residuum remote status` reports it. Write-blocked by `PathPolicy`, never checkpointed. See [Secure Tunnel and Certificates](secure-tunnel.md). |
| `remote-access.json` | The browsers paired for remote access (hashes, names, times), the unused recovery codes (hashes) and the address Residuum Cloud announced, in `hub/`. Managed by Settings → All agents → Residuum Cloud and `residuum remote`. Write-blocked by `PathPolicy`. See [Remote access](remote-access.md). |
| `a2a-keys.toml` | A2A caller-key store (hashes only) in `hub/`, outside the workspace directory. Managed with `residuum a2a keys` or the install-wide Agent-to-agent section of Settings. Write-blocked by `PathPolicy`. See [A2A](a2a.md). |

### Key principle

All workspace `.md` files are presented to the agent as markdown files it owns. The observer and reflector prompts (`OBSERVER.md`, `REFLECTOR.md`) exist specifically so the agent can set up a heartbeat to analyze its own past episodes and extracted observations, then iteratively improve those prompts over time.

## Design Principles

These are drawn from [design-philosophy.md](../design-philosophy.md) and inform how every system should be documented:

1. **File-first**: System state lives in files the user can inspect, edit, and version control. No opaque databases (exception: `vectors.db` for embeddings, since raw vectors aren't human-parsable).

2. **Gateway schedules, LLM evaluates**: The gateway handles timing, concurrency, file watching, and schema validation. The LLM is only invoked when judgment is needed.

3. **Agent autonomy with transparency**: The agent acts on its own for routine operations. Every action is visible in the filesystem. Users can always see what the agent did by looking at files.

4. **No silent failures**: Every failure must be visible. Debug/trace logging is not sufficient. Partial failures must be reported, not ignored.

5. **Simple composition**: Systems are independent and compose through shared data (the workspace filesystem and observation log). No system depends on another system's internals.

## System Index

| System | Doc | Primary tools | Config |
|--------|-----|---------------|--------|
| [Config](config.md) | Global settings in `config.toml`/`providers.toml`, editable by the agent on the user's behalf | `write_file`, `edit_file` | `config.toml`, `providers.toml` |
| [Memory](memory.md) | Automatic observation pipeline + searchable index | `memory_search`, `memory_get` | `memory/OBSERVER.md`, `memory/REFLECTOR.md` |
| [Team Directory](team-directory.md) | The `team/` directory every agent shares: team rules, user profile, wiki, and each agent's role page | `read_file`, `write_file`, `edit_file` | `team/` |
| [Hub](hub.md) | The one process that hosts every agent: what it owns, agent states and failure isolation, start/stop/restart/patch, the shared session budget, the team change feed, onboarding on an empty hub, activity, the in-memory team event log, the team overview, and per-agent logging | *(hub operation, no tools)* | `hub/config.toml`, `~/.residuum/<name>/` |
| [Rooms](rooms.md) | Multi-agent conversations the hub hosts between the owner and local agents, sibling-hub agents, and external A2A agents: speaker selection by `@mention` or the decision model, bounded chaining, pinned rooms, the `ROOMS` block and `room_read`, archive and delete | `room_read` | *(none — rooms live in `~/.residuum/hub/rooms/`)* |
| [Agent Creation, Deletion and Restore](agent-lifecycle.md) | How an agent directory is written from the blank template with its role page, removed with a checkpoint, and restored from that checkpoint | *(hub operation, no tools)* | `~/.residuum/<name>/`, `team/wiki/agents/` |
| [Wiki](wiki.md) | Curated knowledge base of concept pages, distilled from episodes | `read_file`, `write_file`, `edit_file` | `team/wiki/` |
| [Checkpoints](checkpoints.md) | Hidden git history of the workspace, the shared team directory, the agent's config, and the hub's config, for recovery | `workspace_history`, `workspace_restore` | `~/.residuum/hub/checkpoints/` |
| [Workbench](workbench.md) | Interactive artifacts the user opens in the web UI, served from their own origin with an injected SDK | `write_file`, `edit_file` (plus the `workbench` skill) | `team/workbench/` |
| [Heartbeats](heartbeats.md) | Ambient scheduled monitoring | *(automatic — no tools)* | `HEARTBEAT.yml` |
| [Inbox](inbox.md) | Mail between the user and the agents, and agent triage items | `inbox_list`, `inbox_read`, `inbox_archive`, `inbox_restore`, `user_inbox_add`, `user_inbox_list` | *(none)* |
| [Scheduled Actions](scheduled-actions.md) | One-off future tasks | `schedule_action`, `list_actions`, `cancel_action` | `scheduled_actions.json` |
| [Skills](skills.md) | Loadable instruction modules | `skill_activate`, `skill_deactivate` | per-skill `SKILL.md` |
| [Tool PATH](tools.md) | Runtime-extensible PATH for spawned CLIs (exec + MCP stdio) | *(automatic — no tools)* | `[tools]` in `config.toml`, `~/.residuum/hub/bin` |
| [Agent CLI](agent-cli.md) | Create, list, delete, start, stop and restart agents in a running hub; per-agent log filtering | *(none, CLI only)* | `residuum agent`, `residuum logs --agent`, `residuum stop` |
| [Agent Keys](agent-keys.md) | Credentials the agent passes to commands and MCP servers without seeing their values | `agent_keys_list`, `agent_key_delete`, `exec` (`keys`, `store_output_as`) | `residuum agent-keys`, `~/.residuum/hub/agent-keys.toml.enc` |
| [MCP](mcp.md) | External tool servers (stdio + HTTP), reconciled against desired state | *(automatic — surfaced as regular tools)* | `config/mcp.json` |
| [Notifications](notifications.md) | Result routing from background tasks, and Web Push to the user's devices | `list_endpoints`, `list_conversations`, `switch_endpoint`, `send_message` | `config/channels.toml` |
| [Idle](idle.md) | Deactivates skills, sends agent-started turns to the web UI (or the chat `idle_channel` names), and injects a continuity message after user inactivity | *(automatic — no tools)* | `[idle]` in `config.toml` |
| [Background Tasks](background-tasks.md) | Sub-agents and scripts | `subagent_spawn`, `list_agents`, `stop_agent`, `message_agent` | `[background]` in `config.toml` (per-agent) and `hub/config.toml` (shared budget, hop limits), role skills in `skills/` or `team/skills/` |
| [Subconscious](subconscious.md) | Instruction-drift classifier that steers the agent | *(automatic — no tools)* | `[subconscious]` in `config.toml`, `SUBCONSCIOUS.md` |
| [Turn Control](turn-control.md) | Stop the running main-agent turn from any interface | *(no tools — a protocol/command control, not a tool)* | *(none)* |
| [Decision Model](system-one.md) | The shared System 1 model (TypeSafe, Ollama, or another `/v1/systemone` service) that answers typed questions, its status, and the Home notice while it's down | *(automatic — no tools)* | `[system_one]` in `hub/config.toml` |
| [Auto Mode](auto-mode.md) | Checks each tool call against plain-language rules before it runs; a blocked call is skipped and the agent told which rule | *(automatic — every tool call)* | `[auto_mode]` in `config.toml` |
| [Hub HTTP Surface](hub-http.md) | Every route the backend serves: the hub (including Web Push devices), team, and per-agent prefixes, how requests reach a hosted agent, the request guards, the embedded web app's caching and compression, and the hub WebSocket | *(no tools)* | *(none)* |
| [Self-Update, Rollback, and Startup Health](self-update.md) | Self-update with automatic rollback, and the readiness signal `residuum serve`/the rollback watchdog wait on | `residuum update`, `residuum serve`, `residuum stop` | *(none)* |
| [Residuum Cloud Tunnel and Remote Control Safety](cloud-tunnel.md) | The connection to the cloud relay, the agent list it is told, and the guard that refuses a remote shutdown or cloud-disconnect | *(none — Settings → All agents → Residuum Cloud)* | `[cloud]` in `hub/config.toml` |
| [Secure Tunnel and Certificates](secure-tunnel.md) | End-to-end encrypted remote access: the engine that terminates TLS, the ACME certificate manager, the pin service client and the identity checks | `residuum remote status`, `saved`, `reset-pins`, `email-reset`, `cancel-reset` | `[cloud]` in `hub/config.toml`, `hub/remote-access/` |
| [Remote Access and Device Pairing](remote-access.md) | Which browsers may reach this install through Residuum Cloud: the device gate, pairing a browser by link, approval or recovery code, the workbench handoff, and the cross-site rule | `residuum remote pair`, `devices`, `revoke` | `hub/remote-access.json` |
| [Microsoft Teams](teams.md) | Chat with the agent in Teams DMs, group chats, and channels | *(interface — no tools)* | `[teams]` in `config.toml`, `teams_state.json` |
| [Discord](discord.md) | Chat with the agent in Discord DMs and server channels | *(interface — no tools)* | `[discord]` in `config.toml`, `discord_state.json` |
| [Telegram](telegram.md) | Chat with the agent in Telegram private chats and groups | *(interface — no tools)* | `[telegram]` in `config.toml`, `telegram_state.json` |
| [A2A](a2a.md) | Lets other agents (including a user's own other instances) delegate tasks to this agent, and lets this agent delegate to them, over the Agent2Agent protocol | `list_agents`, `message_agent`, `stop_agent` (addresses `a2a:<name>`); `a2a_task_update` (A2A sessions only) | `[a2a]` in `hub/config.toml` (listener) and `config/config.toml` (visibility), `residuum a2a keys`, `config/agent-card.json`, `config/a2a.json` |
| [Config Loading & Startup Fallback](config-loading.md) | How `config.toml`/`providers.toml` load, what's fatal vs. skipped with a notice, and the last-known-good fallback when startup can't come up on the live files | *(operations — no tools)* | `hub/config.toml`, `config/config.toml`, `config/providers.toml`, and their `.last-known-good.toml` copies |

## What This Is Not

- Not API documentation. Tool parameter schemas live in the code.
- Not onboarding content. The `residuum-getting-started` skill handles first-run UX.
- Not a design rationale. [Design philosophy](../design-philosophy.md) explains the principles behind decisions. This directory explains *how things are meant to work*.
