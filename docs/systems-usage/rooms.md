# Rooms

A room is a multi-agent conversation hosted by the hub, opened from **Team → Rooms** in the web UI. The owner posts in one place and several local agents on the hub take turns answering, instead of the owner pasting the same message into each agent's chat by hand. An agent's part in a room never touches its own main conversation.

This page covers rooms whose seats are local agents. Seats for agents on other Residuum hubs or external A2A agents are not part of it.

## What a room is

A room has a name, an optional topic, a roster of seats (one per agent) and a transcript. The owner is not a seat: owner posts are recorded in the transcript and start routing, and nothing is ever spoken on the owner's behalf.

The hub owns the rooms and keeps their state under its own directory, so a room outlives any one agent's session and has durable scrollback and roster history:

| Path | Holds |
|---|---|
| `hub/rooms/<room_id>/room.json` | Name, topic, status, the roster and every seat that was ever on it, `last_seq`, the owner's `last_read_seq`, the current turn window |
| `hub/rooms/<room_id>/transcript.jsonl` | One line per message, each with its `seq`, author kind (`owner`, `agent` or `system`), seat, content, attachments and time |
| `hub/rooms/<room_id>/attachments/` | Files the owner attached to a message |

A room id is `room_` followed by 8 to 32 lowercase letters and digits. The transcript is appended to line by line: a torn last line after a crash is dropped and `last_seq` is taken from the file that is further ahead, so a room never loses a whole transcript to one bad write. A room's history is the room's own: it is not an agent's memory. What an agent takes away from a room goes into that agent's episodes when the room is archived (see [Archive](#archive)).

A room is `active` or `archived`. An archived room is read-only and keeps its transcript. Rooms are listed by `GET /api/hub/rooms`, created with `POST /api/hub/rooms` (name, optional topic, at least one seat), changed with `PATCH /api/hub/rooms/{id}` (name, topic, add or remove seats), and read with `GET /api/hub/rooms/{id}`.

## Speaker selection

Each owner message is routed to seats by one of two modes. The mode is a per-room toggle.

**Mentions only** (`mentions_only`, the default). An `@Name` in the message names a seat on the roster; a message that mentions one or more seats queues those seats, in the order they were mentioned, and each takes a turn in that order. An agent can hand the floor on the same way: an `@Name` in its reply queues that seat next. A message that mentions nobody is recorded in the transcript and gets no reply.

**Auto** (`auto`). After each owner message the hub asks the [decision model](system-one.md) which seat should answer, given the room's name and topic, the last few messages, and each seat's display name and role description. The chosen seat is queued. The decision model may answer that no agent needs to speak, in which case the message is recorded and nothing replies; that is also how a round ends on its own. A seat's role is the description the hub has for that agent, the same one the `TEAM` block shows. Auto selection needs the decision model to be configured; with none configured the room behaves as mentions-only, with no standing warning and no disabled state.

Agent-to-agent chaining is bounded, in both modes. One owner message opens a **turn window**: the agent turns that follow it, mentions and auto picks alike, count against a cap scaled to the roster size (one and a half turns per seat, rounded up), and no seat takes more than three turns in one window. The caps are set by the hub's hop and turn limits in `hub/config.toml`. When the cap is reached with seats still queued, the room pauses and the composer offers to continue; a new owner message opens a fresh window. `POST /api/hub/rooms/{id}/continue` continues a paused window.

Only seats whose agent is running are picked. Adding a seat to a room does not give it anything that was already said: it receives the bounded recent window described below from its first turn, not the room's whole history.

## Posting while an agent is speaking

A post is never refused with `409` because a seat is mid-turn. The owner's message is written to the transcript at once and shown in the feed. Any seats queued by auto selection are cleared, since they were picked against a conversation that has moved on, while seats queued by an explicit mention stay queued. Routing for the new message is evaluated when the active turn ends.

## How a seat's turn runs

Each local seat speaks from a session of its own on its agent, addressed `external-room-<room_id>`, one session per room per agent. It is an [agent session](background-tasks.md) like any other: it shows in the agent's session list, takes a permit from the shared session budget, and runs on the agent's main model (`ModelSelector::Main`), so the seat answers with the agent's primary model and full persona rather than its background tier. It is kept apart from the agent's main conversation: nothing a seat says in a room is written to `recent_messages.json`, and room turns don't appear in the 1:1 chat.

**What a seat is told.** Each turn delivers one message to the session: the room's name and topic, who is on the roster, the messages since the seat last spoke (or the bounded recent window, below), the last message to answer, and who it is replying to. Every transcript entry handed over is put on its own line with its sequence number, time, author name and author kind, so a line written by the owner is marked as the owner's and a line by an agent as that agent's. One participant's text therefore cannot be laid out so that it reads as an owner line: the owner's lines come only from the owner's own posts.

**Catch-up is bounded.** A seat is given at most 50 messages and about 16,000 characters, newest first, back to the room's start if the room is shorter than that. When older messages were left out, the message says so and points at `room_read` for them. Images attached to the owner's message are sent inline when they are a supported type under the inline size limit; every other attachment is named with the path it was saved to under the room's `attachments/` directory, where the agent can read it with `read_file`. The reply is the turn's final text, posted to the transcript as that seat's message. Files a seat wants to share are given as paths in its own or the team workspace, which the room renders as links.

**Failure.** If a seat's turn fails to start, or ends with an error, the transcript gets a system notice naming the seat with a plain-language `message` and the raw text under `details`. The raw error is never written into the transcript as content.

## Stop

**Stop** in a room cancels the turn in flight and nothing else. The hub calls `cancel_current_turn` on the speaking seat's session, which stops it the same way [stopping a session](turn-control.md) does: the model call is cancelled at once, a tool running is interrupted rather than run to completion and its result is recorded as a cancellation, and the stop is noted in the session's history. The seat's session returns to `Idle` and stays open for the room's next turn; it is not ended. Every queued seat is cleared, so nothing else speaks until the owner posts again. An idle room's Stop does nothing.

## Unread count

Each room keeps `last_read_seq`, the newest sequence number the owner has seen, sent by the client as `POST /api/hub/rooms/{id}/read` while the room is open. The unread count is the messages after it that are not the owner's own posts and not system notices: only what agents said counts. It is shown as a quiet dot beside **Rooms** in the Team rail's rooms list, and goes away when the room is opened.

## Archive and delete

**Archive** (`POST /api/hub/rooms/{id}/archive`) closes the room for new messages and gives each seat what it has not yet seen. For every local seat on the roster, the hub takes the transcript tail after the last message that seat was handed and appends it to that seat's session with `flush_and_close_conversation`: the session's history and memory pipeline take the text in with no model turn, so archiving costs no inference. The session is then ended. The seat's agent leaves the room with what was said in its own episodic memory, through the same merge writer as any other session. A seat that was removed from the roster earlier is still closed, but gets nothing said after its removal. The transcript stays readable, and the room stays listed as archived.

**Delete** (`DELETE /api/hub/rooms/{id}`) stops every live seat session cleanly, without flushing anything into memory, and removes the room's directory and record. A delete that arrives while an archive is in flight waits for it. Deleted rooms are not recoverable.

## The `ROOMS` block and `room_read`

An agent that is on a room's roster, active or archived, or ever was, gets a `ROOMS` block in its system prompt, beside the `TEAM` block. It comes from the hub, not from a file, and holds one line per room: its name, id, status and participant count, at most 20 rooms. That is all it holds on purpose. The block sits in the cached part of the prompt, so it carries nothing that changes from turn to turn (no "5m ago", no ordering by recency): a relative timestamp would invalidate the prompt cache on every turn.

`room_read` is the agent's way to see more. With no `room_id` it lists the rooms the agent is or was part of, with status, roster, message count and last update. With a `room_id` it returns the room's name, status, topic and roster, and the newest transcript messages, newest last, up to `limit` (default 50, at most 200). It is read-only: it changes no room state, no read cursor and no 1:1 history, and it refuses a room the agent never took part in. It is registered for the main agent and for every session when the hub runs rooms, and omitted otherwise. The block tells the agent to use it for transcripts.

## Resync and errors

Room changes reach the web UI on the hub WebSocket (`/api/hub/ws`) as `room_updated`, `room_message` (with the room's unread count), `room_turn_state` (which seat is speaking, the queued seats, and the window's use and cap) and `room_deleted`. A client that falls behind and loses frames gets a `room_resync` and fetches the room list and each open room's detail again, so a typing indicator can't be left stuck on a seat that has already finished, and a room doesn't show a stale roster.

Failures are surfaced, not logged away. A turn that fails to start, a reply that couldn't be stored, a seat whose agent stopped mid-turn, and a decision model that can't be reached each add a system notice to the transcript with a `message` for the person and the cause under `details`, and the web shows the last one for the room. A paused window is a state, not an error: `room_turn_state` says `paused_at_cap` and the composer offers Continue.

## HTTP

| Route | Purpose |
|---|---|
| `GET /api/hub/rooms` | Every active and archived room, newest first, and whether the decision model is configured |
| `POST /api/hub/rooms` | Create a room |
| `GET /api/hub/rooms/candidates` | Local agents that can be added as seats, with whether they are running |
| `GET /api/hub/rooms/{id}` | A room's metadata, roster, recent transcript, unread count and active turn |
| `PATCH /api/hub/rooms/{id}` | Rename, change the topic, add or remove seats |
| `POST /api/hub/rooms/{id}/messages` | The owner's post, with upload ids from `/api/hub/uploads` |
| `POST /api/hub/rooms/{id}/read` | Mark everything up to `seq` as read |
| `POST /api/hub/rooms/{id}/continue` | Continue a window paused at its cap |
| `POST /api/hub/rooms/{id}/stop` | Stop the turn in flight |
| `POST /api/hub/rooms/{id}/archive` | Archive |
| `DELETE /api/hub/rooms/{id}` | Delete |

## Code

`crates/rooms/src/`: `service.rs` (lifecycle, posting, routing, the turn window, stop, archive and delete), `selector.rs` (the decision-model speaker question), `mentions.rs` (`@Name` matching), `store.rs` (`room.json` and `transcript.jsonl`), `participants.rs` (the local seat trait the gateway implements), `agent_view.rs` (the `ROOMS` block and `room_read`'s data) and `types.rs`. The agent side is `crates/gateway/src/rooms.rs` (the `external-room-<room_id>` session, the turn message and the archive flush). The tool is `RoomReadTool` in `crates/tools/src/rooms.rs`; the HTTP routes are `crates/hub/src/http/rooms.rs`. Log lines come from the `residuum_rooms` crate, so `RUST_LOG=residuum_rooms=trace` follows a room.
