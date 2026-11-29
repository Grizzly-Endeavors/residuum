# Rooms

A room is a multi-agent conversation hosted by the hub, opened from **Team → Rooms** in the web UI. The owner posts in one place and several agents take turns answering, instead of the owner pasting the same message into each agent's chat by hand. An agent's part in a room never touches its own main conversation.

Most seats are agents on this hub. A seat can also be an agent on another Residuum hub (a **sibling**, reached over the relay) or any other A2A agent listed in `config/a2a.json` (**external**); see [Sibling and external seats](#sibling-and-external-seats).

## What a room is

A room has a name, an optional topic, a roster of seats (one per agent) and a transcript. The owner is not a seat: owner posts are recorded in the transcript and start routing, and nothing is ever spoken on the owner's behalf.

The hub owns the rooms and keeps their state under its own directory, so a room outlives any one agent's session and has durable scrollback and roster history:

| Path | Holds |
|---|---|
| `hub/rooms/<room_id>/room.json` | Name, topic, status, the roster and every seat that was ever on it, `last_seq`, the owner's `last_read_seq`, the current turn window |
| `hub/rooms/<room_id>/transcript.jsonl` | One line per message, each with its `seq`, author kind (`owner`, `agent` or `system`), seat, content, attachments and time |
| `hub/rooms/<room_id>/attachments/` | Files the owner attached to a message |
| `hub/rooms/<room_id>/meetings/<meeting_id>.md` | The minutes of one captured slice, one file per capture, never rewritten |
| `hub/rooms/<room_id>/minutes.md` | The latest minutes, so reading a room needs no lookup |
| `team/minutes/<YYYY-MM-DD>-<room-name>.md` | Each captured slice again, in the shared team directory, so it opens in the file panel and is tracked like any team file. A name already taken that day gets `-2`, `-3`, and so on |

A room id is `room_` followed by 8 to 32 lowercase letters and digits. The transcript is appended to line by line: a torn last line after a crash is dropped and `last_seq` is taken from the file that is further ahead, so a room never loses a whole transcript to one bad write. A room's history is the room's own: it is not an agent's memory. What an agent takes away from a room goes into that agent's episodes when the room is archived (see [Archive](#archive)).

Captured notes are part of a room's state too: `room.json` also holds the list of captured meetings, the newest sequence number captured, and where the latest minutes file is.

A room is `active` or `archived`. An archived room is read-only and keeps its transcript. Rooms are listed with `GET /api/hub/rooms`, created with `POST /api/hub/rooms` (name, optional topic, at least one seat), changed with `PATCH /api/hub/rooms/{id}` (name, topic, add or remove seats, pin), and read with `GET /api/hub/rooms/{id}`.

**Pinned rooms.** Any active room can be pinned, by sending `pinned: true` when it is created or in a later `PATCH`. Pinned rooms are listed under **Rooms** in the left rail with their own unread badge, so a room used daily is one click away instead of one search away. Pinning is a flag on the room, stored in `room.json` and returned by every room read; unpinning changes nothing else. A room created before pinning existed is not pinned. Archiving does not unpin a room, but an archived room is not shown in the rail until it is reopened.

## Speaker selection

Each owner message is routed to seats by one of two modes. The mode is a per-room toggle.

**Mentions only** (`mentions_only`, the default). An `@Name` in the message names a seat on the roster; a message that mentions one or more seats queues those seats, in the order they were mentioned, and each takes a turn in that order. An agent can hand the floor on the same way: an `@Name` in its reply queues that seat next. A message that mentions nobody is recorded in the transcript and gets no reply.

**Auto** (`auto`). After each owner message the hub asks the [decision model](system-one.md) which seat should answer, given the room's name and topic, the last few messages, and each seat's display name and role description. The chosen seat is queued. The decision model may answer that no agent needs to speak, in which case the message is recorded and nothing replies; that is also how a round ends on its own. A seat's role is the description the hub has for that agent, the same one the `TEAM` block shows. Auto selection needs the decision model to be configured; with none configured the room behaves as mentions-only, with no standing warning and no disabled state.

Agent-to-agent chaining is bounded, in both modes. One owner message opens a **turn window**: the agent turns that follow it, mentions and auto picks alike, count against a cap scaled to the roster size (one and a half turns per seat, rounded up, and never more than 16 turns in one window), and no seat takes more than three turns in one window. These limits are fixed in the `residuum-rooms` crate (`RoomServiceLimits`); there is no setting for them. When the cap is reached with seats still queued, the room pauses and the composer offers to continue; a new owner message opens a fresh window. `POST /api/hub/rooms/{id}/continue` continues a paused window.

Only seats whose agent is running are picked. Adding a seat to a room does not give it anything that was already said: it receives the bounded recent window described below from its first turn, not the room's whole history.

## Posting while an agent is speaking

A post is never refused with `409` because a seat is mid-turn. The owner's message is written to the transcript at once and shown in the feed. It opens a fresh turn window, which drops every seat still queued from the earlier message, whether it was queued by auto selection or by a mention, and queues the seats the new message itself `@mentions`. Routing for the new message is evaluated when the active turn ends.

## How a seat's turn runs

Each local seat speaks from a session of its own on its agent, addressed `external-room-<room_id>`, one session per room per agent. It is an [agent session](background-tasks.md) like any other: it shows in the agent's session list, takes a permit from the shared session budget, and runs on the agent's main model (`ModelSelector::Main`), so the seat answers with the agent's primary model and full persona rather than its background tier. It is kept apart from the agent's main conversation: nothing a seat says in a room is written to `recent_messages.json`, and room turns don't appear in the 1:1 chat.

**What a seat is told.** Each turn delivers one message to the session: the room's name and topic, who is on the roster, the messages since the seat last spoke (or the bounded recent window, below), the last message to answer, and who it is replying to. Every transcript entry handed over is its own tagged block carrying its sequence number, author name and author kind, and the text inside it is escaped, so a line written by the owner is marked as the owner's and a line by an agent as that agent's. One participant's text therefore cannot be laid out so that it reads as an owner line: the owner's lines come only from the owner's own posts.

**Catch-up is bounded.** A seat is given at most 50 messages and about 16,000 characters, newest first, back to the room's start if the room is shorter than that. When older messages were left out, the message says so and points at `room_read` for them. Images attached to the owner's message are sent inline when they are a supported type under the inline size limit; every other attachment is named with the path it was saved to under the room's `attachments/` directory, where the agent can read it with `read_file`. The reply is the turn's final text, posted to the transcript as that seat's message. A seat's reply is text only: a local seat cannot attach files to its reply, and paths it writes in its text are not turned into links.

**Failure.** If a seat's turn fails to start, or ends with an error, nothing is written to the transcript: the owner is told on the hub WebSocket with a `room_error` frame naming the room and the seat, with a plain-language `message` and the cause under `details` (see [Resync and errors](#resync-and-errors)). The seat simply has no message for that turn.

## Sibling and external seats

A seat's `kind` says where its agent runs. `local` is an agent on this hub. `sibling_a2a` is an agent on another Residuum hub of the same account, found through the relay; its seat id is `a2a:<instance>/<agent>` and it carries the `instance` slug, so two hubs can both seat an agent called `planner` without colliding. `external_a2a` is an agent named in a local agent's `config/a2a.json`, reached at the URL given there, with whatever headers it names for auth; it has no instance.

**Who can be seated.** `GET /api/hub/rooms/candidates` lists the local agents that are running and every remote agent the hub currently knows, each with `kind`, `instance`, a display name, and `online`. For a remote agent the name comes from its agent card and `online` means the card was fetched; an agent whose card could not be fetched is listed as offline. Before answering, the route refetches any card more than a minute old, so the list reflects an agent that just came up or went away; a hub that cannot be reached costs the request one fetch timeout, no more. A remote agent that is offline can be seen in the list but not added to a room. Cards are also refreshed in the background on their own, so a seat's name and reachability do not depend on someone opening the picker.

**How a remote turn runs.** The hub sends the remote agent the same turn a local seat gets, the room's name and topic, the roster, and the messages since that seat last spoke in the same escaped framing, over A2A `message/send`. The message is marked as a room turn (`residuum.room`) with the room's id and name, which is what lets a sibling hub seat it properly (below). If the agent's card offers streaming the reply is read as it arrives; if not, the hub polls the task until it completes, within a bounded time. The reply's text becomes the seat's message in the transcript. Files the remote agent returns with its reply are saved under the room's `attachments/` and shown on its message, the way the owner's are. **Stop** cancels the remote task where the protocol allows it and abandons it otherwise; nothing partial is written. A remote turn that fails or times out is reported the same way a local one is, with a `room_error` frame, and leaves no message.

Remote turns count against the same turn window as local ones, so a remote agent cannot keep a room talking past the cap.

**On the sibling's side.** A Residuum hub that receives a room turn from a sibling hub runs it as a session of its own for that room, `external-room-<room_id>`, on the agent's main model, exactly as it would for a room it hosts. The agent there sees the room and takes part without any setup of its own: nothing needs to be configured on the far hub for its agent to join a room hosted elsewhere. Only a sibling hub's message is treated this way. A room-marked message from any other caller is delivered like any other A2A message, on the tier that caller normally gets, and can neither open a room session nor close one.

**Wrap-up.** When a capture, an archive or a removal ends a sibling seat's part in the room, the hosting hub sends that seat's hub the minutes together with whatever the seat had not yet seen, marked as a room close (`residuum.room_close`). The sibling hub ends the room session with that text, no model turn, so what was said lands in its agent's memory as it does for a local seat. No reply is expected, and the request is bounded so a sibling that is down cannot hold up the archive. An external seat is sent the minutes and its unseen messages as an ordinary closing message that says no reply is needed; what it does with them is up to it. A remote seat whose hub could not be reached at wrap-up is marked as not having seen that part of the room, and is not told it did.

**Where remote agents come from.** Siblings are discovered through the relay and come and go with it. External agents are read from `a2a.json` when the hub starts, each time an agent starts, and whenever an agent's `a2a.json` is reloaded. Saving `a2a.json` from the web UI therefore reaches rooms on the next reload, as it does for the agent's own A2A client. A file that cannot be read is skipped with a warning and the agents already listed stay.

## Stop

**Stop** in a room cancels the turn in flight and nothing else. The hub calls `cancel_current_turn` on the speaking seat's session, which stops it the same way [stopping a session](turn-control.md) does: the model call is cancelled at once, a tool running is interrupted rather than run to completion and its result is recorded as a cancellation, and the stop is noted in the session's history. The seat's session returns to `Idle` and stays open for the room's next turn; it is not ended. Every queued seat is cleared, so nothing else speaks until the owner posts again. An idle room's Stop does nothing.

## Unread count

Each room keeps `last_read_seq`, the newest sequence number the owner has seen, sent by the client as `POST /api/hub/rooms/{id}/read` while the room is open. The unread count is the messages after it that are not the owner's own posts and not system notices: only what agents said counts. The Team rail's **Rooms** row shows the total of these counts across active rooms as a numeric badge (archived rooms are not counted), and each room's count goes away when the room is opened.

## Meeting notes

**Capture notes** (`POST /api/hub/rooms/{id}/capture-notes`, **Capture Notes** in the room) writes minutes for everything said since the last capture, and the room carries on. **Archive** does the same for whatever is left unsaid, then closes the room.

**Who writes the minutes.** The first seat on the room's roster whose agent is running writes them, from its agent's main model, in one completion with no tools and outside any session: nothing is written to that agent's conversation history and no session run starts, and the token use is recorded under that agent as `room_minutes`. If no seat's agent is running, or the model fails or answers with nothing, the hub writes a plain template instead (the room, its topic, who was present and the sequence range covered). Capturing notes and archiving therefore never fail because a model is down; the log says which happened.

**What a capture writes.** Each capture covers one slice of the conversation, the messages after the previous capture up to that moment, and leaves six things behind:

- the slice's minutes in the room, under `meetings/`;
- the same text as the room's latest `minutes.md`;
- a file in the shared team directory, `team/minutes/<date>-<room-name>.md`, committed like any team file so it is tracked, versioned and opens in the file panel;
- one item in the owner's Inbox, in the workspace of the first seat on the roster (announced on the hub at once, so the badge and phone notification do not wait for a file scan);
- one item in each roster seat's own agent Inbox, whether or not that seat spoke in the slice. A seat removed from the roster earlier gets nothing from after its removal;
- a system notice in the transcript marking where the slice ended, naming the minutes file. It is not unread, and it is the only system message a capture adds.

Each seat's session is then wrapped up: the part of the slice it had not seen is appended to its room session and the session is ended with a note naming the minutes file, so what was said lands in that agent's episodic memory (see [Archive](#archive-and-delete)). A turn in flight is stopped first, and the messages posted before it are what gets captured.

**Repeating a capture** with nothing new since the last one is refused with `409`, as is capturing notes in an archived room; nothing is stopped or written in either case. Archiving a room that is already archived, or one with nothing new since its last capture, writes no second set of minutes.

## Archive and delete

**Archive** (`POST /api/hub/rooms/{id}/archive`) closes the room for new messages and gives each seat what it has not yet seen. It first captures notes for anything not yet captured, as above. Then, for every local seat on the roster, the hub takes the transcript tail after the last message that seat was handed and appends it to that seat's session with `flush_and_close_conversation`: the session's history and memory pipeline take the text in with no model turn, so archiving adds no inference beyond the minutes. The session is then ended. The seat's agent leaves the room with what was said in its own episodic memory, through the same merge writer as any other session. A seat that was removed from the roster earlier is still closed, but gets nothing said after its removal. The transcript stays readable, and the room stays listed as archived.

**Delete** (`DELETE /api/hub/rooms/{id}`) stops every live seat session cleanly, without flushing anything into memory, and removes the room's directory and record. A delete that arrives while an archive is in flight waits for it. Deleted rooms are not recoverable.

## The `ROOMS` block and `room_read`

An agent that is on a room's roster, active or archived, or ever was, gets a `ROOMS` block in its system prompt, beside the `TEAM` block. It comes from the hub, not from a file, and holds one line per room: its name, id, status and participant count, at most 20 rooms. That is all it holds on purpose. The block sits in the cached part of the prompt, so it carries nothing that changes from turn to turn (no "5m ago", no ordering by recency): a relative timestamp would invalidate the prompt cache on every turn.

`room_read` is the agent's way to see more. With no `room_id` it lists the rooms the agent is or was part of, with status, roster, message count and last update, and the minutes file of any room that has captured notes. With a `room_id` it returns the room's name, status, topic, minutes file and roster, and the newest transcript messages, oldest first, up to `limit` (default 50, at most 200). A room that has captured notes then adds `## Captured Meetings`, one line per slice with when it was captured, the sequence numbers it covers and its minutes file, and `## Minutes`, the latest minutes in full. It is read-only: it changes no room state, no read cursor and no 1:1 history, and it refuses a room the agent never took part in. It is registered for the main agent and for every session when the hub runs rooms, and omitted otherwise. The block tells the agent to use it for transcripts.

## Resync and errors

Room changes reach the web UI on the hub WebSocket (`/api/hub/ws`) as `room_updated`, `room_message` (with the room's unread count), `room_turn_state` (which seat is speaking, the queued seats, and the window's use and cap), `room_deleted` and `room_error`. A client that falls behind and loses frames gets a `room_resync` with the number it missed, and fetches the room list and each open room's detail again, so a typing indicator can't be left stuck on a seat that has already finished, and a room doesn't show a stale roster.

Failures are surfaced, not logged away. A turn that fails to start, a reply that couldn't be stored, a seat whose agent stopped mid-turn, and a room whose state couldn't be read or saved each send a `room_error` frame on `/api/hub/ws` with the `room_id`, an optional `seat_id`, a `message` for the person and the cause under `details`, and the web shows the last one for the room. An error is never written into the transcript, neither as content nor as a system notice, so a participant's text cannot imitate one and the transcript holds only what was said. A speaker selection that fails is not reported this way: when a configured decision model can't be reached, the room stays idle for that round and `room_turn_state` carries the reason in `selector_error`. A paused window is a state, not an error: `room_turn_state` says `paused_at_cap` and the composer offers Continue.

## HTTP

| Route | Purpose |
|---|---|
| `GET /api/hub/rooms` | Every active and archived room, newest first |
| `POST /api/hub/rooms` | Create a room (`201 Created`) |
| `GET /api/hub/rooms/candidates` | Every agent that can be added as a seat: local agents that are running, sibling-hub agents (`kind: sibling_a2a`, with `instance`) and external A2A agents (`kind: external_a2a`), each with whether it is online |
| `GET /api/hub/rooms/{id}` | A room's metadata (including its captured meetings), roster, recent transcript, unread count, active turn and latest `minutes_markdown` |
| `PATCH /api/hub/rooms/{id}` | Rename, change the topic or routing mode (`mentions_only` / `auto`), add or remove seats, pin or unpin (`pinned`) |
| `POST /api/hub/rooms/{id}/messages` | The owner's post, with upload ids from `/api/hub/uploads`. `202 Accepted` with the stored message; the turns it starts arrive on the socket |
| `GET /api/hub/rooms/{id}/attachments/{att_id}` | The bytes of one attachment on a message in the room |
| `POST /api/hub/rooms/{id}/read` | Mark everything up to `seq` as read |
| `POST /api/hub/rooms/{id}/continue` | Continue a window paused at its cap (`202 Accepted`). `409` unless the room is active and paused |
| `POST /api/hub/rooms/{id}/stop` | Stop the turn in flight |
| `POST /api/hub/rooms/{id}/capture-notes` | Write minutes for everything said since the last capture and keep the room open. The body is optional: empty is `{ "mode": "new" }`. `200 OK` with the room, its transcript and `minutes_markdown`; `409` on an archived room or with nothing new to capture |
| `POST /api/hub/rooms/{id}/archive` | Archive. `200 OK` with the room, its transcript and `minutes_markdown` |
| `POST /api/hub/rooms/{id}/reopen` | Reopen an archived room |
| `DELETE /api/hub/rooms/{id}` | Delete |

`404` for an unknown room, `400` for a malformed id or body. An archived room refuses `POST .../messages` and `.../continue` with `409`; archive, reopen and stop are idempotent, so repeating them is not an error. Earlier minutes files are opened through the team file routes (`GET /api/team/workspace/file?path=minutes/...`); there is no separate minutes route.

## Code

`crates/rooms/src/`: `service.rs` (lifecycle, posting, routing, the turn window, stop, capture notes, minutes and their fan-out, archive and delete), `selector.rs` (the decision-model speaker question), `mentions.rs` (`@Name` matching), `store.rs` (`room.json` and `transcript.jsonl`), `participants.rs` (the local seat trait the gateway implements, and `A2aRoomDriver`, which serves sibling and external seats over the hub's shared A2A client registry), `agent_view.rs` (the `ROOMS` block and `room_read`'s data) and `types.rs`. The agent side is `crates/gateway/src/rooms.rs` (the `external-room-<room_id>` session, the turn message, the wrap-up flush and the minutes completion). The tool is `RoomReadTool` in `crates/tools/src/rooms.rs`; the HTTP routes are `crates/hub/src/http/rooms.rs`. The hub builds the rooms' remote-agent registry and reads `a2a.json` into it in `crates/hub/src/services.rs` (`sync_rooms_a2a`); the receiving side on a sibling hub is in `crates/a2a/src/executor.rs`. Log lines come from the `residuum_rooms` crate, so `RUST_LOG=residuum_rooms=trace` follows a room.
