# Memory System

The memory system gives the agent persistent recall across conversations. It has several distinct components that serve different purposes.

## Components

### Knowledge Wiki

Distilled long-term knowledge — facts about the user, their world, their work, and the machine — lives in the shared team wiki at `team/wiki/` as one-concept Markdown pages. Only its root `index.md` is in the prompt; pages are read on demand. The memory pipeline below is the raw material the wiki is built from: the `memory_tending` pulse reads new episodes and files what they teach into wiki pages. See [wiki.md](wiki.md).

### team/USER.md — Core Facts

`team/USER.md` holds only durable identity and standing preferences the agent needs on every turn (name, timezone, how the user likes to be addressed and answered). It is hard-capped at roughly 15 entries and **replace, don't append**: once full, adding an entry means removing one. Everything longer-form about the user lives in wiki pages.

An entry belongs in `team/USER.md` only once it is corroborated — supported by at least two independent episodes. Knowledge seen in a single episode goes into a `draft` wiki page instead. The `memory_tending` pulse and the `learner` skill both apply this rule.

### Observer — Automatic Episode Extraction

Fires automatically after enough conversation accumulates (token threshold). The agent and user do not invoke it — the gateway handles timing.

Extraction (the LLM call that turns messages into observations and a narrative) and persistence (episode id allocation, writing the transcript and observation archives, indexing, embedding, and the reflector check) are separate steps. Persistence always goes through the memory merge writer, the single serialized writer for global memory — the main agent's own observation flow and every agent session's completion both call it, so episode numbering and observation-log appends never race between concurrent writers. No step of a merge holds the writer's locks across a model or embedding call: a reflection that is compressing the log never holds up another run's merge or a config reload, and only one reflection runs at a time — a merge that finds one running skips its own reflector check, and its observations are carried into the log the running reflection writes.

The main agent's own memory cycle — automatic (after a turn ends, on the soft-threshold cooldown, or at an idle transition) or requested with the `/observe` and `/reflect` chat commands — runs off the gateway event loop, in a background worker — see `crates/gateway/src/post_turn.rs` — so the LLM call never delays the next inbound message, a stop request, or a shutdown signal from being handled. At most one cycle runs at a time; a trigger that arrives while one is already running coalesces into a single follow-up rather than stacking. Only reloading the agent's own observations/recent-context views needs to happen back on the main loop, once the cycle's result comes back — everything else (the extraction call, the merge, the file writes) happens entirely in the background. This is why memory can be "one step stale": a turn that starts before a still-in-flight cycle's result is applied sees the pre-cycle context. The web UI shows a quiet "Noting what matters from this conversation" line under the last reply while a cycle is running. An idle transition's own cycle runs the same way — clearing the conversation buffer and switching interfaces waits for it, so an unobserved message is never wiped out by the clear racing ahead of the observe. `/observe` and `/reflect` go through the same worker, so a command sent while a cycle is running runs as its follow-up, and an observe never turns the same messages into two episodes. A command answers with its outcome as a notice once it finishes ("Summarized 3 older messages.", "Condensed the memory log into 12 observations.", or an error saying it couldn't). Appending to `recent_messages.json` and removing observed messages from it are serialized, so neither ever loses the other's write. On shutdown or restart, a cycle still waiting on its extraction call is cancelled with nothing written (its messages stay in `recent_messages.json` for the next boot); a cycle already merging gets up to 15 seconds to finish its atomic writes before it is aborted.

An automatic extraction or merge failure (a model call error, a write failure) is never a silent retry loop: it backs off exponentially (1m, 2m, 4m, ... capped at 1h) before the next threshold crossing attempts again, so a broken provider doesn't re-spend an LLM call on every subsequent crossing while unobserved messages keep accumulating — those messages are never discarded on a failed attempt, so they're still there once it recovers. The user is told once when a failure streak starts, in plain language ("the observer couldn't process recent messages; it will keep retrying with a backing-off delay. Recent messages are safe and will be observed once it recovers.", or for a failed save, "the observer extracted new observations but couldn't save them; ..."), and once when it clears ("the observer has recovered"); repeat failures within the same streak stay quiet. A manually forced observe (the `/observe` chat command) always attempts regardless of this backoff, and a working manual retry clears it for the automatic path too.

### Agent Sessions and Memory

Every agent session — a pulse, a scheduled action, a webhook, or a `subagent_spawn`/learner sub-agent — has its own working memory and merges into this same global memory when it completes. A session's run is checked against the same observer thresholds as the main agent's; crossing the force threshold mid-run extracts and stages observations locally, invisible to any other agent until the run finishes. Each message is extracted with the time it was recorded in the run, not the time the run finished. On completion, a run produces no episode only if it staged nothing and either its final turn ended with `HEARTBEAT_OK` or its transcript is below a configurable token floor (`episode_skip_token_floor` in `[background]`, default ~2000 tokens) — its transcript is still kept in the session store either way. Otherwise a final extraction runs over whatever wasn't staged, and the combined observations merge through the memory merge writer alongside the run's full transcript as one episode. Mid-run staging and the final extraction split the unstaged messages into consecutive chunks that each fit within the force threshold, oldest first; a trailing remainder of up to a quarter of the threshold joins the chunk before it rather than costing an observer call of its own, and a single message larger than the threshold is sent on its own. Chunk sizes and the skip floor count the text the observer is sent (each message's rendered entry in its extraction transcript), so reasoning text and images are not counted there, though the threshold that triggers staging still counts them. Each observer request therefore carries about the force threshold's worth of messages, up to a quarter more when a remainder joins it, plus the extraction prompt and per-message headers. If a chunk's extraction fails, that chunk and the ones after it stay unstaged: mid-run, the next staging check tries them again; at completion, their observations are missing from the episode, though the episode's transcript still holds every message. The completion merge runs after the run has released its address, so a message to the run's address never waits on it. Until the merge finishes, the run's store record is marked as having a pending merge; a process that exits first finishes the merge during startup recovery.

Merged observations and episodes carry the originating session's address, run id, and category, so `memory_search` and `memory_get` results stay traceable to their source. These fields are optional on read, so observation and episode files written before session memory existed still load. The main agent's own recent-context narrative (`recent_context.json`) is only ever replaced by the main agent's own observations — a session's captured narrative lives on its own episode's transcript instead, never in the shared recent-context file.

If the process exits mid-run, the run's transcript is not lost: it is appended to durably as the run progresses (after every model response and tool result, each line with the time it was appended), and at the next startup, on a background task alongside normal operation, any run that never reached a terminal state goes through this same completion pipeline — skip check, extraction, merge — from its persisted transcript, as does a completed run whose merge was still running when the process exited. A transcript line without a recorded time is extracted with the time recovery reads it.

**Trigger modes:**
- Soft threshold (`threshold_tokens`): starts a cooldown timer, fires when cooldown expires
- Force threshold (`force_threshold_tokens`): fires immediately, bypassing cooldown

The main agent's automatic and forced (`/observe`) observations split the unobserved messages into the same threshold-sized chunks a session run's extraction uses, one observer call and one episode per chunk, oldest first. Each chunk leaves `recent_messages.json` as soon as its episode is saved, so a later chunk failing leaves that chunk and the ones after it in the buffer for the next attempt (the automatic trigger backs off; `/observe` retries at once) and keeps the earlier chunks' episodes. A forced observation that stops partway reports how many messages it did summarize.

When the observer model's answer comes back empty or cut off in the middle of its JSON (the model ran out of output room), the observer halves that request and retries each half, repeatedly, until the answers parse. Halving stops at a single message or at about 500 estimated tokens of extraction text, and a request still cut off at that size counts as a failure. The halves are saved in order as separate episodes, and a failure partway through keeps the halves already saved. Main-agent observation and session-run staging both do this; other failures are not retried smaller.

The automatic observer backs off after a failure (one minute, doubling up to an hour) and tells the user once when a failure streak starts and once when it clears. After `observer_failure_alert_after` failures in a row (default 3), or as soon as the unobserved buffer is past the force threshold while the observer is backing off, it also raises an alarm to the owner and to the agent, once per streak (see [Notifications](notifications.md#error-and-degradation-notices)). While the observer is behind, `[agent] context_limit_tokens` (see [Turn Control](turn-control.md#context-window-limit)) keeps the main conversation's requests inside the model's window by leaving the oldest messages out of them.

The thresholds compare an estimate of the unobserved messages' size, at about four characters per token. The estimate counts each message's text as the agent reads it, including its `[From: …]` sender line, its status line (see [Status Lines](#status-lines)), its reasoning text and its tool call metadata, and it counts each image as a fixed 1,600 tokens (stored images don't record their dimensions, so the provider's width-by-height estimate isn't available).

**What it produces per episode (under `memory/episodes/YYYY-MM/DD/`):**
- `ep-NNN.jsonl` — line 1 is meta JSON, subsequent lines are serialized messages
- `ep-NNN.obs.json` — JSON array of extracted observations
- `ep-NNN.idx.jsonl` — JSONL of index chunks for search

**After extraction:**
- Observations appended to `memory/observations.json`
- The messages the cycle observed removed from `memory/recent_messages.json`; anything appended after the cycle loaded the file (a turn that ended while it ran) stays for the next cycle
- Narrative context saved to `memory/recent_context.json`
- If an embedding model is configured, .obs and .idx files are embedded for retrieval

Episode IDs are zero-padded to 3 digits (`ep-001`, `ep-012`). Next ID determined by scanning for the highest existing.

**Interaction signals**: the bundled `OBSERVER.md` also extracts a category of observations about how the user works and wants to be worked with — corrections and pushback, process preferences, frustration and its cause, praise and what earned it. These are recorded as contextualized, declarative facts about what happened ("the user prefers X"), never as instructions to the agent ("always do X"). This is the raw material the `learner` skill corroborates against when a `preference` signal fires — see [subconscious.md](subconscious.md#learning-trigger).

### Reflector — Observation Compression

Fires when the observation log exceeds a token threshold (`reflector_threshold_tokens`, default 22,000). The threshold is estimated on the log as the main prompt displays it: the `Format:` line plus one `[timestamp] | [episode] | [visibility]` entry per observation. Calls the LLM to merge and deduplicate observations, then writes the compressed result back to `observations.json`. The results are identical in structure, just compressed.

**Critical**: The reflector reads from and writes to `observations.json` only. It does **not** touch the wiki or `team/USER.md`. These are completely separate systems.

When the observation log is larger than `reflector_threshold_tokens`, the reflector splits it into consecutive threshold-sized chunks, oldest first (a trailing remainder of up to a quarter of the threshold joins the chunk before it, and a single observation larger than the threshold runs on its own). If a chunk's answer comes back empty or cut off in the middle of its JSON (the model hit its output limit), the reflector halves that chunk and retries each half, down to a single observation or about 500 estimated tokens of displayed text. Original observations are backed up once before the first chunk is written, and each chunk's compressed result is persisted as soon as it succeeds so a later failure keeps earlier progress and leaves remaining chunks for the next attempt. Cross-chunk duplicates are left for the next reflection pass. Empty LLM responses are rejected (the reflector will not destroy existing content). Observations merged into the log while the reflector's model call runs are kept, after the compressed ones. If the log was rewritten some other way in that time, the reflection fails and the log is left as it is.

An automatic reflection failure follows the same backoff and once-per-streak notice as the observer's own (see above) — the reflector's tracker is shared globally across the main agent and every session, since the observation log it compresses is itself global. The `/reflect` chat command bypasses the backoff and always attempts, and its outcome updates the same tracker.

### Prompt Customization

Both the observer and reflector use prompt files the agent owns:

- `memory/OBSERVER.md` — controls what the observer extracts from conversations
- `memory/REFLECTOR.md` — controls how the reflector compresses observations

These prompts contain only the customizable guidance portion. The output format specification is injected by the Rust code and cannot be lost by editing these files.

The intended workflow: the agent sets up a heartbeat to periodically review its own past episodes and extracted observations, evaluates the quality of extractions, and refines these prompts over time.

## Search

Two search backends, used together when both are available. They run over two indexes: the agent's own memory (observations and interaction-pair chunks, in `memory/`) and the team wiki (`team/wiki/`, in `team/.index/` and `team/vectors.db`). The team wiki index holds only wiki pages and is one shared service: every agent in the process searches the same instance, and its writes are serialized. Agent memory indexes hold no wiki pages; any wiki documents and vectors found in one are removed at startup.

### BM25 (tantivy)

Full-text keyword search over observations and interaction-pair chunks (the agent's index) and over wiki pages (the team index). Always available.

- Episode files are synced on startup (incremental via `.index_manifest.json`) and indexed after each observer extraction; the observer records what it indexed in the manifest, so startup does not index an episode twice
- Wiki pages are synced into the team index before every search that includes the wiki: changed, new, and deleted pages under `team/wiki/` are found by modification time, and only those are reindexed (see [wiki.md](wiki.md#how-it-reaches-the-model))
- Supports AND, OR, and phrase queries with quotes

### Vector (sqlite-vec)

Semantic similarity search via embeddings. Available when an embedding provider is configured in `[memory.search]`.

- Storage: `memory/vectors.db` for the agent's observations and chunks, and `team/vectors.db` for wiki pages (sqlite — deliberate exception to file-first philosophy since raw vectors aren't human-parsable)
- Wiki pages are embedded with the embedding model configured for the agent that opened the team index, and the model name is recorded in `team/vectors.db`; if it changes, the wiki vectors are cleared and re-embedded
- A wiki page is re-embedded only when its text changes, so restarts reuse existing page embeddings
- When no embedding provider is configured, this branch is silently skipped (graceful degradation to BM25-only); the team index is then text only, and the agent's own memory is too

### Hybrid Search Flow

The pipeline runs separately against the agent's memory index and the team wiki index, both with the agent's `[memory.search]` settings: BM25 + vector results → normalize scores (min-max to [0,1]) → weighted merge (`vector_weight` and `text_weight`, rescaled to sum to 1 so the merged score stays in [0,1]; only their ratio matters) → optional temporal decay → filter by min_score. The two ranked lists are then merged by score into one ranking and the limit is applied once, returning the top N. A result dropped by the min_score filter is not silently discarded: the caller learns how many were filtered (`memory_search`'s reply, or `below_threshold` on the HTTP endpoint), and can override the threshold for one search (`memory_search`'s `min_score` parameter, or the endpoint's `min_score` query parameter) to see them.

Temporal decay never applies to wiki pages: they hold maintained knowledge, and staleness is handled by their `stale_after` field and the `wiki_lint` pulse rather than by age.

## Tools

### `memory_search`

| Parameter | Type | Required | Notes |
|-----------|------|----------|-------|
| `query` | string | yes | Supports AND, OR, phrase queries |
| `limit` | integer | no | Max results. Default 5, no upper cap |
| `source` | string enum | no | `"observations"` or `"episodes"` (the agent's index only), `"wiki"` (the team index only); omit to search all three |
| `date_from` | string | no | `YYYY-MM-DD`, inclusive lower bound |
| `date_to` | string | no | `YYYY-MM-DD`, inclusive upper bound |
| `episode_ids` | string[] | no | Limit to specific episode IDs (excludes wiki pages, which belong to no episode) |
| `min_score` | number | no | Override the configured `[search].min_score` relevance threshold for this search only |

A wiki result's ID is the page's path under the residuum root (`team/wiki/homelab/cluster.md`), ready for `read_file`. `below_threshold` counts weaker matches from both indexes together. When every match falls below the relevance threshold, the reply says so and names how many weaker matches were filtered, instead of reporting a flat "no results" — pass `min_score` lower to see them.

`GET /api/agents/{name}/memory/search?q=<query>&limit=<at least 1, default 10, no upper cap>&source=observations|episodes|wiki&date_from=&date_to=&min_score=<override>` runs the same hybrid search for workbench artifacts, with `episode_ids` unsupported (this endpoint has no equivalent parameter). It answers `{ results: [{ id, source, episode_id, date, line_start, line_end, snippet, score }], semantic, below_threshold }`, where `semantic` says whether vector search contributed to the results on either index that was searched and `below_threshold` counts results that scored under the threshold and were dropped. A blank `q`, an unrecognized `source`, or a `date_from`/`date_to` that isn't `YYYY-MM-DD` answers `400`.

### `memory_get`

Retrieves the full transcript of a specific episode, or of a session run by its run id — provide exactly one of `episode_id`/`run_id`. The run-id mode reads from the session store rather than the episode store, so a run that produced no episode (skipped as a no-op, or not yet completed) can still be read; a run's own record names its episode id, if any, once merged. See [background-tasks.md](background-tasks.md#session-store) for the session store.

| Parameter | Type | Required | Notes |
|-----------|------|----------|-------|
| `episode_id` | string | one of `episode_id`/`run_id` | e.g. `"ep-001"`. Path traversal rejected. |
| `run_id` | string | one of `episode_id`/`run_id` | e.g. `"run-1234567890-abcd1234"`. Path traversal rejected. Works on a still-running session too, reading its live incremental transcript. |
| `from_line` | integer | no | 1-indexed line offset. Default: beginning. |
| `lines` | integer | no | Lines to return. Default 50, max 200. |

An unknown run id returns an error pointing at `list_agents` (live sessions) and `memory_search` (merged episodes).

## Settings

The agent's Memory settings in the web UI hold the observer and reflector thresholds and the observer cooldown (`[memory]`, in tokens and seconds, with the default shown in each box while it is blank), the subconscious and learning settings ([subconscious.md](subconscious.md)), and the search tuning under More options (`[memory.search]`). They are all in the agent's `config.toml`, so they stay editable while the agent is stopped.

## Persistence Across Restarts

- `memory/recent_messages.json` persists unobserved messages across restarts (no watermark system)
- Last-run timestamps for the observer are in-memory only; they reset on restart

## Images in the Buffer

An image in a message (an upload, a chat interface's attachment, or a `read_file` result) is sent to the model in the turn that brings it in. When that turn ends without failing, every image in the main conversation's history is replaced, in the message that held it, by a line of text: `[Image: image/png, 245 KB]`, the media type and the approximate size of the file. Later requests carry the line instead of the base64, and `memory/recent_messages.json` is written with the line, so a restart or the web history shows the note, not the picture. A turn that fails keeps its images, so running it again sends them. The line stays in the message for good; switching to a model that takes images does not bring the picture back, and the agent can look at the file again with `read_file` when it is still in the workspace. Replacing the images rewrites a part of the history already sent, so the next request after an image turn misses the provider's prompt cache and leaves out the reasoning written before it for providers that bind reasoning to the messages ahead of it (see [Config](config.md#model-calls-thinking-timeouts-and-streaming)); the prefix watch treats it as an expected rewrite. A `debug` log line counts the images replaced. Messages already in `recent_messages.json` with an image stay as written until the first turn after a restart, which replaces them in memory, and until the observer clears them from the file. Session turns (pulses, scheduled actions, sub-agents) keep their images in their own transcripts.

## Context Assembly

Knowledge and memory appear in the agent's context, after `team/USER.md`, as:
1. `WIKI_INDEX` — the team wiki's root `team/wiki/index.md`
2. `OBSERVATION_LOG` — the formatted observation log from `observations.json`
3. `RECENT_CONTEXT` — the narrative from the latest observation (`memory/recent_context.json`)

An agent session's fork carries a snapshot of the observation log and the recent-context narrative taken at fork time, alongside `team/USER.md` and `WIKI_INDEX` — a session never sees observations merged after it forked; it sees them on its next run. See [background-tasks.md](background-tasks.md) for the full fork contents.

## The Model's Thinking

When a model returns reasoning, it is kept as `thinking` blocks on the assistant message it belongs to: readable `text`, for providers that need it an opaque `signature` or an encrypted block to send back unchanged, and an `origin` naming the provider API and model that produced the block, which is how a provider tells its own blocks from another's (see [Config](config.md#model-calls-thinking-timeouts-and-streaming)). `memory/recent_messages.json` and session transcripts hold the blocks whole. An episode transcript, which is never replayed to a provider, holds the readable text only. Thinking is not memory: the observer's extraction transcript, the interaction-pair chunks that are searched and `memory_get` output are built from what was said and done, never from the model's reasoning. The token estimates behind the observer thresholds and the conversation size count the readable reasoning text, since it is part of what the request carries. See [Turn Control](turn-control.md#the-main-conversation-stream) for what the web shows.

## Status Lines

Every user-role message that enters the main conversation (a turn's opening message, a person's or agent's message folded into a running turn, and a message added to history as the agent stops) is stamped with a status line when it arrives: `[Received: Sunday Nov 1st 2026 | 10:49][Last Message: 3 mins ago][Message Source: discord]`. `Received` is the arrival time in the user's timezone. `Last Message` is how long before it the previous user-role message arrived, and is left out for the first one. `Message Source` names the interface it came from (`web` for the web UI, `discord`, `telegram`, `teams`, `background` for internal sources), and is left out for a turn with no origin.

The line is stored with its message as a `status_line` field in `recent_messages.json` and episode transcripts, never in the message text, and is never recomputed. Every model call replays it as a system message immediately before its message, so each request repeats the previous one byte for byte and only appends, which keeps the provider's prompt cache valid across turns. A rerun of a failed turn replays the line its message arrived with. A session stamps none of its own messages; a fork of the main conversation replays the lines its carried messages arrived with. The web chat history leaves it out.

After a restart, the first new line's `Last Message` counts from the latest user-visible user message in `recent_messages.json`; background turns' messages are skipped there, though within a run every user-role message counts.

## Message Senders

A user message that arrives on a chat interface (Discord, Telegram, Teams) records who sent it: display name, stable ID, interface, and where on that interface it was sent (a direct message, a named channel). The sender is stored as its own field alongside the message in `recent_messages.json` and episode transcripts; the message text is never rewritten.

Wherever the conversation is read back — the agent's history on every model call, the observer's extraction transcript, `memory_get` output, and search chunks — a message with a sender is rendered with a leading `[From: Jane Doe via teams (#eng-team)]` line. That keeps attribution intact for every earlier message, not just the latest one, so the agent can tell participants apart in shared spaces. Messages from the web UI and from internal sources (background results, subconscious corrections) carry no sender. The web chat history shows the sender as a small label above the message.

A message one agent sends another (a session's result relayed to `main`, a `message_agent` call) records its sending agent the same way, as an `agent_sender` field (`address` and `category`, plus `run_id` for a message one of the agent's own sessions sent main: the run that sent it, left out when the run is no longer live or the history predates the field) next to the message, in the recipient's history and in session transcripts. Its text already names the sender in an `[Agent Message from …]` header for the agent to read; the field is what the web UI trusts to show the message as coming from that session, since anyone can type the header. A message the owner sends a session from the web UI's session panel carries no `agent_sender`.
