# Hub HTTP Surface

The hub serves everything the backend offers from one router over its `AgentDirectory` (`crates/hub/src/http/`, built by `hub_router`). Every API path lives under `/api/`. The only paths outside it are the relay callback (`/cloud/callback`), webhooks (`/webhook/{agent}/{name}`), and the embedded web app (see [Embedded web app](#embedded-web-app)), which answers every other path. The gateway's listener serves the whole router. The artifacts listener serves its `/api` paths from the same router (see [Request guards](#request-guards)) and nothing else of it.

## Route layout

| Prefix | Serves |
|--------|--------|
| `/api/hub/...` | Things that exist once per process: agent lifecycle and status, the hub WebSocket, the user's mail with every agent, staged uploads, Web Push, hub config, secrets, agent keys, A2A caller keys, cloud, update, shutdown, tracing, timezone, the MCP catalog, onboarding, and the `hub` and `team` checkpoint repositories. |
| `/api/team/...` | The team folder: its file API (`/api/team/workspace/...`) and the workbench (`/api/team/workbench/...`). |
| `/api/agents/{name}/...` | Everything one agent owns, resolved on every request. |
| `/webhook/{agent}/{name}` | The named webhook of one agent. |

### Hub routes

| Route | Does |
|-------|------|
| `GET /api/hub/agents` | `{ "agents": [AgentSummary], "activity": { "<name>": AgentActivity }, "stopping": ["<name>"] }`. `agents` is sorted by name, and an empty list means the hub is not set up yet. `activity` has an entry for every agent. `stopping` names the agents whose stop has begun and not finished; their `state` still reads `running` (see [hub.md](hub.md#operations)). |
| `POST /api/hub/agents` | Creates and starts an agent from `{ name, description?, models_from?, providers_toml?, a2a_visibility? }`; `201` with its summary. `400` for an invalid name or request, `409` when the name exists. |
| `DELETE /api/hub/agents/{name}` | `{ "deleted": true, "checkpoint_id": ... }`. |
| `GET /api/hub/agents/deleted` | `{ "agents": [{ name, deleted_at, checkpoint_id }] }`: deleted agents that can be restored, newest deletion first. `deleted_at` is an RFC 3339 time and `checkpoint_id` the workspace checkpoint a restore uses by default. An agent that exists, or was restored, is not listed. |
| `POST /api/hub/agents/restore` | Restores a deleted agent from `{ name, checkpoint_id? }` and starts it when its `autostart` is on; `201` with its summary. Without `checkpoint_id` the files come from the checkpoint the deletion took. `404` when the name has no checkpoint history, `409` when an agent by that name exists, `400` for an invalid name, an unreadable body, or a `checkpoint_id` the agent's history doesn't have. See [Agent Creation, Deletion and Restore](agent-lifecycle.md#restoring-a-deleted-agent). |
| `POST /api/hub/agents/{name}/start`, `/stop`, `/restart` | The agent's new summary. `/restart` accepts `?force=true` (or `{"force": true}` in the JSON body) to interrupt an in-flight turn immediately; without `force`, restarting a busy agent queues the restart for the end of the turn and includes `"restart_pending": true` in the response. |
| `PATCH /api/hub/agents/{name}` | Sets `autostart` and/or `a2a_visibility` (at least one); the agent's new summary. |
| `POST /api/hub/stop-all` | Stops every running or starting agent and leaves the hub running. `200` with `{ stopped, failed }` when all stopped, `500` with the same body when some did not. Reachable over the tunnel, since the hub keeps running and agents can be started again. |
| `GET /api/hub/status` | `{ version, uptime_secs, tunnel, agents }`. `tunnel` has the shape of `GET /api/hub/cloud/status`; `agents` counts `starting`, `running`, `stopped`, and `failed` agents. |
| `GET /api/hub/ws` | The hub WebSocket, below. |
| `GET /api/hub/events?before=&after=&limit=` | The team event log, newest first: `{ boot_id, events, next_before }`. See [Team events](#team-events). |
| `GET /api/hub/overview` | What Home shows about every agent: `{ boot_id, agents }`. See [Team overview](#team-overview). |
| `GET /api/hub/mail/threads`, `GET /api/hub/mail/threads/{ref}`, `POST /api/hub/mail/threads/{ref}/reply`, `POST /api/hub/mail/threads/{ref}/read`, `POST /api/hub/mail/threads/{ref}/archive`, `POST /api/hub/mail/threads/{ref}/restore`, `POST /api/hub/mail/send` | The user's mail with every agent, read from and written to their inbox files. See [Mail](#mail). |
| `POST /api/hub/uploads?filename=<name>` | Stages one file, sent as the raw request body, and answers `{ id, filename, size }`. See [Staged uploads](#staged-uploads). |
| `GET /api/hub/push/key`, `GET`/`PUT /api/hub/push/devices`, `PATCH`/`DELETE /api/hub/push/devices/{id}`, `POST /api/hub/push/devices/{id}/test` | Web Push: the signing key and the devices that receive notifications, below. |
| `GET`/`PUT /api/hub/config/raw`, `PATCH /api/hub/config/patch`, `POST /api/hub/config/validate` | The hub's `config.toml`. |
| `POST /api/hub/config/complete-setup` | Onboarding: writes the hub config, the team layer, and the first agent's directory, then the hub starts that agent (see [hub.md](hub.md#start-up-and-shutdown)). `409` when an agent already exists. |
| `POST /api/hub/providers/models` | Lists the models a provider offers from the settings in the request, with no agent. `secret:` keys resolve against the hub's secret store. |
| `POST /api/hub/system-one/models` | Lists the model names a [decision model](system-one.md) provider accepts, from `{ provider, url?, model?, api_key?, keep_alive? }` (the settings form's values, saved or not). Answers `{ models: [{ id, description }], error? }`, with a plain-language `error` when the list can't be read. `secret:` keys resolve against the hub's secret store. |
| `POST /api/hub/system-one/test` | Asks the decision model the same body describes one small question, without touching the running service or its status. Answers `{ ok, message, answered_by? }`; `message` says what happened in plain words. |
| `GET`/`POST /api/hub/secrets`, `DELETE /api/hub/secrets/{name}` | Secret names and writes. |
| `GET`/`POST /api/hub/agent-keys`, `DELETE /api/hub/agent-keys/{name}` | Agent keys (see [agent-keys.md](agent-keys.md)). |
| `GET`/`POST /api/hub/a2a/keys`, `DELETE /api/hub/a2a/keys/{name}` | A2A caller keys (see [a2a.md](a2a.md)). |
| `GET /api/hub/cloud/status`, `POST /api/hub/cloud/connect`, `POST /api/hub/cloud/disconnect` | The relay tunnel and signing in to it (see [cloud-tunnel.md](cloud-tunnel.md)). |
| `GET /api/hub/pairing/state`, `POST /api/hub/pairing/requests`, `.../requests/poll`, `.../redeem`, `.../recovery`, `.../handoff` | How a browser becomes a paired device. The only API an unpaired remote browser can reach (`handoff` on the workbench host only). See [remote-access.md](remote-access.md). |
| `GET /api/hub/devices`, `DELETE /api/hub/devices/{id}`, `POST /api/hub/devices/pending/{id}/approve` and `/deny`, `POST /api/hub/devices/recovery-codes`, `POST /api/hub/devices/workbench-handoff`, `POST /api/hub/remote-access/pair-link` | Paired browsers, waiting requests, recovery codes, and the first device's pairing link (local requests only). See [remote-access.md](remote-access.md). |
| `GET /api/hub/update/status`, `POST /api/hub/update/check`, `/apply`, `/restart` | Self-update (see [self-update.md](self-update.md)). |
| `POST /api/hub/shutdown` | Graceful shutdown of the whole process. Refused over the tunnel. |
| `GET /api/hub/tracing/status` and the rest of `/api/hub/tracing/...` | Tracing and diagnostics. |
| `GET /api/hub/system/timezone`, `GET /api/hub/mcp-catalog` | The detected timezone and the MCP catalog. |
| `/api/hub/checkpoints...` | Checkpoints of the `hub` and `team` repositories (see [checkpoints.md](checkpoints.md)). |

`AgentSummary` is `{ name, state, last_error, autostart, role, a2a_visibility }`. `state` is `starting`, `running`, `stopped`, or `failed`; `last_error` is an `AgentLastError` while the state is `failed` and `null` otherwise. A change in an agent's activity or stopping set never changes its summary.

`AgentLastError` is `{ message, kind, reason, at }`. `message` is the plain-language text for the user, which wraps the failure with what to do next. `reason` is the underlying error text alone. `kind` says what sort of failure it was, so a client can offer the matching next step: `config` (start-up rejected the agent's configuration), `port_conflict` (another agent holds its Teams port), `crash` (the agent panicked, or its event loop ended on its own), or `other`. `at` is an RFC 3339 time.

`AgentActivity` is `{ busy, busy_since, unread }`. `busy` is true while a main turn runs and `busy_since` is when that turn began, as an RFC 3339 time, or `null` while none runs. `unread` counts main-conversation replies published while no web client had the agent's WebSocket open, judged as each reply goes out; a socket a workbench page opens through the artifacts origin doesn't count as a web client.

A lifecycle request is always made on the user's behalf. Errors are `{ "error": message }` with `404` for an unknown agent, `400` for an invalid name or request body, `409` for a name that exists or an agent in the wrong state, `503` for `start`, `restart`, or `create` refused because the hub is shutting down (see [hub.md](hub.md#start-up-and-shutdown)), and `500` for a failure the user can read in the message.

### Mail

The mail routes read and write each agent's inbox files directly (see [Inbox](inbox.md)), so every agent answers in any state. A message is named by a ref, `<agent>/<kind>/<id>`: `user` for an item in the agent's `inbox/user/` (a message the agent sent the user), `agent` for one in its `inbox/agent/` (a message to the agent). In a path a ref is percent-encoded as one segment, such as `scout%2Fuser%2F20260930_report`. A thread is a root message and every message whose `in_reply_to` chain reaches it; its `thread_id` is the root's ref. Every thread route takes the ref of any message in the thread, and answers with the whole thread and its canonical `thread_id`. A message the user sent to several agents is one copy per recipient's `inbox/agent/`, all with the same id, and shows as one message whose ref is the copy of the recipient whose name sorts first.

| Route | Answers |
|-------|---------|
| `GET /api/hub/mail/threads?folder=inbox\|sent\|archived&agent=<name>&before=<cursor>&limit=<n>` | `MailThreadPage` `{ threads: [MailThreadSummary], next }`. Every parameter is optional: `folder` defaults to `inbox`, and `agent` limits the list to threads that agent is in. |
| `GET /api/hub/mail/threads/{ref}` | `MailThread` `{ thread_id, subject, participants, messages, recipients_for_reply }`, the root message first, then the rest oldest first. |
| `POST /api/hub/mail/threads/{ref}/reply` with `{ body, attachments }` | `{ message: MailMessage }`. Sends the reply-all: to `recipients_for_reply`, titled `Re: <subject>` (no stacked `Re:`), answering the thread's latest message. |
| `POST /api/hub/mail/threads/{ref}/read` | `204`. Marks every message an agent sent in the thread read. |
| `POST /api/hub/mail/threads/{ref}/archive` | `204`. Moves every message an agent sent in the thread, with its attachments, to the archive. |
| `POST /api/hub/mail/threads/{ref}/restore` | `204`. Moves them back to the active inbox. |
| `POST /api/hub/mail/send` with `{ to, subject, body, attachments }` | `{ thread_id }`. Writes one copy of the message to each agent in `to` (folder names, at least one). A blank `subject` becomes the body's first line. |

Folders follow the messages the agents sent: a thread is in `inbox` when one of them is active, in `archived` when it has some and all are archived, and in `sent` when it holds a message of the user's, so a thread can be in `inbox` and `sent` at once and a thread no agent answered is only in `sent`. Archiving and restoring touch only the agents' messages to the user, never the agents' copies of the user's messages. Agent-inbox items that the user didn't write (source other than `web` or `cli`: pulses, cron, webhooks, artifacts, system notes) are not mail.

- `MailThreadSummary` is `{ thread_id, subject, participants, message_count, latest_at, snippet, unread, has_attachments, in_inbox, in_sent, archived }`. `subject` is the root's title, `participants` every agent in the thread, `snippet` the latest message's body as plain text, at most 140 characters, and `unread` whether an active message from an agent is unread.
- `MailMessage` is `{ ref, from, to, at, title, body, attachments, in_reply_to, read, archived, seen_by }`. `from` is `{ kind: "user" }` or `{ kind: "agent", agent }`. `to` lists the recipients of a message of the user's and is empty for an agent's. `read` is always `true` for the user's own messages. `seen_by` is `[{ agent, seen }]` for a message of the user's, one entry per recipient, `seen` once that agent's copy is read or archived, and empty for an agent's. `in_reply_to` is a ref or `null`.
- `at` and `latest_at` are RFC 3339 with an offset, such as `2026-03-08T03:30:00-04:00` (`Z` for UTC). Items store a naive local time to the minute; the hub reads it in its configured timezone on every request. A time that occurred twice (a DST fall-back) takes its first occurrence, and a time that never occurred (a spring-forward gap) moves forward by the length of the gap.
- `attachments` is `[{ filename, size, content_type, url, agent, path }]`. `url` serves the bytes from the owning agent's routes: `/api/agents/{agent}/inbox/{id}/attachments/{index}` for a message an agent sent, `/api/agents/{agent}/inbox/agent/{id}/attachments/{index}` for a copy of the user's message. Both serve a stopped or failed agent and find the file whether the item is active or archived. `path` is the file's path in that agent's workspace, as it is now (under `archive/` once archived).

Send and reply name their files by staged upload ids (see [Staged uploads](#staged-uploads)). Each recipient's copy gets its own copy of the files, and the staged uploads are removed once the message is written; a send that fails keeps them. Writing is all or nothing: when one copy fails, the copies already written are removed.

A thread list is newest first by the time of each thread's latest message, then by `thread_id`. A page holds `limit` threads, 50 when it isn't given, and a limit above 200 is treated as 200. `next` is `null` on the last page. Otherwise it is an opaque string to pass as `before` to get the page that follows; it carries the time and `thread_id` of the page's last thread, so the next page starts after that position even if the thread has since changed. An agent inbox directory that can't be read leaves that agent's messages out and is logged at `warn`.

Errors are `{ "error": message }`: `400` for a `folder` other than the three, an `agent` that names no agent, a `limit` that is not a whole number of at least 1, a `before` the hub didn't issue, a body that can't be read, a send with no recipients or an unknown one, a blank body, or an attachment id that names no staged upload (expired or already sent); `404` for a ref that doesn't parse or names no message; and `500` when the files can't be read or written. A partial read, archive or restore failure is `500` naming each message that failed. Read, archive and restore count the unread messages of every agent that wrote in the thread again, so their overviews' `inbox_unread` follows; a send or reply writes only agents' `inbox/agent/`, which no count reads.

### Staged uploads

`POST /api/hub/uploads?filename=<name>` takes one file as the raw request body and stages it in the hub directory, under `uploads/`, so it works while no agent runs. The answer is `{ "id", "filename", "size" }`, and the id identifies the staged file to whatever uses it. The `filename` must be a base name: an empty name, `.`, `..`, a name with `/` or `\`, or one with a control character is `400`. An empty body is `400`, and a body over 50 MB is `413`. A failure to write the file is `500`.

A staged upload is kept for 24 hours and removed after that. The hub removes expired uploads at startup and before each new upload is staged. Each upload is one directory holding its content, as a file under the name the client gave it, and a `meta.json` with its filename, size, content type, and creation time.

The web chat names its files the same way. Its WebSocket `send_message` frame carries `attachments`, a list of upload ids (omitted when empty), and never file bytes. The gateway resolves every id before it copies any file. Repeated ids count once. An unknown or expired id refuses the whole message with a `message_refused` frame (see [turn-control.md](turn-control.md#the-main-conversation-stream)), and so does a file that fails to copy. Each file that is copied becomes a companion agent-inbox item, as described in [inbox.md](inbox.md#uploads-and-attachments). Once the message is published, the gateway removes each staged upload it used. A refused message keeps its uploads, so the client can retry the send.

### Web Push devices

The push routes register browsers and installed apps for notifications and say how delivery to each is going (see [Notifications](notifications.md#web-push) for what is sent, the signing key, and how failures are handled). They are open over the relay tunnel, so a phone on Residuum Cloud manages its own notifications.

| Route | Answers |
|-------|---------|
| `GET /api/hub/push/key` | `{ public_key }`: the hub's VAPID public key as base64url, which a browser subscribes with (`applicationServerKey`). The key is created the first time it is asked for. |
| `GET /api/hub/push/devices` | `{ devices: [PushDevice] }`, oldest first. |
| `PUT /api/hub/push/devices` | Registers a device from `{ subscription, label?, preferences?, previous_endpoint? }` and answers `{ device }`. `subscription` is the browser's `PushSubscription` JSON (`endpoint` and `keys.p256dh`/`keys.auth`). A subscription with the same `endpoint` updates the existing device, keeping its `id` and delivery history, so the call can be repeated. `previous_endpoint`, instead, matches the device that had *that* endpoint — for a browser-rotated subscription (`pushsubscriptionchange`), which arrives under a new endpoint but should still update the same device. A new device without a `label` is called "Unnamed device"; one without `preferences` gets the defaults; an existing device keeps what the request doesn't name. |
| `PATCH /api/hub/push/devices/{id}` | Changes `{ label?, preferences? }` (at least one) and answers `{ device }`. |
| `DELETE /api/hub/push/devices/{id}` | `204`. The device stops receiving notifications; the browser's own subscription is the browser's to cancel. |
| `POST /api/hub/push/devices/{id}/test` | Sends the test notification and answers `{ delivered, error }` once the push service has accepted or refused it. A refusal is a `200` with `delivered: false` and the reason in `error`. |

`PushDevice` is `{ id, label, created_at, last_success_at, last_failure, preferences }`. `created_at` and `last_success_at` are RFC 3339 times (`last_success_at` is `null` until a notification has reached the push service), and `last_failure` is `{ at, status, message }` or `null` (see [Notifications](notifications.md#delivery)). `preferences` is `{ inbox_item, agent_failed, outbound_unreachable, reply_while_away }`, all booleans. A request's `preferences` may name only some of them. The subscription's address and keys are never returned.

Errors are `{ "error": message }`: `400` for a body that can't be read, a blank `label`, a `PATCH` that sets nothing, or a subscription whose `endpoint` isn't an `https:` address or whose `p256dh` (a 65-byte P-256 public key) or `auth` (16 bytes) key is malformed; `404` for an unknown device; and `500` when the key or devices file can't be read or written, with a message that names the file.

### Team events

`GET /api/hub/events?before=<id>&after=<id>&limit=<n>` serves the hub's in-memory team event log (see [Team event log](hub.md#team-event-log)) as `{ boot_id, events, next_before }`. `events` are entries, newest first, each `{ id, at, agent, kind, level, summary, target }`. `boot_id` is the hub process's id, the one `hub_boot` announces; a client that sees it change holds events from an earlier process and starts over.

All three parameters are optional. `before` returns only entries with a lower id, and `after` only entries with a higher id, so `after` with a client's newest id returns what it has not seen. A page holds `limit` entries, 50 when it isn't given, and a limit above 200 is treated as 200. When more entries match than fit, the page holds the newest ones and `next_before` is the id of its oldest entry: pass it as `before`, with the same `after`, for the page that follows. `next_before` is `null` when nothing older matches.

Errors are `{ "error": message }`: `400` for a `before` or `after` that is not a whole number, and for a `limit` that is not a whole number of at least 1.

### Team overview

`GET /api/hub/overview` serves what the hub keeps about each agent beyond its state, activity and summary (see [Team overview](hub.md#team-overview)) as `{ boot_id, agents }`. `agents` has one overview per agent, sorted by name, in every state, and `boot_id` is the hub process's id, the one `hub_boot` announces. An overview is:

```
{
  name,
  last_message: { role: "user" | "assistant", preview, at, at_precision: "minute" | "day" } | null,
  live_sessions: [{ address, run_id, category, source_label, purpose, state, started_at }],
  upcoming: [{ kind: "pulse" | "action", name, at }],
  inbox_unread: number,
  outbound_problems: [{ task_id, remote_agent, status_text, unreachable_since }]
}
```

`preview` is plain text on one line of at most 200 characters. `at` is RFC 3339 with the hub timezone's offset. `upcoming` is at most three runs, soonest first. `status_text` is a string or `null`, and `unreachable_since` is RFC 3339 in UTC. `source_label` is what started the session (`pulse:email_check`, `artifact:notes`). The request always answers `200`: a part that can't be read is logged and shown as empty. It counts every agent's user inbox again and reads a stopped agent's parts from its files. A client fetches it when it connects to the hub WebSocket, and again after an `agents_snapshot` that was sent because the connection fell behind, and replaces its copy of an agent's overview with each `agent_overview` frame.

### Team routes

`/api/team/workspace/...` is the workspace file API (`files`, `file`, `raw`, `tree`, `read`, `validate`, `dir`, `move`) over the team folder alone, with every path relative to `team/`. Writes are attributed to the user and coordinated with agent writes (see [team-files.md](team-files.md)). A write that changes the team's `AGENTS.md` or `USER.md` makes every running agent reload its workspace. `/api/team/workbench/info`, `/api/team/workbench/artifacts`, and `DELETE /api/team/workbench/artifacts/{name}` serve the workbench (see [workbench.md](workbench.md)).

### Agent routes

`/api/agents/{name}{rest}` reaches the agent's own routes. The hub removes `/api/agents/{name}` and hands the request, with its query and body, to the agent's router at `/api{rest}`; the exception is `/api/agents/{name}/ws`, which is the agent's WebSocket (`/ws`) and carries the protocol unchanged. So `/api/agents/scout/status` is the agent's `/api/status`, `/api/agents/scout/files/{id}` its `/api/files/{id}`, and `/api/agents/scout/sessions` its `/api/sessions`. The file URLs the agent puts in messages and frames use this form, so a client uses them as given.

The agent's socket takes one query parameter, `watch_only`. `?watch_only=true` opens a socket that only follows files: it takes the same subscriptions and watches as any other socket, but it is not a client, so it does not reset the agent's unread count or count as someone being connected. Any other value, or no parameter, is an ordinary client socket.

An agent's routes come in two groups:

- **File routes** work on a running, stopped, or failed agent, because they only read and write the agent's files on disk. They are the repair routes, which let the user fix a configuration (`config/...`, `providers/...` including `providers/models`, `mcp/...`, `workspace/...`, and `checkpoints...` for the agent's `workspace` and `agent_config` repositories), and the routes that show what the agent kept: `chat/history` (recent messages, and `?episode=` for an archived episode of the main conversation, each segment carrying a `next_cursor` to the next-older one; a session run's episode, such as a pulse's, shares the episodes directory but is never a cursor and answers `404` when asked for by id; an assistant message carries the model's readable reasoning as a `thinking` array of strings when it produced some, see [Turn Control](turn-control.md#the-main-conversation-stream); a user message that came with files carries them as an `attachments` array of `{ item_id, filename, size, content_type, path }`, and `path` is where the file is now: under `archive/` once the agent has archived its companion item, and the recorded path while the file is in neither place), `usage` and its record and summary routes (see [Usage](#usage)), `context` (the latest context breakdown, see [Context breakdown](#context-breakdown)), the inbox attachments (`inbox/{id}/attachments/{index}` for a user-inbox item, `inbox/agent/{id}/attachments/{index}` for an agent-inbox item), `a2a/agents/raw` (`GET` and `PUT`), and the file links: `files/workspace?path=...`, the durable link to a file inside the workspace, and `files/{id}`, the token link to a file outside it, which expires an hour after it was sent (see [Browser landings](#browser-landings)). A running agent serves token links from its live registry; a stopped or failed agent's are served from the registrations it saved in its `file_links.json`. Requests and responses have the same shape in every state. A write to a stopped or failed agent only touches disk, and the agent reads it when it next starts; a write to a running agent signals it to reload where that applies, as a config or A2A settings write does. A stopped or failed agent's `chat/history`, `usage`, `context`, inbox attachments, `a2a/agents/raw`, and file link routes never open its checkpoint repositories, so they answer even when those can't be opened; the raw A2A settings write opens them to take its checkpoint and, when it can't, saves without one and logs a warning. The repair routes do open them, and answer `500` naming the checkpoint history when they can't.
  The MCP OAuth routes are repair routes too: `GET /api/agents/{name}/mcp/oauth/status`, `POST .../{server}/authorize`, `GET .../callback`, and `POST .../{server}/cancel` and `/disconnect`. They read the saved server entry in every agent state, persist or clear its credentials, and additionally disconnect/reconnect the live registry when the agent is running. See [MCP OAuth](mcp.md#oauth-for-http-servers).
- **Live routes** need the agent to be running: `ws`, `status`, `sessions...`, `scheduled/...` (the Schedule place's pulses and actions, including `POST scheduled/pulses/{pulse}/fires/{fire_id}/stop`, see [heartbeats.md](heartbeats.md#pulse-fires)), `agent-inbox`, `memory/search`, `model/complete`, and `a2a/{agents,status,card,outbound...}`. `status` reports the running process, so it answers `409` for an agent in any other state. Besides `mode`, `version`, `features` and the checkpoint repositories' stats, it carries `live_updates`: how file changes in the agent's directory reach open pages and the agent's watchers, `starting`, `native` (operating system notifications), `polling` (the fallback, up to 2 seconds late) or `off` (see [Change feed](workbench.md#change-feed)).

### Usage

`GET /api/agents/{name}/usage/records?from=&to=&component=&limit=` answers `{ "records": [...] }`: the agent's model request attempts as they are recorded in its usage files (see [Turn Control](turn-control.md#turn-progress-and-usage-totals)), newest first. Each record has the fields the file stores (`recorded_at`, `component`, `conversation` when it is set, `provider`, `model`, `outcome`, and `usage` when the call reported any) and `estimated_cost_usd`: what the record's usage is estimated to cost at the hub's prices, or `null` when it has no usage or its model has no price. `from` and `to` are RFC 3339 times. The window includes `from` and excludes `to`; `to` defaults to now and `from` to a week before `to`. `component` keeps one component by name: `main`, `session`, `observer`, `reflector`, `subconscious`, `system_one` or `web_model`. `limit` defaults to 500, and a larger one is clamped to 5000.

`GET /api/agents/{name}/usage/summary?from=&to=&group_by=` answers `{ from, to, groups, total }` over the same window, with the same defaults. `group_by` is `component` (the default), `model` (`provider/model`) or `day` (the UTC date). `groups` are sorted by key, and `total` covers every attempt, with the key `total`. Each group is:

```
{
  key, attempts, failed_attempts,
  uncached_input_tokens, cache_read_tokens, cache_write_tokens, cache_write_long_tokens,
  output_tokens, reasoning_tokens,
  cache_hit_rate, estimated_cost_usd, unpriced_attempts
}
```

`attempts` counts every request sent, failed ones included, and the token fields sum what those attempts reported, counting zero for a count that wasn't reported. `cache_write_long_tokens` is the part of `cache_write_tokens` written with a 1-hour TTL; the cache writes at the default TTL are the rest. `cache_hit_rate` is the cache reads as a share of all input tokens (uncached input, cache reads and cache writes, which already include the 1-hour part), to six decimal places, and `null` when the attempts reported no input. `estimated_cost_usd` sums the priced attempts and is `null` when none was priced. `unpriced_attempts` counts the attempts that reported usage but whose model has no price.

Errors are `{ "error": message }`: `400` for a `from` or `to` that isn't an RFC 3339 time, a `from` that isn't before `to`, a `component` that isn't one of the names, a `limit` that isn't a whole number of at least 1, or a `group_by` other than the three; and `500` when the usage files can't be read, with the details in Residuum's logs. The routes answer in every agent state and never open a checkpoint repository.

### Context breakdown

`GET /api/agents/{name}/context` answers the context breakdown the agent saved after its latest main turn or memory change between turns (see [Turn Control](turn-control.md#turn-progress-and-usage-totals)): an estimate of what its next model request is made of, the same figures `/context` replies with. It reads `memory/context_breakdown.json`, so it answers in every agent state, never waits for a running turn, and never opens a checkpoint repository. The answer is one object:

```
{
  computed_at,
  identity_tokens, harness_tokens, memory_pipeline_tokens,
  skills_index_tokens, active_skills_tokens,
  system_tool_tokens, mcp_tool_tokens,
  history_tokens, history_count, status_line_tokens,
  image_count, image_tokens, reasoning_tokens,
  total_tokens
}
```

`computed_at` is when the breakdown was computed (RFC 3339, UTC). The token fields are estimates at about four characters to a token. `history_tokens` is the history as it is sent, without its status lines, which `status_line_tokens` counts; `history_count` is its message count. `image_count` is the images the request sends (none for a text-only model), each counted as 1,600 tokens in `image_tokens`. `reasoning_tokens` is the earlier reasoning the provider sends back. `total_tokens` is every token field above added up, the estimate of the whole request. Errors are `{ "error": message }`: `404` when no turn has saved a breakdown yet, and `500` when the file can't be read or parsed, with the details in Residuum's logs.

### Files an agent wrote

The routes that answer with the bytes of a file an agent wrote (`files/{id}`, `files/workspace?path=...`, `inbox/{id}/attachments/{index}`, `inbox/agent/{id}/attachments/{index}`, `workspace/raw` and `checkpoints/{id}/file`, with the team's `/api/team/workspace/raw` and the hub's `/api/hub/checkpoints/{id}/file`) send it inline with the type its extension names, plus `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox allow-scripts allow-popups allow-downloads` (`mark_agent_file` in `crates/hub/src/file_server.rs`). An agent can be steered by what it read into writing an HTML or SVG file, and a link to it opens it as a page. The sandbox gives that page an opaque origin of its own, so it opens, renders and runs its scripts, opens links in new tabs and starts downloads, but it can't read the hub's cookies or storage or call the hub's API as the user. A PDF gets `nosniff` but no sandbox, because Chromium's PDF viewer won't show a PDF in a sandboxed page; it relies on the browser's PDF viewer to keep the file's own scripts away from the hub's origin. An image, audio or video the app shows inside a page (`<img>`, `<audio>`) is unaffected, since a response's policy applies only when it is opened as a page.

Resolution answers before the agent's router sees the request:

| Condition | Response |
|-----------|----------|
| Unknown agent | `404 { "error": "no agent named '<name>'" }` |
| Agent not `running` (on a live route) | `409 { "error": "<name> is <state>", "state": "<state>" }` |

`POST /webhook/{agent}/{name}` is handled by that agent's `/webhook/{name}` route under the same rules. Any other method answers `405` with `Allow: POST` and `{ "error" }`, and `/webhook` or `/webhook/{agent}` with no webhook name answers `404` with `{ "error" }` giving the address's shape, without asking the agent. A browser opening any `/webhook` address is redirected instead (see [Browser landings](#browser-landings)).

### Browser landings

People open some of these addresses in a browser tab: a file link from a chat, an inbox attachment, a webhook address copied from Settings. When such an address can't serve what was asked, a browser opening it in a tab (`Sec-Fetch-Dest: document`, or no fetch metadata and an `Accept` asking for HTML) is redirected (`303`, `Cache-Control: no-store`) to the place in the web app that shows what happened, with a `notice` code the app turns into a toast (`crates/net/src/browser_landing.rs`; the words are in `web/src/lib/landing-notices.ts`, so a link can't put its own text in front of the user). A script's `fetch` or an image or frame load keeps its JSON error.

| Address | What happened | A tab goes to |
|---------|---------------|---------------|
| `/api/agents/{name}/files/{id}` | The token link expired (an hour after it was sent), or its file is gone | `/agent/{name}?notice=file-link-expired`; a fetch gets `404 { "error" }` |
| `/api/agents/{name}/files/workspace?path=...` | The file is missing, unreadable, blocked from links or outside the workspace | `/agent/{name}/files?panel=file:<path>`, where the file panel shows what became of it; a fetch gets `{ "error" }` with `404`, `403` or `500` |
| `/api/agents/{name}/inbox/{id}/attachments/{index}`, `/api/agents/{name}/inbox/agent/{id}/attachments/{index}` | The item or its attachment is gone | The item's thread, `/inbox?thread=<percent-encoded ref>&notice=inbox-attachment-missing` (the ref is `{name}/user/{id}` or `{name}/agent/{id}`); a fetch gets `404 { "error" }` |
| `/webhook`, `/webhook/{agent}`, `/webhook/{agent}/{name}` | Any `GET` from a tab | `/agent/{agent}?settings={agent}/connections&notice=webhook-address` (the agent's webhooks), or `/home?notice=webhook-address` when the address names no valid agent |
| Any live `/api/agents/{name}/...` route | The agent isn't running | `/agent/{name}?notice=agent-stopped`, whose page shows its state and Start |
| Any `/api/agents/{name}/...` | There's no such agent | `/agent/{name}` (the app says there's no agent by that name), or `/home` for a name that can't be an agent's |

The redirects name app paths on the same host. The artifacts listener, which serves `/api` from this router, points them at the web app's origin instead (see [workbench.md](workbench.md#the-artifacts-listener)). Where a host has no app to hand off to, a navigation gets one shared page instead (`browser_landing::fallback_page`): the wordmark, a title, plain words, and an Open link when the app's address is known, styled from the app's own design tokens (read from `web/src/styles/tokens.css` at build time). Another origin can't load the app's bundled fonts, so it falls back to the system UI font. The artifacts listener, the workbench host's device gate and the Residuum Cloud instance host use it.

### Sessions started by artifacts

A session runs on one agent, so an artifact names it (`residuum.sessions.start({ agent, prompt })`, see [workbench.md](workbench.md)) and the start goes to `POST /api/agents/{name}/sessions`. An unknown agent answers `404` and one that isn't running answers `409`. `POST /api/sessions`, which names no agent, answers `400` with a message explaining that. The session's live frames come from the hub WebSocket's [session relay](#session-relay), whichever agent it runs on: `subscribe_artifact_sessions` before the start request follows every session the artifact starts.

## Request guards

- The **device gate** covers the main listener and the artifacts listener. A remote request (one the secure tunnel's engine marked) needs a paired device's credential, except the pairing page, its assets and the pairing API, and a state-changing request or socket upgrade must also pass the remote cross-site rule. Local requests are untouched. See [remote-access.md](remote-access.md).
- The **cross-site guard** covers every route on both listeners: state-changing requests and WebSocket upgrades from another site are refused with `403` (see [workbench.md](workbench.md#security-model)).
- The **remote-control guard** covers `POST /api/hub/shutdown` and `POST /api/hub/cloud/disconnect` (see [cloud-tunnel.md](cloud-tunnel.md)): a remote request is refused with `403`.
- The **artifacts-origin block list** covers `/api/hub/shutdown`, `/api/hub/stop-all`, `/api/hub/update/check`, `/api/hub/update/apply`, `/api/hub/update/restart`, `/api/hub/config/complete-setup`, `/api/hub/cloud/connect` and `/api/hub/cloud/disconnect`, and everything at and under `/api/hub/devices` and `/api/hub/remote-access`. The artifacts listener serves `/api` by handing requests to this router in-process, marked by an internal request extension that a client can't send, and a marked request to one of these routes is refused with `403` and `{ "error" }`. A marked agent socket (`/api/agents/{name}/ws`) doesn't count as a client for the agent's unread count or connected state. The same routes work on the gateway. See [API forwarding](workbench.md#api-forwarding).

## Embedded web app

The web app is embedded in the binary (`web/dist/`, served by `crates/hub/src/web/assets.rs`) and answers every path the routes above don't claim. A path naming an embedded file serves that file. A path with no dot that doesn't start with `api` or `ws`, a client-side route such as `/agent/atlas/files`, serves `index.html` so the app's router takes over, and the app shows its Not Found page for a route it doesn't have. Every other path answers `404`, in the form its asker reads:

- An unknown `/api` or `/ws` path answers the API's `{ "error" }` JSON, so a client calling a missing endpoint sees the failure rather than HTML.
- A browser opening a missing file in a tab (the same test as [Browser landings](#browser-landings)) gets `index.html` with status `404`, so the app shows its Not Found page there too.
- Anything else, such as a missing script or image, gets a plain-text `not found`.

| Files | `Cache-Control` | Validator |
|-------|-----------------|-----------|
| Everything under `/assets/`, which the build names by content hash | `public, max-age=31536000, immutable` | None. |
| HTML documents: `index.html`, also when it answers a client route or a page load of a missing file | `no-cache` | None. |
| Every other embedded file: `/sw.js`, `/manifest.webmanifest`, the icons, `favicon.svg`, `mcp-catalog.json` | `no-cache` | A strong `ETag` from a hash of the file's content. |

A `GET` or `HEAD` for a file with an `ETag` whose `If-None-Match` lists that `ETag` (or `*`; a `W/` prefix on the client's copy is ignored) gets `304` with no body, carrying the `ETag`, `Cache-Control`, and `Vary`. An HTML document has no `ETag` and never answers `304`, so a browser always fetches it whole.

JavaScript, CSS, JSON, SVG, and the web manifest are compressed with brotli or gzip, whichever the request's `Accept-Encoding` prefers. They carry `Vary: Accept-Encoding` whether or not the request accepted compression, and a file has the same `ETag` in every encoding. HTML and images are never compressed. API responses are not compressed.

HTML documents carry a `Content-Security-Policy`: `img-src 'self' data: blob:; media-src 'self' blob:; object-src 'none'; frame-src 'none'; form-action 'self'`. The policy is the one line of `web/app-shell-csp.txt`, which the hub compiles in and the web app's mock servers send with their HTML too, so the web app's end-to-end suite runs under it and fails a test whose page breaks it. Images and audio or video load only from the hub itself (agent files under `/api/agents/{name}/files/`, the app's own icons) or from `data:` and `blob:` URIs the app builds, the app embeds no plug-ins or frames, and a form posts nowhere but the hub. An agent's reply is text a model wrote after reading things it may not have chosen, so it can name an image on another server whose URL carries what the agent knows; a browser would request it the moment the reply is shown. The web app already shows such an image as a link (see [Images in replies](#images-in-replies)), and the policy is the browser's own refusal of anything that gets past that. The policy allows every image on the hub's own origin, so it doesn't stop a reply's image from calling a hub route; the web app's rendering does. Scripts, styles, fonts and connections keep the browser's defaults. Only the hub's HTML documents carry the policy: the workbench's artifacts are served by the artifacts listener on their own origin and load whatever their author put in them (see [workbench.md](workbench.md#the-artifacts-listener)).

### Images in replies

The web app renders message text (agents' replies, messages between agents and sessions, inbox items) as sanitized Markdown (`web/src/lib/markdown.ts`). Only an agent's file on the hub (`/api/agents/{name}/files/{id}` or `/api/agents/{name}/files/workspace?path=…`, the addresses the gateway gives files an agent shares) and `data:` images show as images. Any other image is not loaded, whether it is on another server or names another of the hub's own addresses: it shows as a link reading "Image" and then its alt text, or its address when it has none, which opens the address in a new tab when followed. Nothing is requested until the user follows the link, so a reply can't make the browser send what the agent knows to another server, or call a hub route that acts on a `GET` (such as `/cloud/callback`), just by being shown. An image inside a link shows as that text inside the link, and an image left with no address (the sanitizer removes a `javascript:` or `blob:` one) shows as that text alone. A reply that opens with `<frameset>`, which the browser's parser puts in place of the page body, leaves the sanitizer nothing to return and shows as its plain text. Video, audio and their sources and tracks, `picture`, image maps (`map`, `area`), and the `srcset`, `background` and `poster` attributes are removed, keeping any text they hold.

The web app's service worker is the embedded file `/sw.js`. It is served from the root, so its scope is the whole app and the response needs no `Service-Worker-Allowed` header, and it is served as JavaScript with the `no-cache` and `ETag` of any other root file, which is how a browser sees that the app was rebuilt. A browser registers it only from a secure context (HTTPS, or localhost). It holds the app shell and never handles `/api`, the sockets, `/webhook` or `/cloud/callback`.

Through Residuum Cloud the secure tunnel's engine serves this router in-process, so the browser's `Accept-Encoding` and `If-None-Match` reach it unchanged and the answer's headers and body go back as produced (see [Secure Tunnel and Certificates](secure-tunnel.md#the-engine)).

## Hub WebSocket

`/api/hub/ws` sends JSON frames tagged by `type`, and accepts `watch_team`, `presence`, `ping` and the session subscriptions of the [session relay](#session-relay).

| Frame | Sent when |
|-------|-----------|
| `hub_boot` `{ boot_id }` | First on every connection. `boot_id` is a random id the hub generates at startup, and the team event log's id too: every connection to one process sees the same id, and a restarted hub has a new one. |
| `pong` | In answer to a `ping`. |
| `system_one_status` `{ status }` | After `hub_boot`, and again whenever the [decision model's](system-one.md#status-and-outages) status changes. `status` is `{ configured, provider, model, outage }`; `outage` is `null`, or `{ kind, message, since }` with `kind` one of `not_configured`, `unreachable` or `rejected` and `message` a plain-language reason. |
| `agents_snapshot` `{ agents, activity, stopping }` | After `system_one_status`, and again whenever the connection fell behind the hub's event stream, the team event log or the overview frames and lost frames. It has the three fields of `GET /api/hub/agents`. A client that gets one after its first reads the events it missed from `GET /api/hub/events` and the overviews from `GET /api/hub/overview`. |
| `agent_state` `{ agent }` | An agent's state, `autostart`, or visibility changed. |
| `agent_stopping` `{ name }` | A running agent's stop began. Its `state` stays `running` until the stop finishes, which `agent_state` then reports. From this frame on, the team router refuses teammate messages for it and the relay stops listing it. |
| `agent_created` `{ agent, by }`, `agent_restored` `{ agent, by }`, `agent_deleted` `{ name, by }` | An agent was created, restored from its checkpoint history, or deleted. `by` is `user` or `agent:<name>`. |
| `agent_activity` `{ name, busy, busy_since, unread }` | An agent's main-conversation activity changed. |
| `notice` `{ level, message, agent?, kind? }` | A hub notice, or a warning about a message this connection sent that could not be used. Created, restored, deleted, and failed events and hub config reload outcomes travel only in their own frames. `kind`, when present, says what the notice reports so the client can word it (see [Hub events](hub.md)); `message` is then the hub's own text. |
| `hub_config_reloaded` `{ ok, changed, message }` | The hub finished an attempt to reload `hub/config.toml`; no `notice` repeats it. `ok` is false when the file couldn't be loaded and the hub keeps the config it was running. `changed` is true when the loaded config differs from the running one. `message` is the hub's account of what changed or why the reload failed, or `null` when nothing changed. |
| `agent_overview` `{ overview }` | Something in an agent's overview changed. `overview` is the agent's whole overview, as `GET /api/hub/overview` serves it, and replaces the client's copy. Changes are gathered, so an agent gets at most one frame per second and its last state is always sent; a created or restored agent is sent at once. |
| `team_event` `{ boot_id, event }` | The team event log recorded an entry. `event` is the entry, as `GET /api/hub/events` serves it, and `boot_id` the log's id. A connection hears the entries recorded after it connected; what came before is read from the route. |
| `artifact_updated` `{ name }`, `artifact_removed` `{ name }` | An artifact was added or one of its files changed, or its page or folder is gone, whatever the connection watches and whether or not any agent is running. See [Artifact events](#artifact-events). |
| `subscribed` `{ kind, agent?, address?, artifact? }` | A session subscription is active (see [Session relay](#session-relay)). |
| `session_frame` `{ agent, frame }` | An event of a session the connection follows. `frame` is the `session_*` frame the agent's own WebSocket sends for it. |
| `session_relay_lagged` | The connection fell behind the session relay and lost session frames. |
| `workspace_changed` `{ changes }`, `workspace_resync` `{ reason }`, `workspace_watch_unavailable` `{ message }` | Team change-feed frames, with the shapes of the agent WebSocket's, for the paths the connection watches. |

`{ "type": "watch_team", "prefixes": [...] }` replaces the set of team paths the connection watches; `[]` stops watching. A prefix names `team` or a path under `team/`, the spelling the change feed uses (`team/wiki`), and matches whole path segments. A prefix outside `team/` or an unreadable message is refused with a warning `notice`, and the current watch stays in force. A connection that starts watching while the team watcher is off gets `workspace_watch_unavailable`.

`{ "type": "ping" }` is answered with `pong`. The hub handles a connection's messages in order, so the `pong` also says that everything the connection sent before the `ping`, such as a `watch_team`, has taken effect.

`{ "type": "presence", "device_id": "...", "active": true }` says whether the window for a push device is in front of the user: `true` while a window is visible and focused, repeated every 30 seconds while it stays so, and `false` when it hides or loses focus.

### Artifact events

The hub watches the team workbench itself, from the team change feed, and tells every connection about each artifact that was added, changed or removed, using the same rescan-and-compare rule as an agent's own watcher (see [Live reload](workbench.md#live-reload)). The events come from the hub, so they arrive with no agent running. The agent WebSocket sends the same `artifact_updated` and `artifact_removed` frames too.

### Session relay

A client follows sessions over the hub WebSocket without opening any agent's own socket. A session runs on one agent, and every session event of every running agent reaches the hub (see [Watching running agents](hub.md#watching-running-agents)); a connection receives the events of the sessions it subscribed to.

| Message | Follows |
|---------|---------|
| `{ "type": "subscribe_session", "agent": "<name>", "address": "<address>" }` | Every event of that session on that agent. A session that runs again at the same address after it finished (a message to a finished session starts a new run) is still that session. |
| `{ "type": "subscribe_artifact_sessions", "artifact": "<name>" }` | Every event of every session whose source label is `artifact:<name>`, on any agent, including sessions that start after the subscription. |
| `{ "type": "unsubscribe_session", "agent": "<name>", "address": "<address>" }`, `{ "type": "unsubscribe_artifact_sessions", "artifact": "<name>" }` | Stops following. Stopping something that isn't followed does nothing, and there is no answer. |

- **Acknowledgement.** The hub answers each subscribe with `{ "type": "subscribed", "kind": "session", "agent", "address" }` or `{ "type": "subscribed", "kind": "artifact_sessions", "artifact" }` once the subscription is active, before any frame it delivers. A client that needs a session's first frames, such as one about to start a session over HTTP, waits for the answer first. Messages are handled in the order they were sent, so the answer to a later message also shows that an earlier unsubscribe took effect. Subscribing again to what is already followed is answered again and changes nothing.
- **Frames.** Each event arrives as `{ "type": "session_frame", "agent": "<name>", "frame": { ... } }`. `frame` is exactly the `session_*` frame the agent's WebSocket would send for the event: `session_started`, `session_state_changed`, `session_completed`, `session_turn_started`, `session_turn_ended`, `session_user_message`, `session_tool_call`, `session_tool_result`, `session_broadcast_response`, `session_turn_usage`, `session_response` and `session_error`. `session_start_failed`, which belongs to no run, is not relayed: it reaches only the agent's own WebSocket. Tool frames are always included: the hub WebSocket has no verbose setting. A session's later events carry the source label it started with, so an artifact subscription follows a session through its whole life.
- **Lag.** A connection that falls more than 1,024 session events behind drops the oldest and gets `{ "type": "session_relay_lagged" }`, logged at `warn` with the number lost. Frames then continue from the oldest event still held. A client reads the state of the sessions it follows over HTTP (`GET /api/agents/{name}/sessions`) and carries on. A connection that follows nothing is not told, since it lost nothing.
- **Scope.** Subscriptions belong to one connection and end when it closes. A client sends them again after it reconnects. Nothing is buffered: a connection hears events from the moment its subscription is active, and a stopped agent produces none until it runs again.
- **Unknown agent.** `subscribe_session` for an agent that doesn't exist is refused with a warning `notice` and no `subscribed`. A stopped or failed agent exists, so the subscription is accepted. A subscription message the hub can't read is refused with a warning `notice` like any other message.

A page opened from the artifacts origin is a client of the hub WebSocket like any other (see [API forwarding](workbench.md#api-forwarding)), so an artifact subscribes to its own sessions the same way, on whichever agent they run.
