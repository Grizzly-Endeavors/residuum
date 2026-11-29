# Tool Contracts

This document is the source of truth for every tool exposed to the LLM. It must be kept in sync with the Rust `definition()` implementations in this directory.

---

## `read_file`

**Source:** `read.rs` · `ReadTool`

**Description sent to LLM:**
> Read the contents of a file. Each output line is prefixed with its line number and a tab (e.g. `   1\thello`); the prefix is not part of the file, so leave it out of edit_file's old_string. Unless a limit is given, returns at most 2000 lines or 30000 characters per call, whichever comes first, and the header names the offset to continue from. There is no file size limit, and the output header reports the file's total size and line count. Lines longer than 2000 characters are cut. Image files (JPEG, PNG, GIF, WebP) are returned as inline images for visual inspection instead of raw bytes, capped by the model API's inline image size limit.

### Input

| Parameter | Type    | Required | Description                                      |
|-----------|---------|----------|--------------------------------------------------|
| `path`    | string  | yes      | Absolute or relative path to the file to read. A path starting with "team/" is in the shared team folder |
| `offset`  | integer | no       | Line number to start reading from (0-based, default: 0) |
| `limit`   | integer | no       | Maximum number of lines to read (default: 2000, and a page without a limit also stops at a character budget) |

### Output

**Text files:** a header line reporting the file's total size and line count, then lines formatted as `{line_num:>4}\t{content}` joined by newlines. The header adds a range note (`showing lines X-Y of N`) when the output doesn't cover the whole file. When lines remain after the range, the note also names the offset to continue from (`; continue with offset=Y, or use exec with grep to find specific content`). Without a `limit`, a page stops at 2000 lines or once its numbered lines reach 30000 characters, whichever comes first, so it fits under the turn loop's 32,000-character limit for tool results (see [Large Tool Results](../../docs/systems-usage/turn-control.md#large-tool-results)); an explicit `limit` returns every requested line. A line-truncation note when any line exceeds 2000 characters (`... (truncated)`). There is no file size limit — a large file is paged by `offset`/`limit`, not refused, and is streamed rather than loaded whole into memory.

**Image files** (JPEG, PNG, GIF, WebP): returns a text summary (`[Image: {filename}, {size} KB]`, or `[Image: {filename}, {size} KB, downscaled from {orig_w}×{orig_h} to {new_w}×{new_h}]` when either dimension exceeded 8000 pixels and was downscaled preserving aspect ratio) plus inline base64-encoded image data via `ToolResult.images`. The image's media type comes from its leading bytes (PNG, JPEG, GIF, WebP), and from the file extension only when the bytes match none of them, so a JPEG saved as `.png` is labeled `image/jpeg`. The `offset`/`limit` parameters are ignored for images. Capped at the model API's inline image size limit (20 MB); over that, the error names the limit as a model API fact, not a residuum one.

On error (returned as `is_error = true`):
- File does not exist or cannot be read
- Image exceeds the model API's inline size limit

**Side effect:** Records the path in the `FileTracker` (enables subsequent `write_file`/`edit_file`). For a file under `team/`, the tracker also records the file's version (the mtime-based token the web file API uses, plus the number of writes the team write coordinator has recorded for it), taken just before the file is read.

A relative `path` resolves against the agent's workspace root, not the process's current directory. A relative `path` starting with `team/` (or exactly `team`) resolves in the shared team directory instead; see [Team files](../../docs/systems-usage/team-files.md).

---

## `write_file`

**Source:** `write.rs` · `WriteTool`

**Description sent to LLM:**
> Write content to a file. Creates parent directories if they don't exist. Overwrites the file if it already exists. Existing files must be read with read_file before overwriting.

### Input

| Parameter | Type   | Required | Description                                   |
|-----------|--------|----------|-----------------------------------------------|
| `path`    | string | yes      | Absolute or relative path to the file to write. A path starting with "team/" is in the shared team folder |
| `content` | string | yes      | The content to write to the file              |

### Output

On success: `"wrote {N} bytes to {path}"`, followed by one line per diagnostic if `path` is one of the strictly-parsed files `residuum_a2a::diagnostics_dispatch` recognizes (`config.toml`, `providers.toml`, `config/channels.toml`, `config/mcp.json`, `config/a2a.json`, `HEARTBEAT.yml`, a skill's `SKILL.md`): `"\n{file name} {location}: {message}"` (e.g. `"HEARTBEAT.yml line 14: schedule must be a duration like \"30m\""`). The write always happens even when content is invalid — diagnostics report the problem rather than blocking the write, so the agent can fix it on its next turn. A clean file, or a path this module doesn't understand, leaves the result unchanged.

On error:
- `PathPolicy` rejects the write path (targets a protected config or credential-store file)
- File already exists but has not been read via `read_file` first
- The path is inside a `team` entry of the agent's own directory (`team` is reserved for the shared team folder)
- The file is under `team/` and changed since this tool set read it (or was created since, when the write meant to create it). Nothing is written. The error names the path (as `team/...`), says who changed it (`teammate {name}`, `the user`, `another session of yours`, or `an unknown writer (a change made outside Residuum)`), and tells the agent to read it again and reapply its change
- Directory creation fails
- Write fails

**Side effect:** Records the path in the `FileTracker` after a successful write. A write under `team/` takes that path's lock, compares the file's current version with the one recorded at the last read or write, writes atomically only when they match, and records the agent as the path's last writer.

**Note:** `config.toml` and `providers.toml` are writable (the agent may edit them on the user's behalf); `config.example.toml`/`providers.example.toml` are always blocked — Residuum regenerates them from its own defaults on every startup. See the `residuum-system` skill's [config reference](../../assets/bundled-skills/residuum-system/references/config.md) for which file holds what and how to edit them.

A relative `path` resolves against the agent's workspace root, not the process's current directory. A relative `path` starting with `team/` resolves in the shared team directory; see [Team files](../../docs/systems-usage/team-files.md).

---

## `edit_file`

**Source:** `edit.rs` · `EditTool`

**Description sent to LLM:**
> Edit an existing file by replacing exact text. Each entry in 'edits' replaces old_string with new_string; old_string must match the file exactly once (include surrounding lines to make it unique) unless replace_all is true. Edits apply in order, each seeing the result of the ones before it, and the file is only written if every edit succeeds. Copy old_string from read_file output without the line-number prefix. To delete text, use an empty new_string. The file must have been read with read_file first. Use this over write_file when changing part of an existing file.

### Input

| Parameter | Type   | Required | Description                                          |
|-----------|--------|----------|------------------------------------------------------|
| `path`    | string | yes      | Path to the file to edit. A path starting with "team/" is in the shared team folder |
| `edits`   | array  | yes      | Replacements to apply, in order (at least one entry) |

Each `edits` entry:

| Field         | Type    | Required | Description                                                                 |
|---------------|---------|----------|-----------------------------------------------------------------------------|
| `old_string`  | string  | yes      | Exact text to replace; must be non-empty and differ from `new_string`       |
| `new_string`  | string  | yes      | Replacement text; empty deletes `old_string`                                |
| `replace_all` | boolean | no       | Replace every occurrence instead of requiring exactly one (default `false`) |

### Matching

- Edits apply in order to an in-memory copy; each sees the result of the ones before it. The file is written once, only if every edit succeeds.
- `old_string` is matched exactly first. It must occur exactly once unless `replace_all` is set.
- Only when there is no exact match, the tool retries comparing whole lines with leading and trailing whitespace trimmed. That match is used only if it occurs exactly once; `new_string` is still written verbatim, and the result carries a note naming the edit.
- Line breaks in `old_string` and `new_string` are converted to the style most of the file's lines use, so CRLF files stay CRLF. A missing trailing newline is preserved.

### Output

On success: `"edited {path} ({N} replacement(s))"`, then one `note:` line per edit that matched only after ignoring whitespace, a blank line, and a preview of the changed regions in the final file. The preview uses `read_file`'s `{line_num:>4}\t{content}` format with 2 lines of context, separates regions with `   …`, and is capped at 60 lines. If `path` is one of the strictly-parsed files `residuum_a2a::diagnostics_dispatch` recognizes, one line per diagnostic follows — see `write_file`'s output for the exact shape. The edit always applies even when the result is invalid.

On error (returned as `is_error = true`; nothing is written):
- `PathPolicy` rejects the path (targets a protected config or credential-store file)
- File does not exist (points to `write_file`)
- File has not been read via `read_file` first
- The path is inside a `team` entry of the agent's own directory (reserved for the shared team folder)
- The file is under `team/` and changed since this tool set read it: same refusal and message as `write_file`; nothing is written
- An edit fails, reported as `"edit {i} of {n}: {reason}. No changes were written to {path}"`, where the reason is one of:
  - `old_string` matches several places without `replace_all` (lists up to 10 line numbers)
  - `old_string` is not found (with a hint when it includes `read_file`'s line-number prefix)
  - no exact match, and the whitespace-insensitive retry matches several places (lists line numbers)

Malformed arguments (missing `path` or `edits`, an empty `edits` list, an entry missing `old_string`/`new_string`, an empty `old_string`, or identical `old_string` and `new_string`) return a `ToolError::InvalidArguments`.

A relative `path` resolves against the agent's workspace root, not the process's current directory. A relative `path` starting with `team/` resolves in the shared team directory, and the edit runs under that file's write lock exactly as `write_file` does; see [Team files](../../docs/systems-usage/team-files.md).

---

## `exec`

**Source:** `exec.rs` · `ExecTool`

**Description sent to LLM (Unix):**
> Execute a shell command and return its output. Commands run via `sh -c` with a configurable timeout (default 120 seconds). Output over 30000 bytes keeps the start of stdout and the end of stderr (and the end of stdout when the command fails) and says how many bytes were left out. Terminal colour codes are removed. Use `keys` to expose agent keys as environment variables (see agent_keys_list); use `store_output_as` to store stdout as a new agent key instead of returning it.

**Description sent to LLM (Windows):**
> Execute a shell command and return its output. Commands run via `cmd /C` with a configurable timeout (default 120 seconds). Output over 30000 bytes keeps the start of stdout and the end of stderr (and the end of stdout when the command fails) and says how many bytes were left out. Terminal colour codes are removed. Use `keys` to expose agent keys as environment variables (see agent_keys_list); use `store_output_as` to store stdout as a new agent key instead of returning it.

Both forms are listed because the description reflects the platform the binary was built for.

### Input

| Parameter         | Type     | Required | Description                               |
|-------------------|----------|----------|-------------------------------------------|
| `command`         | string   | yes      | The shell command to execute              |
| `timeout_secs`    | integer  | no       | Timeout in seconds (default: 120)         |
| `keys`            | string[] | no       | Agent key names to expose to this command, each as its uppercased name (`github_token` → `$GITHUB_TOKEN`) |
| `store_output_as` | object   | no       | `{ name, description? }` — store stdout as an agent key instead of returning it |

### Output

On success (exit code 0): stdout, followed by `STDERR:\n{stderr}` if stderr is non-empty. If both are empty, returns `"(no output)"`.

On error (exit code ≠ 0): `"command exited with code {N}\n{stdout+stderr}"`, where stdout also keeps its end (see the cap below).

On timeout: the command's whole process tree is killed (not just the immediate shell), and the result is an error carrying whatever stdout/stderr it had already produced: `"command timed out after {N} seconds; its process tree was killed"`, followed by `STDOUT so far:\n{stdout}` and/or `STDERR so far:\n{stderr}` for whichever are non-empty.

On cancellation (the turn was stopped while the command was running): same process-tree kill and same partial-output shape, reported as a cancellation rather than a failure — `"the turn was stopped while this command was running; its process tree was killed"` plus whatever `STDOUT so far` / `STDERR so far` it had produced. See [Stopping a Turn](../../docs/systems-usage/turn-control.md).

Output is capped at 30000 bytes across stdout and stderr, with the omission notes counted inside the cap. The cap sits under the turn loop's 32,000-character limit for tool results (see [Large Tool Results](../../docs/systems-usage/turn-control.md#large-tool-results)), so exec's output is never cut a second time. Stderr shows its last 7500 bytes. Stdout shows its first bytes, and for a failing command (non-zero exit, timeout or cancellation) its last bytes as well, with the head taking a quarter of stdout's share; the end shown is the true end of stdout at every size. Each cut is marked in place as `[… {N} bytes of {stdout|stderr} omitted …]`. Partial output from a timeout or cancellation is shaped the same way.

With `keys`: an unknown name returns `"unknown agent key(s): {names}. Available: {names}. Nothing was run."` without spawning anything. Without an agent key store: `"agent keys are not available in this context. Nothing was run."`

With `store_output_as`:
- Exit 0 with non-empty stdout: stdout (trailing newline trimmed) is stored as an agent-created key, and the result is `"stored agent key '{name}' ({N} bytes). Use it with keys: [\"{name}\"] as ${NAME}."` plus any stderr. **Stdout is never returned.** There is no minimum length; a value under 8 characters is still stored, with `" Warning: {reason}."` appended naming that it can't be redacted from output reliably. Naming an existing key — the agent's own or one the user created — replaces it; replacing a key the user created also publishes a notice naming it (see [Agent keys](../../docs/systems-usage/agent-keys.md)).
- Non-zero exit: `"command exited with code {N}; nothing was stored and stdout was discarded"` plus stderr.
- Empty stdout: `"command produced no stdout; nothing was stored"`.
- An invalid name is refused before the command runs (`"... Nothing was run."`).
- A value that fails storage rules (contains a NUL byte): `"command succeeded but its output was not stored: {reason}. stdout was discarded."`
- Timeout or cancellation: nothing is stored and stdout is discarded from the message too, the same as a non-zero exit — `"{reason}; nothing was stored and stdout was discarded"` plus stderr.

stderr in a `store_output_as` result is redacted against the new value as well as every existing key.

### Side effects

Commands are resolved against the configured tool `PATH`: the directories in
`[tools].path` and the default `~/.residuum/hub/bin`, prepended to the inherited
`PATH`. Binaries dropped into those dirs are runnable without a rebuild. See
[Tool PATH](../../docs/systems-usage/tools.md).

Named keys are set only in the spawned child's environment. `store_output_as` writes to the agent key store. Every agent-key value in the result — this tool's or any other — is replaced with `[agent-key:<name>]` by the turn loop before the result is recorded or sent anywhere. See [Agent keys](../../docs/systems-usage/agent-keys.md).

The spawned command runs in its own process group (Unix) so a timeout or cancellation can kill the whole tree it started, not just the immediate shell — killed via `killpg` on Unix, `taskkill /T /F` on Windows. A stop or timeout races against the running command rather than waiting for the tool call to return, and stays in force until the command's output closes: a command that exits but leaves a background process holding its stdout or stderr open (`some-daemon & echo started`) still ends at its timeout or a stop, with that process's tree killed, instead of keeping the call open for as long as the process lives; the call's own child process is what gets killed, not any process a future background-command feature hands off elsewhere. See [Stopping a Turn](../../docs/systems-usage/turn-control.md).

The command starts in the agent's workspace root (`Command::current_dir`), not the process's current directory.

---

## `agent_keys_list`

**Source:** `agent_keys.rs` · `AgentKeysListTool`

**Description sent to LLM:**
> List the agent keys (API keys, tokens) available to exec. Shows each key's name, the environment variable it is exposed as, who created it, and its description. Values are never shown; use a key by naming it in exec's `keys` parameter.

### Input

None.

### Output

`"{N} agent key(s). Expose one to a command with exec's \`keys\` parameter; values are redacted from all output."` followed by one line per key: `"- {name} -> ${ENV_VAR} (created by user|agent): {description}"` (`(no description)` when empty).

With no keys: a message saying the user can add one with `residuum agent-keys set <name>` or in the web UI under Settings → All agents → Saved keys, and that the agent can mint one with exec's `store_output_as`.

On error: `"couldn't read the agent key store: {reason}"`.

---

## `agent_key_delete`

**Source:** `agent_keys.rs` · `AgentKeyDeleteTool`

**Description sent to LLM:**
> Delete an agent key, including one the user created. Deleting a key the user created is checkpointed and reported to the user, who can restore it from checkpoint history.

### Input

| Parameter | Type   | Required | Description                        |
|-----------|--------|----------|------------------------------------|
| `name`    | string | yes      | Name of the agent key to delete    |

### Output

On success: `"deleted agent key '{name}'"`. Deleting a key the user created also publishes a notice naming it (see [Agent keys](../../docs/systems-usage/agent-keys.md)).

On error: `"no agent key named '{name}'"`, or a store read/write failure.

---

## `memory_search`

**Source:** `memory_search.rs` · `MemorySearchTool`

**Description sent to LLM** (fixed; the same whether or not vector search is available):
> Search past conversation observations, interaction chunks, and knowledge wiki pages by keyword (BM25 full-text search), adding vector similarity when vector search is available. Returns matching results with relevance scores and snippets; a wiki result's ID is the page path to open with read_file. Supports filtering by source type, date range, and episode IDs.

### Input

| Parameter         | Type            | Required | Description                                                  |
|-------------------|-----------------|----------|--------------------------------------------------------------|
| `query`           | string          | yes      | Search query (supports AND, OR, phrase queries with quotes)  |
| `limit`           | integer         | no       | Maximum results to return (default: 5, at most 50; a larger value counts as 50, a value below 1 counts as 1) |
| `source`          | string          | no       | Filter by source: `"observations"`, `"episodes"`, or `"wiki"`. Omit to search all three. |
| `date_from`       | string          | no       | Filter on or after date (YYYY-MM-DD, inclusive)              |
| `date_to`         | string          | no       | Filter on or before date (YYYY-MM-DD, inclusive)             |
| `episode_ids`     | array\<string\> | no       | Filter to results from these episode IDs (excludes wiki pages) |
| `min_score`       | number          | no       | Override the configured relevance threshold for this search only (0.0-1.0) |

### Output

On success with results:
```
Found {N} result(s):

1. [{source_type}] {id} | {date} | lines {s}-{e} (score: {score})
   {snippet}
```
If any candidate scored below the relevance threshold, a trailing note is appended: `"({N} additional weaker match(es) fell below the relevance threshold; pass a lower min_score to see them)"`.

On success with no results above the threshold but some below it: `"no strong matches; {N} weaker match(es) fell below the relevance threshold — pass a lower min_score to see them"`

On success with no results at all: `"no results found"`

On error: `"search failed: {reason}"`

---

## `memory_get`

**Source:** `memory_get.rs` · `MemoryGetTool`

**Description sent to LLM:**
> Retrieve a raw transcript by episode ID or session run ID — provide exactly one of the two. Use episode_id after memory_search to drill into a merged episode's full conversation. Use run_id to read a session run's transcript directly from the session store — e.g. to follow a resume pointer to a run that produced no episode, or to check on a run that's still in progress. Returns formatted message lines with role labels and line numbers. A tool result line over 500 chars is shown truncated with its original length; pass expand_line with that line number to retrieve it in full.

### Input

| Parameter     | Type    | Required | Description                                              |
|---------------|---------|----------|----------------------------------------------------------|
| `episode_id`  | string  | one of `episode_id`/`run_id` | The episode ID to retrieve (e.g., `"ep-001"`) |
| `run_id`      | string  | one of `episode_id`/`run_id` | The session run ID to retrieve (e.g., `"run-1234567890-abcd1234"`) |
| `from_line`   | integer | no       | Start reading from this line offset (1-indexed, default: start) |
| `lines`       | integer | no       | Number of message lines to return (default: 50, max: 200) |
| `expand_line` | integer | no       | Return this one line number in full, uncut by the 500-char tool result truncation. Overrides from_line/lines. |

**Security:** `episode_id`/`run_id` containing `/`, `\`, or `..` is rejected with a path-traversal error.

### Output

On success (episode mode): formatted transcript with header (`Episode: {id}`), message lines as `[line {N}] {Role}: {text}`, and an optional footer showing the range when `from_line`/`lines` are used. A `Tool:` line over 500 chars is truncated with `(showing 500 of {N} chars; use memory_get with expand_line={N} to see the full result)`.

On success (run mode): formatted transcript with header (`Run: {run_id} | address: {address} | category: {category} | state: {state}`, plus `| episode: {id}` once merged), the same `[line {N}] {Role}: {text}` message lines and truncation notice, and the same range footer. A run that hasn't completed yet is read from its live incremental transcript.

On success with `expand_line`: the same header, followed by just that one line's message with its full content (no 500-char truncation). `from_line`/`lines` are ignored when `expand_line` is given.

On error:
- Both `episode_id` and `run_id` given → `"provide exactly one of 'episode_id' or 'run_id', not both"`
- Neither given → `"missing required 'episode_id' or 'run_id' argument"`
- Episode not found → `"episode '{id}' not found"`
- Run not found → `"run '{id}' not found; use list_agents to find live session addresses, or memory_search for merged episodes"`
- `episode_id`/`run_id` is empty or contains invalid characters
- Failed to read transcript file

---

## `skill_activate`

**Source:** `skills.rs` · `SkillActivateTool`

**Description sent to LLM:**
> Load a skill's full instructions into the system prompt. Use when a task matches an available skill's description.

### Input

| Parameter | Type   | Required | Description                                          |
|-----------|--------|----------|------------------------------------------------------|
| `name`    | string | yes      | Name of the skill to activate (case-insensitive)     |

### Output

On success: `"Activated skill '{name}'."`

On error: skill not found, or the skill is already active, or the skills rescan failed (`"failed to rescan skills: …"`).

When the rescan dropped an active skill, one line per dropped skill follows the activation message (on success or error), e.g. `Deactivated skill "{name}" — its files were removed or it can't be loaded from your skill directories.`

On error, each new notice from the rescan follows as well, one line each: an unreadable skills directory, a skill skipped for invalid frontmatter (`skipped skill at {path}: …`), or a skill with an oversized description. A notice is new when this skill state has not produced it in an earlier scan.

**Side effects:** Rescans the skill directories before activating, so a skill authored since startup can be activated and an active skill whose files were removed is dropped. Each dropped skill is published to the system notification channel and named in the output. A new notice from the rescan is published to the channel as well. A notice that persists is not published again by this tool; startup and config reload publish every notice. Appends the skill's markdown body to the active system prompt.

---

## `skill_deactivate`

**Source:** `skills.rs` · `SkillDeactivateTool`

**Description sent to LLM:**
> Remove a skill's instructions from the system prompt when no longer needed.

### Input

| Parameter | Type   | Required | Description                         |
|-----------|--------|----------|-------------------------------------|
| `name`    | string | yes      | Name of the skill to deactivate     |

### Output

On success: `"Deactivated skill '{name}'."`

On error: skill is not currently active.

**Side effect:** Removes the skill's instructions from the active system prompt.

---

## `schedule_action`

**Source:** `actions.rs` · `ScheduleActionTool`

**Description sent to LLM:**
> Schedule a one-off action to fire at a specific time. The action runs once and is removed after firing.

### Input

| Parameter    | Type            | Required | Description                                                                                                                                                       |
|--------------|-----------------|----------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `name`       | string          | yes      | Human-readable name for this action                                                                                                                               |
| `prompt`     | string          | yes      | The prompt to execute when the action fires                                                                                                                       |
| `run_at`     | string          | yes      | Always use local time without an offset (e.g. `2026-03-01T09:00:00`). Interpreted in the user's configured timezone. Must be in the future. |
| `agent_name` | string          | no       | A skill name (e.g. `"memory-analyst"`) to fork the session with that skill as its role. Omit to fork a plain session with no skill. `"main"` is rejected. |
| `model_tier` | string | no | A tier (`"small"`, `"medium"`, `"large"`) or an explicit `provider/model` id, the format `providers.toml` uses. An explicit model runs with no failover. Defaults to `"medium"`. |

### Output

On success: `"Scheduled '{name}' (id: {id}). Fires at: {datetime}"` (datetime in user's local timezone)

On error: invalid datetime, `run_at` in the past, or save failure.

**Side effect:** Persists the action to `scheduled_actions.json` and wakes the action scheduler.

---

## `list_actions`

**Source:** `actions.rs` · `ListActionsTool`

**Description sent to LLM:**
> List all pending scheduled actions with their IDs, names, fire times, and models, and say which are held because their model can't run.

### Input

No parameters required (empty object accepted).

### Output

On success: count header followed by one entry per action (fire times displayed in user's local timezone):
```
{N} action(s):
  {name} ({id}) — fires: {datetime} [skill: {skill}] [model: {model}] — held, not running: {reason}
```

`[skill: …]` appears for skill-routed actions, `[model: …]` for an action that names a model (a tier or a `provider/model` id), and `— held, not running: {reason}` for an action whose model can't run (an unreadable value, or a provider `providers.toml` doesn't have), which stays scheduled without running until its model works or it is cancelled.

When no actions exist: `"No pending scheduled actions."`

---

## `cancel_action`

**Source:** `actions.rs` · `CancelActionTool`

**Description sent to LLM:**
> Cancel a pending scheduled action by ID.

### Input

| Parameter | Type   | Required | Description          |
|-----------|--------|----------|----------------------|
| `id`      | string | yes      | Action ID to cancel  |

### Output

On success: `"Cancelled action '{id}'"`

On error: action not found, or save failure.

**Side effect:** Persists removal to `scheduled_actions.json` and wakes the action scheduler.

---

## `inbox_list`

**Source:** `inbox/agent.rs` · `InboxListTool`

**Description sent to LLM:**
> List inbox items, newest first. Shows unread/read status, title, source, and timestamp for each item. Find an item by its words with query. Lists 50 items at a time (limit, at most 200); when more match, the result ends with the before cursor that lists the next page.

### Input

| Parameter     | Type    | Required | Description                                                                          |
|---------------|---------|----------|---------------------------------------------------------------------------------------|
| `unread_only` | boolean | no       | Only show unread items (default false). Ignored when `archived` is true.             |
| `archived`    | boolean | no       | List archived items instead of active ones (default false). Pair with `inbox_restore`. |
| `query`       | string  | no       | Only items whose title, body or attachment filenames contain this text, ignoring case. Ignored when blank. |
| `limit`       | integer | no       | How many items one call lists (default 50, at most 200; a larger value counts as 200). |
| `before`      | string  | no       | The cursor a previous call ended with. Lists the items after it, which are older. Leave out to start from the newest. |

### Output

On success: count header followed by one entry per item, newest first (items with the same time are ordered by id):
```
{N} inbox item(s), newest first:
  [{read|unread}] {filename} — {title} ({source}, {timestamp})
```

With `archived: true`, the header reads `{N} archived item(s), newest first:` instead. With a `query`, `match` follows `item(s)`; with `before`, `after the cursor` follows that. `N` counts every item from the start of the page on, whatever the `limit`.

When more items follow the page, the entries end with a line naming the cursor of the next page:
```
Showing {n} of {N}. For the next page, call again with before="{cursor}" and the same query, unread_only and archived.
```
The cursor is `{unix ms}:{agent}/agent/{id}`, the same form the hub's mail thread list uses; the time is the item's stored local time read in the agent's timezone.

When no items are left to list: `"No inbox items found."` (or `"No archived items found."` with `archived: true`); with a `query` it reads `No inbox items match "{query}".`, and with `before` it ends `after the cursor.`

An item whose file name can't be used as an item id is left out and named in a closing note.

On error: `limit` is not a whole number of at least 1 (`"limit must be at least 1"`, `"limit must be a whole number, not {value}"`), or `before` is not a cursor a listing returned (`"the before cursor isn't one this list returned. ..."`).

---

## `inbox_read`

**Source:** `inbox/agent.rs` · `InboxReadTool`

**Description sent to LLM:**
> Read a single inbox item: an item of your own agent inbox by filename stem, or any agent's agent-inbox or user-inbox item by its ref. Shows the item's ref and full content and, when it is part of a mail thread with the user, the thread's earlier messages oldest first, each cut to its first 500 characters; read one in full by its ref. Marks an item of your own agent inbox as read; never changes another agent's item or a user-inbox item.

### Input

| Parameter | Type   | Required | Description |
|-----------|--------|----------|-------------|
| `id`      | string | yes      | Filename stem of an item in your own agent inbox (without .json extension), or a full ref `<agent>/<user\|agent>/<id>` as `user_inbox_list` and `inbox_read` show it |

An `id` without a `/` is a stem and names `<this agent>/agent/<id>`; a trailing `.json` is dropped. The item is looked up in the active inbox first, then the archive.

### Output

On success: the item, then its thread when it is part of a mail thread (a user message, or an agent's message to the user, linked by `in_reply_to`) with more than one message:
```
Ref: {agent}/{user|agent}/{id}
Title: {title}
Source: {source}
Time: {timestamp}
Archived: yes            (only for an archived item)
In reply to: {ref}       (only when the item answers a message)
Attachments: {paths}     (only if non-empty; absolute for another agent's item)

{body}

Thread "{subject}": message {k} of {n}.

Earlier messages, oldest first:     (only when k > 1)

--- From {the user[, to a, b] | agent} · {timestamp} · Ref: {ref}
Title: {title}
{body, cut to its first 500 characters}… [{n} more characters; read it in full with inbox_read and id {ref}]     (the note only when the body is cut)

Later messages (read with inbox_read): {ref}, {ref}     (only when k < n)
```

The requested item's own body is always shown whole. Only the earlier messages of its thread are cut.

On error:
- `id` is neither a valid stem nor a valid ref → invalid arguments
- No such agent, or no such item active or archived → `"failed to read inbox item '{id}': there is no agent named '{agent}'"` / `"... no inbox item {ref} was found"`. Without the hub's mailbox directory (see below) the message for another agent's item adds a note that only this agent's own inboxes could be read.

**Side effect:** Marks the item read on disk only when it is an active item of this agent's own agent inbox. Another agent's item, an archived item and any user-inbox item are left as they are.

**Reach:** The tool reads every agent's workspace through the hub's mailbox directory (`MailboxDirectory`, injected as `RegistryInjections::mailboxes`). Without one (a registry built in tests, or while the hub is shutting down) it reads only this agent's own inboxes, and threads show only the messages stored there.

---

## `inbox_archive`

**Source:** `inbox/agent.rs` · `InboxArchiveTool`

**Description sent to LLM:**
> Archive one or more inbox items by filename stem. Moves them to the archive directory.

### Input

| Parameter | Type            | Required | Description                                 |
|-----------|-----------------|----------|---------------------------------------------|
| `ids`     | array\<string\> | yes      | Filename stems of inbox items to archive    |

### Output

On success: `"Archived {N} item(s): {list}"`

On partial failure: success message plus `"Failed to archive {N} item(s): {errors}"`

On total failure: error with failure details.

**Side effect:** Moves `.json` files from inbox to `archive/inbox/`.

---

## `inbox_restore`

**Source:** `inbox/agent.rs` · `InboxRestoreTool`

**Description sent to LLM:**
> Restore one or more archived inbox items by filename stem. Moves them back to the active inbox. Use inbox_list with archived=true to find the filename stem to restore.

### Input

| Parameter | Type            | Required | Description                                  |
|-----------|-----------------|----------|-----------------------------------------------|
| `ids`     | array\<string\> | yes      | Filename stems of archived inbox items to restore |

### Output

On success: `"Restored {N} item(s): {list}"`

On partial failure: success message plus `"Failed to restore {N} item(s): {errors}"`

On total failure: error with failure details.

**Side effect:** Moves `.json` files from `archive/inbox/` back to inbox.

---

## `user_inbox_add`

**Source:** `inbox/user.rs` · `UserInboxAddTool`

**Description sent to LLM:**
> Add a new item to the user's inbox. Use this to explicitly send notes, reminders, or items for the human user to review later. Set in_reply_to to answer a message in its mail thread instead of starting a new one.

### Input

| Parameter     | Type             | Required | Description |
|---------------|------------------|----------|-------------|
| `title`       | string           | unless `in_reply_to` is set | A short summary of the item. A reply without one (or with a blank one) is titled `Re: <thread subject>`, with leading `Re:`s collapsed so they don't stack. |
| `body`        | string           | yes      | The detailed content of the item |
| `in_reply_to` | string           | no       | The ref (`<agent>/<user\|agent>/<id>`) of the mail message this item answers, which threads it under that message. A bare id names an item in this agent's own user inbox. |
| `attachments` | array\<string\>  | no       | Paths to files already written to disk to attach to this item. Each file is copied into the item's own storage, so it's safe even if the source is later moved or deleted. |

### Output

On success, no `attachments` given: `"Added item to user inbox with ID: {filename stem}"`

On success, with `attachments`: `"Added item to user inbox with ID: {filename stem} ({N} attachment(s) copied)"`.

A reply adds a line: `"In reply to {ref} in the thread \"{subject}\", titled \"{title}\"."`. If any attachment in the batch failed (e.g. a missing source path), the output continues with a `"Some attachments could not be copied (the item was still added):"` section naming each one.

On error (nothing is written):
- Missing `body`; missing or blank `title` without `in_reply_to` → `"title is required unless in_reply_to is set"`
- `in_reply_to` that is not a valid ref → `"in_reply_to '{raw}' is not a valid inbox ref: {reason}"`
- `in_reply_to` naming no mail message in any agent's mailbox → `"in_reply_to: no mail message {ref} was found. ..."`, plus the own-inboxes-only note when the hub's mailbox directory is not available
- Failed to write the item to disk

**Side effect:** Writes a new `.json` file to this agent's `inbox/user/` (creating the directory when missing), tagged with source `"agent"` and, for a reply, `in_reply_to` set to the given ref. When `attachments` is given, each file is validated (must exist and be readable — there is no size cap on a local file) and copied into `inbox/user/attachments/{item id}/` (traversal-style source names are reduced to their basename; same-name collisions within one call get a `_2`, `_3`, ... suffix rather than clobbering), and the item's `attachments` field records the copies. A file that fails to copy is skipped, not fatal to the item — the item is saved with whichever attachments did succeed, and the tool result names what failed. Once the item is saved, its ID is published on the agent's bus for the hub's watcher; an item that fails to save publishes nothing. The user reads, archives and answers these items in the web UI's mail view; agents list every agent's items with `user_inbox_list` and read one with `inbox_read`, and neither changes them.

---

## `user_inbox_list`

**Source:** `inbox/user.rs` · `UserInboxListTool`

**Description sent to LLM:**
> List the items every agent has added to the user's inbox, newest first: each item's ref, title, agent, time, read and archived state, and the message it answers. Read-only. Check it before adding an item so you don't repeat what an agent already sent; find an older item by its words with query, and read one with inbox_read and its ref. Lists 50 items at a time (limit, at most 200); when more match, the result ends with the before cursor that lists the next page.

### Input

| Parameter          | Type    | Required | Description |
|--------------------|---------|----------|-------------|
| `agent`            | string  | no       | Only this agent's items (its folder name, the first part of a ref). |
| `include_archived` | boolean | no       | Include items the user archived (default false). |
| `query`            | string  | no       | Only items whose title, body or attachment filenames contain this text, ignoring case. Ignored when blank. |
| `limit`            | integer | no       | How many items one call lists (default 50, at most 200; a larger value counts as 200). |
| `before`           | string  | no       | The cursor a previous call ended with. Lists the items after it, which are older. Leave out to start from the newest. |

### Output

On success:
```
{N} user inbox item(s), newest first:
  [{read|unread}[, archived]] {ref} — {title} ({agent}, {timestamp})[, in reply to {ref}]
```
Items with the same time are ordered by ref. With a `query`, `match` follows `item(s)`; with `before`, `after the cursor` follows that. `N` counts every matching item from the start of the page on, whatever the `limit`. When more items follow the page, the listing ends with `Showing {n} of {N}. For the next page, call again with before="{cursor}" and the same query, agent and include_archived.` The cursor is `{unix ms}:{ref}`, the same form the hub's mail thread list uses. With nothing left to list: `"No user inbox items found."`; with a `query` it reads `No user inbox items match "{query}".`, and with `before` it ends `after the cursor.` Times are each agent's stored local times.

Notes follow the listing after a blank line: one per agent whose inbox could not be read (its items are missing), and, without the hub's mailbox directory, that only this agent's own inboxes could be read.

On error (`is_error = true`): `"there is no agent named '{agent}'"` for an unknown `agent` filter. A `limit` that is not a whole number of at least 1, or a `before` that is not a cursor a listing returned, is refused as invalid arguments (`"limit must be at least 1"`, `"the before cursor isn't one this list returned. ..."`).

**Side effect:** None. Read and archived state is the user's; the tool never changes it.

---

## `send_message`

**Source:** `send_message.rs` · `SendMessageTool`

**Description sent to LLM:**
> Send a message and/or file attachment to an endpoint. When sharing a file with the user, always use the file_path parameter — the file will be delivered natively (inline image, audio player, or download link) rather than as a text path. Use list_endpoints to see available targets. On a chat endpoint (discord, telegram, teams) the message goes to the owner's direct message unless you pass a conversation from list_conversations, e.g. to post into a specific channel or group chat.
>
> From a session's registry, the description carries one more sentence: "Running in a session: the owner's DM on every chat interface and the web UI are refused — message main instead so it can decide what to tell the owner. Posting to any other conversation or endpoint still works."

### Input

| Parameter   | Type   | Required        | Description                                                                    |
|-------------|--------|-----------------|--------------------------------------------------------------------------------|
| `endpoint`  | string | yes             | Target endpoint name (any interactive or notification endpoint)               |
| `message`   | string | no†             | Message body or caption text                                                   |
| `file_path` | string | no†             | Absolute path to a file to send. Images render inline, audio gets a player, other files appear as downloads. |
| `title`     | string | no              | Optional title for notifications (defaults to first 60 chars of message)      |
| `conversation` | string | no           | Conversation ID on a chat endpoint, from `list_conversations`. Omit to message the owner directly. |

† At least one of `message` or `file_path` must be provided.

### Output

On success:
- Text only: `"Message published to endpoint '{name}'"`
- File only: `"File '{filename}' published to endpoint '{name}'"`
- Text + file: `"Message and file '{filename}' published to endpoint '{name}'"`

With `conversation`, `{name}` reads `{endpoint} ({conversation label})`, e.g. `teams (#builds (Eng Team))`.

On error:
- Neither message nor file → `"at least one of 'message' or 'file_path' is required"`
- From a session, target reaches the owner directly (the web UI endpoint, or the owner's DM on a chat interface — named explicitly or via the no-conversation default, including the default on a chat interface whose owner hasn't been claimed yet) → `"sessions cannot message the owner directly; message main instead so it can decide what to tell the owner"`
- Unknown endpoint → `"unknown endpoint '{name}'; available: {list}"`
- Endpoint does not accept messages (e.g. inbox) → `"endpoint '{name}' does not accept messages; available: {list}"`
- File with notify endpoint → `"endpoint '{name}' does not support file attachments"`
- File not found → `"file not found: {path}"`
- File exceeds size limit → `"file '{name}' is {N}MB, exceeds {limit}MB limit for {endpoint}"`
- `conversation` on an endpoint with no running chat interface → `"'{name}' has no conversations to choose from; only running chat interfaces (discord, telegram, teams) do — omit 'conversation' to send there"`
- `conversation` not among the endpoint's conversations → `"no conversation '{id}' on '{name}'; use list_conversations to see the ones available"`
- The interface cannot list its conversations → `"couldn't list conversations on '{name}': {reason}"`
- Bus publish failure → execution error with details

**Side effects:**
- Notify endpoints: publishes `NotificationEvent` to the endpoint's topic
- Interactive endpoints: publishes `ResponseEvent` to the endpoint's topic (with optional `FileAttachment` and the validated `conversation` target). If delivery to a named conversation fails later, the owner gets an error message on that interface.
- **Cannot send to inbox** — the agent has no write path to inbox
- **File attachments require interactive endpoints** — the size cap is per platform, matching that platform's own upload limit: 50MB on Telegram, 20MB on Discord. Every other endpoint (the web UI, Teams, A2A) has no size cap here.

---

## `list_endpoints`

**Source:** `list_endpoints.rs` · `ListEndpointsTool`

**Description sent to LLM:**
> List available communication endpoints. Shows interactive endpoints (for switch_endpoint and send_message) and notification endpoints (for send_message only).

### Input

No parameters required (empty object accepted).

### Output

On success with endpoints:
```
Interactive endpoints (for switch_endpoint / send_message):
  ws — WebSocket
  discord — Discord

Notification endpoints (for send_message):
  my-ntfy — Ntfy (my-ntfy)
```

When no endpoints configured: `"No endpoints configured."`

Excludes inbox, webhook, and other input-only or system endpoints.

---

## `list_conversations`

**Source:** `list_conversations.rs` · `ListConversationsTool`

**Description sent to LLM:**
> List the direct messages, group chats, and channels you can post into on each chat interface (discord, telegram, teams). Pass an ID from here as send_message's 'conversation' to post there. Chats appear once the bot has been added to them or has heard from them; Discord server channels are listed directly.

### Input

| Parameter  | Type   | Required | Description                                                  |
|------------|--------|----------|--------------------------------------------------------------|
| `endpoint` | string | no       | Only list conversations on this chat endpoint (e.g. `"teams"`) |

### Output

One section per running chat interface, sorted by endpoint then label:
```
discord:
  1234567890 — #builds (Eng Team) (channel)
  9876543210 — direct message with bear (direct message)

teams:
  19:abc@thread.tacv2 — #general (Eng Team) (channel)
```

- An interface that knows no conversations yet shows `  (none yet)`.
- An interface that fails to list shows `  couldn't list conversations: {reason}` (the other sections still appear).
- No chat interface running → `"No chat interfaces are running (discord, telegram, and teams list conversations)."`
- `endpoint` that is not a running chat interface → error `"'{name}' is not a running chat interface; running: {list}"`

**Side effects:** none. Discord lists server channels through its API on every call; Teams and Telegram read their saved state.

---

## `switch_endpoint`

**Source:** `switch_endpoint.rs` · `SwitchEndpointTool`

**Description sent to LLM:**
> Send your background output (sub-agent results, scheduled work, and other turns the user didn't start) to a different interactive endpoint. The current reply is unaffected, and the user's next message switches output back to wherever they wrote from. Use list_endpoints to see available interactive endpoints.

### Input

| Parameter  | Type   | Required | Description                                                       |
|------------|--------|----------|-------------------------------------------------------------------|
| `endpoint` | string | yes      | Endpoint identifier (e.g. `"discord"`, `"telegram"`, `"ws"`)    |

### Output

On success: `"Switched output to '{display_name}'. Subsequent responses will be sent there."`

On error:
- Unknown endpoint → `"unknown endpoint '{name}'; available interactive endpoints: {list}"`
- Non-interactive endpoint → `"endpoint '{name}' is not interactive; available: {list}"`

**Side effects:** Sets the output topic override via a `watch` channel. The gateway reads this before each turn and routes agent responses to the overridden endpoint. The switch takes effect on the **next turn**, not mid-turn — the confirmation response goes to the current endpoint.

**Not available to sessions:** the one tool registered only on the main agent's registry — it redirects main's background-turn output, which is meaningless for a session.

---

## `stop_agent`

**Source:** `background.rs` · `StopAgentTool`

**Description sent to LLM:**
> Stop a live session by address, or cancel your open task with a remote agent (address "a2a:<name>"). Stopping a session cancels any in-flight turn and moves it to completing; its transcript is kept, not discarded. The main agent cannot be stopped this way. Use list_agents to find live addresses and remote agents.

### Input

| Parameter | Type   | Required | Description                                  |
|-----------|--------|----------|----------------------------------------------|
| `address` | string | yes      | The address of the session to stop, or `"a2a:<name>"` to cancel the caller's open task with that remote agent |

### Output

On success (session): `"Stopping session {address}."`

On success (remote agent): `"Canceling task {task_id} with remote agent a2a:{name}."`

On error (`address` is `"main"`): `InvalidArguments` — the main agent cannot be stopped this way.

On error (address not live): `"No live session with address {address}."` (returned as `is_error = true`)

On error (unknown remote agent, `is_error = true`): `"no remote agent named 'a2a:{name}'. Check config/a2a.json or list_agents."`

On error (no open task with that remote agent, `is_error = true`): `"no open task with remote agent a2a:{name}."`

On error (the remote agent can't be reached to cancel, `is_error = true`): the hub's plain-language reachability error.

**Side effect (session):** Cancels the session's stop token. A running turn ends at its next checkpoint (model-call boundary or tool-loop iteration); an idle session skips straight to completing. Either way the run's transcript so far is kept and merged like any other completed run.

**Side effect (remote agent):** Calls `CancelTask` on the caller's open task with that agent via the `A2aClientHub`/`RemoteTaskTracker` (`residuum_a2a::client`). The task's outcome (typically `canceled`) is delivered back to the caller the same way any other outbound-task update is — see `message_agent` below and `docs/systems-usage/a2a.md`.

---

## `list_agents`

**Source:** `background.rs` · `ListAgentsTool`

**Description sent to LLM:**
> List the main agent, live (running or idle) sessions, teammates ("agent:<name>", with state and role; you are marked), and remote agents ("a2a:<name>", with online status, description, skills, and your open tasks with them). Sessions show address, category, source, state, depth, spawner, elapsed time, tool calls, and purpose. Completed sessions are not listed but their addresses stay valid.

### Input

No parameters required (empty object accepted).

### Output

```
main — always live
{N} live session(s):
  [{address}] {source_label} — category: {scheduled|external|spawned} — state: {forking|running|idle|completing} — depth: {N} — spawner: {address|-} — running {elapsed}s — purpose: {prompt/task preview, up to 120 chars}

{N} teammate(s):
  [agent:{name}]{ (you)} {starting|running|stopped|failed} — {role line|no role line yet}

{N} remote agent(s):
  [a2a:{name}]{ (your instance)} {resolving its agent card|online — {description}|error — {reachability message}} — skills: {name} ({id}), ...
    task {task_id} — {state} — {last_status_text|(no status yet)}
```

The teammate section lists every agent in the hub, sorted by name, from the hub's agent directory; the count `{N}` excludes the caller's own `(you)` entry. The role line is the `description` of the teammate's wiki role page (`team/wiki/agents/<name>.md`). `main` is always listed first, even when no sessions are live. `spawner` is `-` for `scheduled` and `external` sessions — only `spawned` sessions have one. Remote agents come from `config/a2a.json` and from relay-sibling discovery via the `A2aClientHub`; a sibling (one of the user's own other instances) carries the ` (your instance)` marker, a `config/a2a.json` entry doesn't. A remote agent's card description is cut to its first 200 characters, followed by `… [{N} more characters cut]` when it is longer. Its skills list names at most 10; the rest follow as `… {N} more not listed`. The skills line is omitted when the card hasn't resolved yet or declares none. Task lines list only the caller's own open (non-terminal) tasks with that agent, from the `RemoteTaskTracker`. See `docs/systems-usage/a2a.md`.

---

## `subagent_spawn`

**Source:** `background.rs` · `SubagentSpawnTool`

**Description sent to LLM:**
> Fork a session to handle a task in the background. Optionally name a skill to give the session a role — its instructions become the session's brief. Runs asynchronously; each turn's result is relayed back to you tagged with the session's address. Returns the session's address immediately — use it with list_agents or stop_agent. A session's result is its own self-report, not verified fact — for verifiable work, ask it to return concrete handles (file paths, IDs, URLs) and verify them yourself before relying on the result.

### Input

| Parameter        | Type            | Required | Description                                                          |
|------------------|-----------------|----------|-----------------------------------------------------------------------|
| `task`           | string          | yes      | The prompt/instructions for the session                              |
| `skill`          | string          | no       | Name of a skill to activate as the session's role. Omit to run on the task prompt alone. Must match a known skill or the call fails. `"main"` is rejected. |
| `model`          | string          | no       | A tier (`"small"`, `"medium"`, `"large"`) or an explicit `provider/model` id, the format `providers.toml` uses. An explicit model runs with no failover. Defaults to `"medium"`. |

### Session Roles

A spawned session is a `spawned`-category fork of the main agent, running off the main thread with its own identity, memory snapshot, and tool registry — see `docs/systems-usage/background-tasks.md` for the full fork contents. Naming a `skill` activates that skill on the session's own skill state, so its body arrives as the session's role instructions through the normal active-skill path. Roles are ordinary skills in `skills/<name>/SKILL.md` — there is no separate preset format, and the same file can be activated in-turn by the main agent.

**Unknown skill names** return a `ToolResult::error` listing available skills — the call does not proceed. The check runs against the in-memory skill index, so it costs no disk I/O.

### Output

On success: `"Session {address} spawned with skill '{name}'."`, or `"Session {address} spawned."` when no skill was named. `{address}` is generated synchronously (e.g. `spawned-researcher-3f9a`) and returned before the session actually starts running.

The session runs in the background via the session runtime. Every turn's outcome — completed, failed, cancelled, or panicked — is relayed to its **direct spawner** — the agent that called `subagent_spawn` — tagged with its address; for a nested spawn (a session spawning a session), that's the spawning session, not necessarily main.

### Nesting and the depth cap

`subagent_spawn` is registered both for the main agent and for every session, so sessions can spawn sessions. The tool instance carries the caller's own address and depth (main is `MAIN_ADDRESS`/`MAIN_DEPTH`; a session's own registry carries its own address/depth): a new spawn is refused once `depth + 1` would exceed the configured `subagent_depth_cap` (default 3, `[background]` config); the refusal names that setting. The spawned session's `spawner` field records the calling agent's address, and its `depth` is the caller's depth plus one.

### Errors

- Missing or empty `task` → `InvalidArguments`
- `skill` is `"main"` (reserved, case-insensitive) → `InvalidArguments`
- `model` that is neither a tier nor a `provider/model` id, or names a provider that is neither a `[providers]` entry nor a provider type → `InvalidArguments` naming the value; nothing is spawned
- Unknown `skill` (not in the skill index) → `is_error = true` with the available skill list
- Spawning past the depth cap → `is_error = true`, e.g. `"cannot spawn: nesting depth cap (3) reached at depth 3 — handle this task directly instead of spawning further, or have a shallower agent spawn it. Raise the \`subagent_depth_cap\` setting under \`[background]\` in config.toml to allow deeper nesting"`
- Bus publish failure → `Execution` error

**Side effects:** Publishes a `SpawnRequestEvent` (carrying the pre-generated address, the caller's address as `spawner`, the computed `depth`, and a `hop_count` one more than the calling turn's current hop count) to the bus. The spawn listener picks it up, builds the session's fork resources, and hands it to the session runtime (visible via `list_agents`, cancellable via `stop_agent`). Every turn's outcome is relayed directly to the spawner via `AgentMessenger` (see `message_agent` below), not through the bus notification router.

---

## `message_agent`

**Source:** `message_agent.rs` · `MessageAgentTool`

**Description sent to LLM:**
> Send a text message to another agent at the address in `to`. Fire-and-forget: a running recipient sees the message at its next tool-call boundary, an idle one starts a turn, a completed session resumes at the same address. Replies arrive later as separate messages addressed to you; a remote agent replies from "a2a:<name>". A stopped or failed teammate returns an error and nothing is queued. Use list_agents for addresses.

### Input

| Parameter | Type   | Required | Description                                                  |
|-----------|--------|----------|----------------------------------------------------------------|
| `to`      | string | yes      | Address to message: `"main"`, a session address (yours; see `list_agents`), `"agent:<name>"` for a teammate's main, `"agent:<name>/<session-address>"` for one of its sessions (copy the exact address from its message), or `"a2a:<name>"` for a remote agent. |
| `message` | string | yes      | The message body.                                             |
| `skill`   | string | no       | Only meaningful when `to` is a remote agent: the id of one of its advertised skills, sent as `message.metadata.skill`. |

### Output

- Delivered to main: `"Message delivered to main."`
- Delivered to a live session: `"Message delivered to {address}."`
- The target session is completing: `"Session {address} is completing; your message will be delivered once it finishes, resuming it as a new run."` (`is_error = false`) — the call returns immediately; delivery itself happens on a detached task once the run clears (see Side effects).
- Delivered to a completed session: `"Session {address} had completed; message delivered by resuming it as a new run."` (`is_error = false` — the resume itself is not a failure)
- Sent to a remote agent: `"Sent to remote agent a2a:{name} (task {task_id}). Its reply will arrive as an agent message."` (`is_error = false`) — the call returns as soon as the remote agent accepts the task; it does not wait for the task to progress.
- Unknown address (`is_error = true`): `"no such agent '{to}'. Use list_agents to see live sessions; a completed session's address only works again once it has run at least once."`
- Unknown remote agent (`is_error = true`): `"no remote agent named 'a2a:{name}'. Check config/a2a.json or list_agents for known remote agents."`
- Remote agent not currently reachable (`is_error = true`): the hub's plain-language reachability error (e.g. its card hasn't resolved, or the last attempt failed).
- Remote agent rejected the request (`is_error = true`): `"remote agent a2a:{name} couldn't complete the request: {error}"`
- Delivered to a teammate: `"Message delivered to agent:{name}."` or `"...agent:{name}/{session}."`; a completed or completing teammate session gives the resumed/completing wording above with the `agent:` address.
- Teammate not running (`is_error = true`): `"teammate '{name}' is {stopped|failed}; nothing was queued. Tell the user if this message matters; they can start it from Home in the web UI."`, or `"teammate '{name}' is starting; nothing was queued. Try again shortly."`
- Unknown teammate (`is_error = true`): `"no teammate named '{name}'. Your teammates are: {a, b}. Use list_agents for their state."` (or `"... You have no teammates."`)
- Teammate has no such session (`is_error = true`): `"teammate '{name}' has no session '{session}'. Use the exact address from a message it sent you."`
- Malformed teammate address (`is_error = true`): a message naming the problem and the two valid forms (`agent:<name>`, `agent:<name>/<session-address>`).
- Addressing your own name as a teammate (`is_error = true`): `"'agent:{you}' is you. Use \"main\" or a session address to reach your own agent."`
- Messaging yourself (`is_error = true`): `"cannot message yourself"`
- An `artifact` session messaging `main` or a teammate's main (`is_error = true`): `"artifact sessions can't reach the main conversation: your responses are shown to the artifact that started you. To bring something to the user's attention, file an inbox item with user_inbox_add instead."` Nothing is delivered. Every other target works as usual for an artifact session.
- Target's interrupt channel is saturated (`is_error = true`, vanishingly unlikely): `"agent {address} is busy, try again shortly"` — never falls back to a resume, which would double-register the address.
- Hop count at or above the configured hard limit (`is_error = true`): a message explaining the loop limit was reached and delivery was refused. The message never reaches `to`; logged at `warn` with both addresses and the hop count, and a best-effort note is recorded in the transcript of whichever side is a live, addressable session.
- A publish (to main, or as a resume spawn request) failed at the bus (`is_error = true`): a message naming what failed. The tool never reports success when delivery didn't actually happen.

### Errors

- Missing or empty `to`/`message` → `InvalidArguments`

### Teammates (`to: "agent:<name>"` or `"agent:<name>/<session-address>"`)

Routed through the hub's `TeamRouter` (`residuum_background::team`), reached from the tool through the agent's `AgentMessenger::team()` link. The router checks the target against the agent host (existence and state), takes the target's registered messenger, and calls its `send` with the sender's fully qualified address (`agent:<you>` for main, `agent:<you>/<session>` for a session) and category `"teammate"`, so delivery to main, a live session, or a completed session is the messenger's ordinary delivery. The receiver sees a header (`[Message from teammate agent:… , not the user. … to reply, call message_agent with to="agent:…".]`) and its history entry carries the structured `agent_sender`. The hop count passes through unchanged; the target's messenger applies the hub-level soft note and hard refusal, and on a refusal the sender's messenger notes it in the sender's transcript when the sender is a live session. Nothing queues for a teammate that isn't running.

### Remote agents (`to: "a2a:<name>"`)

Routed through `residuum_a2a::client`'s `A2aClientHub` (resolves the agent's card and builds a protocol client) and `RemoteTaskTracker` (persists the outbound task and starts watching it). If the caller has an open task with that agent waiting on a reply (`INPUT_REQUIRED`/`AUTH_REQUIRED`), the message is sent as a follow-up on that task; otherwise a new task starts in the persisted (caller, agent) conversation context, if one exists. The send uses `configuration.return_immediately = true`, so the tool returns as soon as the remote agent accepts the task. The task's later outcome — it asks a question, needs auth, completes, fails, or is canceled — is delivered back to the caller via `AgentMessenger::send`, from address `a2a:{name}`, category `"remote"`. See `docs/systems-usage/a2a.md` for the delivery format and artifact handling.

**Hop counts:** every delivered message carries a hop count — one more than the highest hop count among the inputs driving the sender's current turn (its kickoff input, plus any agent messages drained mid-turn). A message that arrives mid-turn but isn't consumed before the turn ends carries its hop count forward into whichever turn picks it up next rather than losing it, so a loop can't reset the count to zero just by arriving at the wrong moment. At or above `hop_soft_limit` (`[background]`, default 8) the delivered content carries an added note asking the receiver to reply only if a reply is actually needed. At or above `hop_hard_limit` (default 32) delivery is refused outright, and the error names the `hop_hard_limit` setting (see Output above).

**Side effects:** Routes through the shared `AgentMessenger` (`residuum_background::messaging`):
- **main** — publishes a `MessageEvent` on the `UserMessage` bus topic, formatted with the sender's address and category, reusing the main event loop's existing interrupt-if-running/new-turn-if-idle handling. The hop count is recorded under the published event's id, since `MessageEvent` itself carries no hop-count field.
- **running/idle session** — delivers an `Interrupt::AgentMessage` through the session's own interrupt channel (registered in the `SessionRegistry` at fork time). A running turn drains it at its next tool-call boundary; an idle session wakes and runs another turn in the same run, with the message as that turn's input.
- **completing session** — the run no longer accepts messages into itself. `AgentMessenger` hands the wait to a detached task (`wait_until_clear()` on a `tokio::sync::Notify`, not polling) and returns immediately; once the run actually leaves the registry (its resume point is always recorded before that happens), the task re-checks the address before acting: if another message already resumed it in the meantime, this one delivers straight into that live run; otherwise it resumes the session, same as a completed session below. That re-check is what lets two messages queued to one completing session both land, as exactly one new run, instead of the second racing a duplicate spawn and losing. A message still queued in a run's own interrupt channel when its teardown drains it (e.g. one delivered just as `stop_agent` lands) is handled the same way, combined into the resumed run's opening prompt if more than one arrived.
- **completed session** — publishes a fresh `SpawnRequestEvent` at the same address, carrying the previous run's model, the delivered message's own hop count as the new run's starting hop count, and a pointer to its episode id (or run id, retrievable with `memory_get`) in the new run's context. Goes through the ordinary spawn-listener path, exactly like any other session fork. `SessionRegistry::register` is a compare-and-swap: if a spawn/resume for this address raced another one that already registered it live, the loser delivers its own input into the winning run as a message instead of clobbering it. The listener applies the same fallback for a spawn/resume request that arrives for an address it can see is already running/idle/forking — the normal outcome of two messages resuming the same completing session, not an error case.

**Available to sessions:** registered in both the main agent's registry and every session's (`SessionTools`), each instance identifying itself with its own address and category (`"main"` for the main agent), and holding a clone of that agent's current-turn `HopCounter`.

---

## `agent_create`

**Source:** `agent_lifecycle.rs` · `AgentCreateTool`

**Description sent to LLM:**
> Create a new teammate: a long-lived agent with its own workspace, memory, and conversation. Use it when the work needs a durable specialist (a researcher, an inbox triager) that keeps its own notes and improves over time. For a one-off task whose result you need now, use subagent_spawn instead.
>
> It inherits your model settings and A2A visibility. Write a `description`: it is delivered as the teammate's first message and becomes its SOUL.md notes and team role page. State its purpose, how it should work, and what to hand it. Message the teammate afterwards at agent:<name>.
>
> Names are up to 32 characters: letters from any language, numbers, spaces, hyphens, and apostrophes. They can't start or end with a hyphen or an apostrophe, and two names that differ only by case are the same agent.

### Input

| Parameter     | Type   | Required | Description |
|---------------|--------|----------|-------------|
| `name`        | string | yes      | The new agent's name, for example `Research Desk`. |
| `description` | string | no       | What the agent is for and how it should work. Becomes its own SOUL.md notes and role page. |

### Output

- Created and started: `"Created agent '{name}' (running). Reach it with message_agent at agent:{name}."`
- Created but it failed to start: `"Created agent '{name}', but it failed to start: {reason}"` followed by a line saying it exists on disk, received no first message, and can be fixed and started from Home in the user's web UI (`is_error = false`: the agent exists, so a retry would hit "already exists").
- Invalid name, name taken, or any other refusal (`is_error = true`): `"can't create the agent: ..."` with the reason. A taken name suggests messaging the existing agent.
- The hub is shutting down (`is_error = true`): says agents can't be created right now.

### Errors

- Missing `name` → `InvalidArguments`

### Side effects

Calls `TeamDirectory::create` as `Actor::Agent(<caller>)` with `models_from` set to the caller and the caller's A2A visibility. The hub copies the caller's `providers.toml`, starts the agent, delivers the description as its first message when one was given, publishes `agent_created` naming the caller (a toast for the user), and files an item in the caller's user inbox. The creation runs on its own task, so cancelling the calling turn does not stop it half-way. See `docs/systems-usage/agent-lifecycle.md`.

**Available to sessions:** registered in both the main agent's registry and every session's (`SessionTools`); a session acts as the agent it belongs to.

---

## `agent_delete`

**Source:** `agent_lifecycle.rs` · `AgentDeleteTool`

**Description sent to LLM:**
> Stop a teammate and remove its directory, role page, and roster entry. Its files are checkpointed first; the result gives the checkpoint id. The user can restore the teammate from Recently deleted on the web UI's Home or with `residuum agent restore <name>`; you have no tool to restore one.
>
> You can delete yourself. That stops your turn the moment this call returns, so send your messages and save your files first, and call it last.

### Input

| Parameter | Type   | Required | Description |
|-----------|--------|----------|-------------|
| `name`    | string | yes      | The name of the agent to delete. |

### Output

- Deleted: `"Deleted agent '{name}'. Its files were checkpointed as {id}; the user can restore it from Recently deleted on the web UI's Home or with `residuum agent restore {name}`."` When no checkpoint could be recorded the second sentence says it can't be restored.
- Unknown agent or failure (`is_error = true`): `"can't delete the agent: ..."` with the reason.
- Deleting yourself: `"Deleting yourself now. You are stopped as soon as this call returns; ..."`. The checkpoint id is not available yet.
- The hub is shutting down (`is_error = true`): says agents can't be deleted right now.

### Errors

- Missing `name` → `InvalidArguments`

### Side effects

Calls `TeamDirectory::delete` as `Actor::Agent(<caller>)`: the agent is stopped, checkpointed, and removed, `agent_deleted` naming the caller is published (a toast), and an item is filed in the caller's user inbox. Deleting another agent runs on its own task, so cancelling the calling turn does not stop it half-way. Deleting yourself stops the turn running the call, so the delete runs on a detached task and the tool returns at once; if it fails, the hub publishes a warning notice naming the agent and the agent is left stopped.

**Available to sessions:** registered in both registries, as for `agent_create`.

---

## `web_fetch`

**Source:** `web_fetch.rs` · `WebFetchTool`

**Description sent to LLM:**
> Fetch a web page or other textual URL and extract its readable content. HTML is cleaned to its main article text; JSON, XML, plain text, and other textual bodies are returned as-is with their content type noted. Binary content (images, PDFs, archives, etc.) is refused. Output is paged: the header reports the total size, and a page beyond the first is fetched by passing the next `offset` it reports. Downloads stop at a size limit, which the header reports when a page is cut short.

### Input

| Parameter | Type    | Required | Description                                                                                                                                  |
|-----------|---------|----------|----------------------------------------------------------------------------------------------------------------------------------------------|
| `url`     | string  | yes      | The URL to fetch                                                                                                                             |
| `offset`  | integer | no       | Byte offset into the fetched content to start the page from (default: 0). To continue reading, pass the offset from a previous response's `call again with offset=N to continue` line. |

### Output

On success: a header (`total {n} bytes`, plus a `content-type: ...` note for anything other than HTML/plain text, plus a note that the page is larger than the download limit when it was cut short, plus `showing bytes X-Y; call again with offset=Y to continue` when more remains) followed by the page's content. A page holds at most 30000 bytes, which fits under the turn loop's 32,000-character limit for tool results (see [Large Tool Results](../../docs/systems-usage/turn-control.md#large-tool-results)), so a page is never cut a second time. HTML (a Content-Type naming `html`, or a body served with no Content-Type that opens with `<!doctype html` or `<html`) is extracted to readable text: the contents of `script`, `style`, `noscript` and `template` elements are dropped and HTML entities such as `&amp;` are decoded. Any other textual body (JSON, XML, YAML, CSV, plain text, etc.) is returned as-is, without entity decoding.

The download limit is 5 MiB (5,242,880 bytes). A page past that is cut short: only the first 5,242,880 bytes are fetched, and paging through `offset` covers those bytes.

On error (`is_error = true`):
- HTTP error status: `"HTTP {status} fetching {url}"`
- Binary content type: `"content type '{type}' is binary — web_fetch only handles textual content (HTML, JSON, XML, plain text, and similar)"`

On execution error:
- Network/connection failure: `"failed to fetch {url}: {details}"`
- Response body read failure: `"failed to read response body: {details}"`

**No side effects.** Read-only tool with a 30-second timeout and 5-redirect limit.

---

## `ollama_web_search`

**Source:** `ollama_web_search.rs` · `OllamaWebSearchTool`

**Conditional registration:** only registered when `web_search.standalone_backend.name == "ollama"` in config. Registered on both the main agent's registry and every session's (`SessionTools`), gated by the same check. Live on config reload: main's copy is added/removed in place by `tools::registration::reload_ollama_web_search_tool`, and a session forked after the reload picks up the new gating automatically since its registry is built by the session tool factory the reload rebuilds.

**Description sent to LLM:**
> Search the web using Ollama Cloud. Returns search results with titles, URLs, and snippets.

### Input

| Parameter     | Type    | Required | Description                                      |
|---------------|---------|----------|--------------------------------------------------|
| `query`       | string  | yes      | The search query                                 |
| `max_results` | integer | no       | Maximum number of results to return (default: 5, at most 10; a larger value counts as 10) |

### Output

On success with results:
```
Found {N} result(s):

1. {title}
   URL: {url}
   {snippet}
```

A snippet longer than 500 characters is cut to its first 500, followed by `… [snippet cut, {N} more characters; open the URL for the rest]`.

On success with no results: `"No search results found."`

On success with a response in a shape the tool does not recognise: `"Search response:"` followed by the response JSON. A response longer than 2,000 characters is cut to its first 2,000 under `"Search response (first 2000 of {total} characters):"` and ends with `… [{N} more characters not shown]`.

On non-2xx HTTP response: `"ollama web search API returned HTTP {status}: {body}"` (returned as `is_error = true`)

On execution error:
- API call failure: `"failed to call ollama web search API: {details}"`
- Response parse failure: `"failed to parse ollama web search response: {details}"`

**No side effects.** Read-only tool with a 30-second timeout.

---

## `file_bug_report`

**Source:** `file_bug_report.rs` · `FileBugReportTool`

**Description sent to LLM:**
> File a structured bug report when you observe broken behavior in residuum itself (a crash, a tool returning the wrong result, a model reply that violates a hard constraint, etc.). Use this for things that are clearly wrong, not for confusion or usability friction — use submit_feedback for those. Returns a public reference ID.

### Input

| Parameter        | Type   | Required | Description                                                       |
|------------------|--------|----------|-------------------------------------------------------------------|
| `what_happened`  | string | yes      | What actually happened (the broken behavior)                      |
| `what_expected`  | string | yes      | What should have happened instead                                 |
| `what_doing`     | string | yes      | What you (or the user) were doing when it happened                |
| `severity`       | string | yes      | One of: `broken`, `wrong`, `annoying`                             |

### Output

On success: `"bug report submitted: RR-XXXXXXXXXX"`.

On submission failure (network issue, upstream rejection, rate limit): `is_error = true` with the upstream error message; for 429 responses the `Retry-After` header is included.

**Side effects:** Submits a sanitized OTLP trace dump and the runtime client context (version, OS, model, and an allowlist of configuration toggles, counts, and enums: never keys, paths, URLs, or names) to the developer ingest service via `agent-residuum.com/api/v1/bug-report`. Span content is forcibly sanitized regardless of the runtime `sanitize_content` toggle.

**Available to sessions:** registered in both the main agent's registry and every session's (`SessionTools`), against the same shared `TracingService` and a runtime client context snapshot taken at fork time.

---

## `submit_feedback`

**Source:** `submit_feedback.rs` · `SubmitFeedbackTool`

**Description sent to LLM:**
> Submit short, free-form feedback to the developer. Use this when you notice confusion, usability friction, surprising behavior, or patterns in your own actions that seem worth surfacing — anything that isn't unambiguously broken (use file_bug_report for that). You are encouraged to use this proactively. Returns a public reference ID.

### Input

| Parameter  | Type   | Required | Description                                                |
|------------|--------|----------|------------------------------------------------------------|
| `message`  | string | yes      | The feedback message                                       |
| `category` | string | no       | Optional free-form category tag (e.g. `ui`, `docs`, `tools`) |

### Output

On success: `"feedback submitted: RR-XXXXXXXXXX"`.

On submission failure: `is_error = true` with the upstream error message; for 429 responses the `Retry-After` header is included.

**Side effects:** Submits the message + version-only client context to `agent-residuum.com/api/v1/feedback`. No trace dump is attached.

**Available to sessions:** registered in both the main agent's registry and every session's (`SessionTools`), against the same shared `TracingService`.

---

## `a2a_task_update`

**Source:** `a2a_task_update.rs` · `A2aTaskUpdateTool`

**Description sent to LLM:**
> Report this A2A task's outcome to the caller that delegated it. Call this when the delegated task is done, when you need more input from the caller before you can continue, or when the task cannot be completed. Your final answer for the caller goes in `message` — the caller only ever sees what you put there, not the rest of your turn output.

### Input

| Parameter   | Type          | Required | Description                                                                                                   |
|-------------|---------------|----------|-----------------------------------------------------------------------------------------------------------------|
| `state`     | string (enum) | yes      | `"completed"` when the work is done, `"input_required"` when you need more information before continuing, `"failed"` when the task cannot be completed. |
| `message`   | string        | yes      | The message the caller sees: your final answer for `"completed"`, the question for `"input_required"`, or an explanation for `"failed"`. |
| `artifacts` | array<string> | no       | Workspace-relative paths of files to attach as artifacts. A path starting with "team/" is in the shared team folder. |

### Output

On success: `"Task marked {completed|marked as needing more input|marked failed}; the caller has been notified."`

On error: an unknown `state`, an empty `message`, or an artifact path that's empty, escapes the workspace, doesn't exist, or exceeds 20 MB — reported as `is_error = true` naming the specific artifact and reason.

**Side effect:** Publishes an `A2aTaskSignalEvent` on the bus, which the session's A2A task executor is waiting on to end the task's execution stream with the matching status. Each requested artifact is read into an A2A part first (UTF-8 text becomes a text part; anything else becomes a raw part with a detected media type) — a read failure fails the whole call before anything is published, so a caller never sees a partial update.

**Available to sessions:** registered only in a session whose tool scope's `conversation_target` names the `a2a` endpoint — never in the main agent's registry, and never in a session started any other way. See `docs/systems-usage/a2a.md`.

---

## `workspace_history`

**Source:** `workspace_checkpoints.rs` · `WorkspaceHistoryTool`

**Description sent to LLM:**
> List checkpoints (recovery snapshots of workspace or team files, taken automatically at turn boundaries and before destructive actions), optionally filtered to those that changed a given path, or show what a specific checkpoint changed.

### Input

| Parameter       | Type   | Required | Description                                                                 |
|-----------------|--------|----------|-------------------------------------------------------------------------------|
| `repo`          | string (enum) | no | `"workspace"` (default, your own files) or `"team"` (the shared team/ directory). Paths are relative to that root. |
| `action`        | string (enum) | yes | `"list"` to list checkpoints, `"show"` to see what one checkpoint changed. |
| `path`          | string | no (list only) | Restrict to checkpoints that changed this workspace-relative file or directory. |
| `limit`         | integer | no | list: checkpoints to return (default 50, at most 200). show: changed paths to list (default 50, at most 200). A larger value counts as 200. |
| `checkpoint_id` | string | no (show only) | The checkpoint id to describe, from a previous `list` call. |

Config repositories (root `config.toml`/`providers.toml` and the encrypted key stores) are never reachable from this tool.

### Output

`list`: `"{N} checkpoint(s):"` followed by one line per checkpoint (`short id [trigger] address — summary (N path(s) changed)`), or `"No checkpoints yet."`.

`show`: a header line naming the checkpoint's trigger, address, and summary, followed by one line per changed path (`Added|Modified|Deleted <path>`), up to `limit` of them, or `"(no changes)"`. When more paths changed than are listed, the last line is `"… {N} more path(s) not shown; call show again with a larger limit (at most 200) to list them"`, or `"… {N} more path(s) not shown; show lists at most 200 paths per call"` once `limit` is already 200.

On error (returned as `is_error = true`): `action` is missing or unrecognized, `checkpoint_id` is missing for `show`, `path` contains `..` or is absolute, or the checkpoint id doesn't resolve.

---

## `workspace_restore`

**Source:** `workspace_checkpoints.rs` · `WorkspaceRestoreTool`

**Description sent to LLM:**
> Restore a workspace or team file or directory to its content at a checkpoint (from workspace_history), or undo a checkpoint's own changes -- reverting each path it changed back to its content just before it, skipping any path that was changed again since so a later edit is never clobbered. Both actions checkpoint the result first, so a restore or undo can itself be undone.

### Input

| Parameter       | Type   | Required | Description |
|-----------------|--------|----------|--------------|
| `repo` | string (enum) | no | `"workspace"` (default) or `"team"`: the checkpoint history to restore from. Paths are relative to that root. |
| `action`        | string (enum) | yes | `"restore_path"` to restore one file/directory, `"undo_turn"` to revert everything a checkpoint changed. |
| `checkpoint_id` | string | yes | The checkpoint id, from `workspace_history`. |
| `path`          | string | yes (restore_path only) | The workspace-relative file or directory to restore. |

`repo` selects the workspace or team checkpoint history, as for `workspace_history`; the config repository is not reachable from this tool.

### Output

`restore_path`: `"Restored {N} path(s) from checkpoint {short id}: {paths}"`.

`undo_turn`: `"Reverted {N} path(s) from checkpoint {short id}: {paths}."`, plus `" Skipped {N} path(s) changed again since: {paths}."` when any were skipped to avoid clobbering a later edit.

On error (returned as `is_error = true`): `action` or `checkpoint_id` is missing or unrecognized, `path` contains `..` or is absolute, the checkpoint id doesn't resolve, or (`restore_path` only) `path` isn't present at that checkpoint.

---

## `room_read`

**Source:** `rooms.rs` · `RoomReadTool`

**Description sent to LLM:**
> List meeting rooms you participate in (active or archived), or read a specific room's metadata, roster, recent transcript messages, and captured meeting minutes. Omit room_id to list your accessible rooms (a room that has notes names its minutes file); pass room_id to read that room's details and newest messages (up to limit, default 50, max 200), its captured meetings, and the latest minutes.

### Input

| Parameter | Type    | Required | Description |
|-----------|---------|----------|-------------|
| `room_id` | string  | no       | Optional room ID (e.g. `"room_..."`). Omit to list all active and archived rooms you participate in. |
| `limit`   | integer | no       | Maximum number of recent transcript messages to return when reading a room (default: 50, clamped to 1..=200). |

### Output

**List mode (`room_id` omitted, `null`, or blank):**
- When the agent participates in one or more rooms (active or archived, including rooms where it is only in `historical_participants`):
```
{N} room(s):
- "{name}" (id: {room_id}, status: {active|archived}, roster ({R}): {names}, messages: {last_seq}, updated: {RFC3339}[, topic: {topic}][, minutes: {minutes file}])
```
`minutes` is the workspace-relative path of the latest meeting minutes file, present once notes have been captured in the room.
- When the agent participates in no rooms: `"No meeting rooms found."`

**Read mode (`room_id` provided):**
Returns the room header (`Room`, `Status`, optional `Topic`, `Minutes path: {minutes file}` when the room has notes, `Roster` with display name and seat id, `Messages: {total} total (showing {shown})`), then `## Transcript (newest {shown} of {total})` with lines formatted as `[{seq}] {RFC3339} {author_name} ({owner|agent|system}): {content}` plus `  Attachments: {filenames}` when attachments exist, or `(no messages yet)` for an empty room.

When notes have been captured in the room (Capture Notes in the UI, or archiving it), two more sections follow:
- `## Captured Meetings ({n})`, one line per captured slice: `- {captured at, RFC3339} (seq {first}–{last}): {minutes file}`.
- `## Minutes`, the latest minutes markdown in full. Earlier slices are the files named in the list.

A room that never captured notes has neither section. The minutes file paths are relative to the shared team directory (for example `team/minutes/2026-11-28-ops-sync.md`).

On error:
- Non-string `room_id`, or negative / non-integer `limit` → `ToolError::InvalidArguments`
- Agent is neither on the active roster nor in `historical_participants`, room does not exist, or invalid `room_id` format → `is_error = true` with reason

**Availability:** registered on both the main agent's registry and every session's (`SessionTools`) when a hub `RoomAgentView` is supplied (`None` omits it in standalone registries).

**No side effects.** Read-only tool; never modifies room state, read cursors, or 1:1 chat history.
