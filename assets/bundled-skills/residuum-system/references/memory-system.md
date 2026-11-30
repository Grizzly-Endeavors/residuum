# Memory System

The memory pipeline converts conversation turns into searchable long-term memory through three stages: observation, reflection, and search.

## team/USER.md

Core facts only: durable identity/standing preferences, hard-capped at ~15 entries, replace-don't-append. `team/USER.md` is shared by every agent on the team. Longer-form, evolving knowledge about the user lives in team wiki pages (`team/wiki/`) instead — see the `wiki` skill.

**Promotion rule**: knowledge supported by a single episode becomes a wiki page with `status: draft`. It becomes `stable` — and, if it is a core fact, earns a `team/USER.md` entry — once a second, independent episode supports it; each supporting episode is listed in the page's `sources`. Both the `wiki` and `learner` skills apply this rule.

## Observer

Fires after agent turns when accumulated unobserved message tokens exceed a threshold. Two trigger modes:

- **Soft threshold** (`threshold_tokens`): starts a cooldown timer; fires when cooldown expires.
- **Force threshold** (`force_threshold_tokens`): fires immediately, bypassing cooldown.

Observation splits the unobserved messages into chunks that each fit the force threshold, oldest first: one observer call and one episode per chunk. Each chunk leaves `recent_messages.json` once its episode is saved, so a later chunk failing leaves that chunk and the ones after it for the next attempt. When the observer's answer comes back empty or cut off mid-JSON, it halves that request and retries each half (down to one message or about 500 tokens) before the attempt counts as a failure.

After `[memory] observer_failure_alert_after` failures in a row (default 3), or once the unobserved buffer is past the force threshold while the observer is backing off, the owner gets an error and you get a `[Memory Alert]` message, once per failure streak. The owner can fix the observer's model in Settings or send `/observe` to retry. While the observer is behind, `[agent] context_limit_tokens` (the main model's context window in tokens; unset by default) keeps your requests inside the model's window: a request estimated past 90% of it is sent without its oldest messages, which stay in your history and still go to the observer. The owner gets a notice once per turn that does this.

The thresholds compare an estimate of the unobserved messages' size, at about four characters per token. The estimate counts each message's text as the agent reads it, including its `[From: …]` sender line, its status line, its reasoning text and its tool call metadata, and it counts each image as a fixed 1,600 tokens (stored images don't record their dimensions, so the provider's width-by-height estimate isn't available).

The main agent's own cycle runs off the event loop in a background worker, so it never delays the next message, a stop, or a shutdown — at most one cycle runs at a time, and a trigger arriving mid-cycle coalesces into one follow-up rather than stacking. The `/observe` and `/reflect` chat commands run through the same worker and answer with a notice when they finish. Memory can be "one step stale" as a result: a turn that starts before a still-running cycle finishes sees the pre-cycle context. The observer calls an LLM to extract a structured `Episode` from recent messages. Each episode produces three files under `memory/episodes/YYYY-MM/DD/`:

| File | Format | Contents |
|------|--------|----------|
| `ep-NNN.jsonl` | JSONL — line 1 is meta JSON, subsequent lines are serialized Messages | Full conversation transcript |
| `ep-NNN.obs.json` | JSON array of Observation objects | Extracted observations |
| `ep-NNN.idx.jsonl` | JSONL of IndexChunk objects | Interaction-pair chunks for search indexing |

After extraction, observations are appended to `memory/observations.json` and the messages the cycle observed are removed from `memory/recent_messages.json` (messages from a turn that ended while it ran stay for the next cycle). The narrative context is saved to `memory/recent_context.json`. If an embedding provider is configured, `.obs` and `.idx` files are embedded for vector retrieval.

The bundled `OBSERVER.md` also extracts **interaction signals** — corrections/pushback, process preferences, frustration and its cause, praise and what earned it — as declarative facts about what happened, never as instructions. This is the evidence the `learner` skill corroborates against for a `preference` signal.

Customize extraction guidance by editing `memory/OBSERVER.md`.

Extraction (the LLM call) and persistence (episode id allocation, writing files, indexing, embedding, the reflector check) are separate steps. Persistence always goes through the memory merge writer — a single serialized writer shared by the main agent's own observation flow and every agent session's completion, so episode numbering and log appends never race. No lock is held across a model or embedding call, so a reflection in progress never holds up another run's merge or a config reload.

An automatic extraction or merge failure backs off exponentially (1m, 2m, 4m, ... capped at 1h) instead of re-attempting — and re-spending an LLM call — on every later threshold crossing while unobserved messages keep piling up; those messages are never discarded on a failed attempt, so they're picked up once it recovers. You're told once when a failure streak starts, in plain language, and once when it clears. The `/observe` chat command always attempts regardless of this backoff, and a working manual retry clears it for the automatic path too.

## Agent Sessions and Memory

Every agent session (a pulse, a scheduled action, a webhook, or a `subagent_spawn`/learner sub-agent) merges its own findings into this same global memory when it completes — background work is not a memory dead end. A session's transcript is checked against the same observer thresholds; crossing the force threshold mid-run stages observations locally until the run finishes. Each message is extracted with the time it was recorded in the run. Long stretches are extracted in consecutive chunks that each fit within the force threshold, oldest first; a trailing remainder of up to a quarter of the threshold joins the chunk before it, and a single message larger than the threshold is sent on its own. Chunk sizes count the text the observer is sent, so reasoning and images are not counted; each observer request carries about the force threshold's worth of messages, up to a quarter more when a remainder joins it, plus the extraction prompt and headers. On completion a run skips producing an episode only if it staged nothing and either its final turn ended with `HEARTBEAT_OK` or its transcript is under `episode_skip_token_floor` (`[background]` config, default ~2000 tokens) — its transcript is kept in the session store regardless. Otherwise the staged and final observations merge as one episode tagged with the session's address, run id, and category, so search results stay traceable to their source. A session's narrative lives on its own episode, never in the shared `recent_context.json`.

If the process crashes mid-run, nothing is lost: the transcript is appended to durably after every model response and tool result, each line with the time it was appended, and any run that never finished goes through this same skip-check/extract/merge pipeline from its saved transcript at the next startup.

## Reflector

Fires when the observation log exceeds its token threshold (`reflector_threshold_tokens`, default 22,000). The threshold is estimated on the log as the main prompt displays it: the `Format:` line plus one `[timestamp] | [episode] | [visibility]` entry per observation. Calls an LLM to merge and deduplicate the observations, then writes the compressed result back to `observations.json`. The results are identical in structure, just denser.

**Critical**: The reflector reads from and writes to `observations.json` only. It does **not** touch the wiki. These are completely separate systems.

The original observations are backed up to `observations.json.bak` before replacement. Empty LLM responses are rejected (the reflector will not destroy existing content). Observations merged while the reflector's model call runs are kept, after the compressed ones.

An automatic reflection failure follows the same backoff and once-per-streak notice as the observer's own, above — the reflector's tracker is shared globally across the main agent and every session, since the observation log it compresses is itself global. The `/reflect` chat command bypasses the backoff and always attempts, and its outcome updates the same tracker.

Customize compression guidance by editing `memory/REFLECTOR.md`.

## Search

Use `memory_search` to query past observations, episode chunks, and wiki pages. Your own memory and the team wiki are separate indexes: the hybrid search (BM25 + vector similarity when an embedding provider is configured, otherwise BM25 keyword search only) runs against each with your `[memory.search]` settings, and the two rankings are merged by score.

| Parameter | Type | Description |
|-----------|------|-------------|
| `query` | string | **Required.** Free-text search query (supports AND, OR, phrase queries). |
| `source` | string | `"observations"`, `"episodes"`, or `"wiki"`. Omit to search all three. |
| `date_from` | string | ISO date lower bound (inclusive). |
| `date_to` | string | ISO date upper bound (inclusive). |
| `episode_ids` | array | Filter to specific episode IDs (excludes wiki pages). |

Use `memory_get` to retrieve the full transcript of a specific episode by ID, or a session run's transcript by run id (exactly one of `episode_id`/`run_id`) — the run-id mode reads from the session store, so it also works on a run that produced no episode, or one that's still in progress. An unknown run id points at `list_agents` and `memory_search`.

Episodes are indexed after each observer extraction and synced on startup. Wiki pages in `team/wiki/` are resynced into the team index before every search, so a page you just wrote is searchable immediately; a wiki result's ID is the page path (`team/wiki/...`) to open with `read_file`, and `source: "wiki"` searches only the team wiki. Wiki pages are exempt from temporal decay.

A workbench artifact runs the same search via `GET /api/agents/<agent>/memory/search?q=<query>&limit=<1..50, default 10>&source=observations|episodes|wiki&date_from=&date_to=` (no `episode_ids` filter). It answers `{ results: [{ id, source, episode_id, date, line_start, line_end, snippet, score }], semantic }`, `semantic` saying whether vector search contributed. A blank `q`, an unrecognized `source`, or a malformed date answers `400`.

## Thinking

An assistant message may carry the model's reasoning as `thinking` blocks (readable `text`, plus an opaque `signature` or encrypted block some providers need replayed). `recent_messages.json` and session transcripts keep the blocks whole; episode transcripts keep the readable text only. The observer, reflector, search index and `memory_get` never include it. The token estimates behind the observer thresholds count its readable text. If you read `recent_messages.json` directly, ignore the `signature`, `redacted`, `part` and `origin` fields (`origin` names the provider and model that produced a block, so a provider replays only its own).

## Images in the Buffer

An image in a message (an upload, a chat attachment, or a `read_file` result) is sent to the model in the turn that brings it in. When that turn ends without failing, every image in your main conversation's history is replaced, in the message that held it, by a line like `[Image: image/png, 245 KB]` (media type and approximate size). Later requests and `recent_messages.json` carry the line, not the base64. A failed turn keeps its images so it can run again. The picture does not come back when the model changes; use `read_file` on the file again if it is still in the workspace. Replacing images rewrites history already sent, so the next request after an image turn misses the provider's prompt cache. Session turns keep their images in their own transcripts.

## Status Lines

Each user message in your main conversation is preceded by a system message like `[Received: Sunday Nov 1st 2026 | 10:49][Last Message: 3 mins ago][Message Source: discord]`, written once when that message arrived and stored with it (the `status_line` field in `recent_messages.json`, not part of the message text). `Received` is when it arrived, in the user's timezone; `Last Message` is how long before it the previous user message arrived; `Message Source` is the interface it came from (`web` for the web UI, `background` for internal sources). Earlier messages keep the lines they arrived with. A session stamps none of its own messages; a fork of the main conversation replays the lines its carried messages arrived with.

## Gotchas

- Episode IDs are zero-padded to 3 digits (`ep-001`, `ep-012`). The next ID is determined by scanning existing files for the highest number.
- `recent_messages.json` persists unobserved messages across restarts — there is no watermark.
- Observations have a `visibility` field (`User` or `Background`) that tracks their origin.
- The observer and reflector have independent model assignments via `[models] observer` and `[models] reflector` in config.toml. Unset roles fall back to `default`.
