// ── Settings TOML/JSON Parse & Diff ──────────────────────────────────
//
// Parsing raw config text into structured form state (for display), and
// diffing two structured snapshots into the JSON patch shape the server's
// `PATCH /api/config/patch`, `/api/providers/patch`, and `/api/mcp/patch`
// endpoints expect. The form never rebuilds a whole file from its own
// state — only the fields it diffs as changed are sent, so anything the
// form doesn't model (comments, unmodeled sections/keys, HTTP MCP server
// fields untouched by the edit) survives on the server.
//
// Patch value conventions (mirrored by `crates/config/src/patch.rs` and
// `crates/workspace/src/mcp_patch.rs`):
//   - a nested object recurses into (or creates) the matching TOML/JSON table
//   - `null` removes that key, or a whole named entry (provider/webhook/MCP
//     server) when the value is a whole entry rather than a single field
//   - `{"$inline": {...}}` sets a model-role key to a TOML inline table
//     (used for `temperature`/`thinking` overrides)
//   - anything else is a plain scalar or array value

import { parse as parseToml } from "smol-toml";
import type {
  McpServerEntry,
  ModelImageInput,
  SettingsProviderEntry,
  SettingsProviderModel,
  SettingsModelAssignments,
  ModelRoleKey,
  RoleOverrides,
} from "./types";

// ── Config form fields (config.toml) ─────────────────────────────────

export interface WebhookFormEntry {
  name: string;
  secret: string;
  routing: string;
  format: string;
  content_fields: string;
}

/** The five rates of a `[pricing]` entry, in the order the Settings form shows them. */
export const PRICE_RATES = [
  "input",
  "output",
  "cache_read",
  "cache_write",
  "cache_write_long",
] as const;

export type PriceRate = (typeof PRICE_RATES)[number];

/** One `[pricing."provider/model"]` override. The rates are text, as every form keeps numbers. */
export interface PriceFormEntry {
  name: string;
  input: string;
  output: string;
  cache_read: string;
  cache_write: string;
  cache_write_long: string;
}

export interface ConfigFields {
  timezone: string;
  timeout_secs: string;
  max_tokens: string;
  // gateway
  gateway_bind: string;
  gateway_port: string;
  // pulse
  pulse_enabled: boolean;
  // subconscious
  subconscious_enabled: boolean;
  subconscious_mid_turn: boolean;
  subconscious_every_n_iterations: string;
  subconscious_max_transcript_tokens: string;
  subconscious_learning: boolean;
  subconscious_learning_cooldown_minutes: string;
  // learning fallback
  learning_nudge_after_turns: string;
  // background
  bg_max_concurrent: string;
  bg_idle_timeout_scheduled_minutes: string;
  bg_idle_timeout_spawned_minutes: string;
  bg_idle_timeout_external_minutes: string;
  bg_idle_timeout_artifact_minutes: string;
  bg_episode_skip_token_floor: string;
  bg_subagent_depth_cap: string;
  bg_hop_soft_limit: string;
  bg_hop_hard_limit: string;
  // retry
  retry_max_retries: string;
  retry_initial_delay_ms: string;
  retry_max_delay_ms: string;
  retry_backoff_multiplier: string;
  // agent
  agent_modify_mcp: boolean;
  agent_modify_channels: boolean;
  agent_max_tool_iterations: string;
  agent_context_limit_tokens: string;
  agent_repeat_call_guard_enabled: boolean;
  agent_repeat_call_steer_after: string;
  agent_repeat_call_stop_after: string;
  // idle
  idle_timeout_minutes: string;
  idle_channel: string;
  // memory observation
  observer_threshold_tokens: string;
  reflector_threshold_tokens: string;
  observer_cooldown_secs: string;
  observer_force_threshold_tokens: string;
  observer_failure_alert_after: string;
  // memory search
  search_vector_weight: string;
  search_text_weight: string;
  search_min_score: string;
  search_candidate_multiplier: string;
  search_temporal_decay: boolean;
  search_temporal_decay_half_life_days: string;
  // model parameters
  temperature: string;
  thinking: string;
  // integrations
  discord_token: string;
  discord_respond_to_others: boolean;
  discord_context_messages: string;
  discord_deliver_intermediate: boolean;
  telegram_token: string;
  telegram_respond_to_others: boolean;
  telegram_context_messages: string;
  telegram_deliver_intermediate: boolean;
  teams_app_id: string;
  teams_tenant_id: string;
  teams_app_password: string;
  teams_respond_to_others: boolean;
  teams_context_messages: string;
  teams_deliver_intermediate: boolean;
  teams_port: string;
  a2a_enabled: boolean;
  a2a_port: string;
  a2a_public_url: string;
  a2a_visibility: string;
  webhooks: WebhookFormEntry[];
  // hub pricing, for estimated costs
  pricing: PriceFormEntry[];
  // cloud
  cloud_enabled: boolean;
  cloud_token: string;
  cloud_relay_url: string;
  // push
  push_contact: string;
  // decision model (hub)
  system_one_provider: string;
  system_one_model: string;
  system_one_url: string;
  system_one_api_key: string;
  system_one_keep_alive: string;
  // auto mode (agent)
  auto_mode_enabled: boolean;
  auto_mode_deny: string[];
  auto_mode_allow: string[];
  auto_mode_threshold: string;
  // tracing
  tracing_log_level: string;
  tracing_auto_error_reporting: boolean;
  tracing_sanitize_content: boolean;
  // skills
  skills_dirs: string[];
  // tools
  tools_path: string[];
  // web search
  ws_backend: string;
  ws_brave_api_key: string;
  ws_tavily_api_key: string;
  ws_ollama_api_key: string;
  ws_ollama_base_url: string;
  ws_anthropic_max_uses: string;
  ws_anthropic_allowed_domains: string;
  ws_anthropic_blocked_domains: string;
  ws_openai_search_context_size: string;
  ws_gemini_exclude_domains: string;
}

export function defaultConfigFields(): ConfigFields {
  return {
    timezone: "",
    timeout_secs: "",
    max_tokens: "",
    gateway_bind: "",
    gateway_port: "",
    pulse_enabled: true,
    subconscious_enabled: false,
    subconscious_mid_turn: true,
    subconscious_every_n_iterations: "",
    subconscious_max_transcript_tokens: "",
    subconscious_learning: false,
    subconscious_learning_cooldown_minutes: "",
    learning_nudge_after_turns: "",
    bg_max_concurrent: "",
    bg_idle_timeout_scheduled_minutes: "",
    bg_idle_timeout_spawned_minutes: "",
    bg_idle_timeout_external_minutes: "",
    bg_idle_timeout_artifact_minutes: "",
    bg_episode_skip_token_floor: "",
    bg_subagent_depth_cap: "",
    bg_hop_soft_limit: "",
    bg_hop_hard_limit: "",
    retry_max_retries: "",
    retry_initial_delay_ms: "",
    retry_max_delay_ms: "",
    retry_backoff_multiplier: "",
    agent_modify_mcp: true,
    agent_modify_channels: true,
    agent_max_tool_iterations: "",
    agent_context_limit_tokens: "",
    agent_repeat_call_guard_enabled: true,
    agent_repeat_call_steer_after: "",
    agent_repeat_call_stop_after: "",
    idle_timeout_minutes: "",
    idle_channel: "",
    observer_threshold_tokens: "",
    reflector_threshold_tokens: "",
    observer_cooldown_secs: "",
    observer_force_threshold_tokens: "",
    observer_failure_alert_after: "",
    search_vector_weight: "",
    search_text_weight: "",
    search_min_score: "",
    search_candidate_multiplier: "",
    search_temporal_decay: false,
    search_temporal_decay_half_life_days: "",
    temperature: "",
    thinking: "",
    discord_token: "",
    discord_respond_to_others: false,
    discord_context_messages: "",
    discord_deliver_intermediate: false,
    telegram_token: "",
    telegram_respond_to_others: false,
    telegram_context_messages: "",
    telegram_deliver_intermediate: false,
    teams_app_id: "",
    teams_tenant_id: "",
    teams_app_password: "",
    teams_respond_to_others: false,
    teams_context_messages: "",
    teams_deliver_intermediate: false,
    teams_port: "",
    a2a_enabled: true,
    a2a_port: "",
    a2a_public_url: "",
    a2a_visibility: "",
    webhooks: [],
    pricing: [],
    cloud_enabled: true,
    cloud_token: "",
    cloud_relay_url: "",
    push_contact: "",
    system_one_provider: "",
    system_one_model: "",
    system_one_url: "",
    system_one_api_key: "",
    system_one_keep_alive: "",
    auto_mode_enabled: false,
    auto_mode_deny: [],
    auto_mode_allow: [],
    auto_mode_threshold: "",
    tracing_log_level: "",
    tracing_auto_error_reporting: false,
    tracing_sanitize_content: true,
    skills_dirs: [],
    tools_path: [],
    ws_backend: "",
    ws_brave_api_key: "",
    ws_tavily_api_key: "",
    ws_ollama_api_key: "",
    ws_ollama_base_url: "",
    ws_anthropic_max_uses: "",
    ws_anthropic_allowed_domains: "",
    ws_anthropic_blocked_domains: "",
    ws_openai_search_context_size: "",
    ws_gemini_exclude_domains: "",
  };
}

// Helper to safely read nested TOML values
function str(v: unknown): string {
  if (v == null) return "";
  if (typeof v === "object") {
    // eslint-disable-next-line no-console -- parser-layer failure has no user-visible channel; surfaces config drift
    console.warn("unexpected object in toml scalar field", v);
    return "";
  }
  return String(v as string | number | boolean);
}

function bool(v: unknown, fallback: boolean): boolean {
  return typeof v === "boolean" ? v : fallback;
}

function stringList(v: unknown): string[] {
  return Array.isArray(v) ? v.map((item) => str(item)) : [];
}

function isTable(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function parseTomlTable(raw: string): Record<string, unknown> {
  if (!raw.trim()) return {};
  try {
    return parseToml(raw) as Record<string, unknown>;
  } catch {
    return {};
  }
}

/**
 * Merge the hub's config document into the agent's, section by section. The
 * hub and the agent each own some keys of `[a2a]` and `[background]`; every
 * other key belongs to exactly one of the two files.
 */
function mergeConfigDocs(
  hub: Record<string, unknown>,
  agent: Record<string, unknown>,
): Record<string, unknown> {
  const merged: Record<string, unknown> = { ...hub, ...agent };
  for (const [key, hubValue] of Object.entries(hub)) {
    const agentValue = agent[key];
    if (isTable(hubValue) && isTable(agentValue)) {
      merged[key] = { ...hubValue, ...agentValue };
    }
  }
  return merged;
}

/**
 * Parse the agent's `config.toml` and the hub's `config.toml` into the one
 * flat form the Settings page edits. Saving splits the changes back out by
 * owner — see [`splitConfigPatch`].
 */
export function parseConfigToml(raw: string, hubRaw = ""): ConfigFields {
  const fields = defaultConfigFields();
  const doc = mergeConfigDocs(parseTomlTable(hubRaw), parseTomlTable(raw));
  if (Object.keys(doc).length === 0) return fields;

  fields.timezone = str(doc.timezone);
  fields.timeout_secs = str(doc.timeout_secs);
  fields.max_tokens = str(doc.max_tokens);
  fields.temperature = str(doc.temperature);
  fields.thinking = str(doc.thinking);

  const gw = doc.gateway as Record<string, unknown> | undefined;
  if (gw) {
    fields.gateway_bind = str(gw.bind);
    fields.gateway_port = str(gw.port);
  }

  const pulse = doc.pulse as Record<string, unknown> | undefined;
  if (pulse) {
    fields.pulse_enabled = bool(pulse.enabled, true);
  }

  const subconscious = doc.subconscious as Record<string, unknown> | undefined;
  if (subconscious) {
    fields.subconscious_enabled = bool(subconscious.enabled, false);
    fields.subconscious_mid_turn = bool(subconscious.mid_turn, true);
    fields.subconscious_every_n_iterations = str(subconscious.every_n_iterations);
    fields.subconscious_max_transcript_tokens = str(subconscious.max_transcript_tokens);
    fields.subconscious_learning = bool(subconscious.learning, false);
    fields.subconscious_learning_cooldown_minutes = str(subconscious.learning_cooldown_minutes);
  }

  const learning = doc.learning as Record<string, unknown> | undefined;
  if (learning) {
    fields.learning_nudge_after_turns = str(learning.nudge_after_turns);
  }

  const bg = doc.background as Record<string, unknown> | undefined;
  if (bg) {
    fields.bg_max_concurrent = str(bg.max_concurrent);
    fields.bg_idle_timeout_scheduled_minutes = str(bg.idle_timeout_scheduled_minutes);
    fields.bg_idle_timeout_spawned_minutes = str(bg.idle_timeout_spawned_minutes);
    fields.bg_idle_timeout_external_minutes = str(bg.idle_timeout_external_minutes);
    fields.bg_idle_timeout_artifact_minutes = str(bg.idle_timeout_artifact_minutes);
    fields.bg_episode_skip_token_floor = str(bg.episode_skip_token_floor);
    fields.bg_subagent_depth_cap = str(bg.subagent_depth_cap);
    fields.bg_hop_soft_limit = str(bg.hop_soft_limit);
    fields.bg_hop_hard_limit = str(bg.hop_hard_limit);
  }

  const retry = doc.retry as Record<string, unknown> | undefined;
  if (retry) {
    fields.retry_max_retries = str(retry.max_retries);
    fields.retry_initial_delay_ms = str(retry.initial_delay_ms);
    fields.retry_max_delay_ms = str(retry.max_delay_ms);
    fields.retry_backoff_multiplier = str(retry.backoff_multiplier);
  }

  const agent = doc.agent as Record<string, unknown> | undefined;
  if (agent) {
    fields.agent_modify_mcp = bool(agent.modify_mcp, true);
    fields.agent_modify_channels = bool(agent.modify_channels, true);
    fields.agent_max_tool_iterations = str(agent.max_tool_iterations);
    fields.agent_context_limit_tokens = str(agent.context_limit_tokens);
    fields.agent_repeat_call_guard_enabled = bool(agent.repeat_call_guard_enabled, true);
    fields.agent_repeat_call_steer_after = str(agent.repeat_call_steer_after);
    fields.agent_repeat_call_stop_after = str(agent.repeat_call_stop_after);
  }

  const idle = doc.idle as Record<string, unknown> | undefined;
  if (idle) {
    fields.idle_timeout_minutes = str(idle.timeout_minutes);
    fields.idle_channel = str(idle.idle_channel);
  }

  const mem = doc.memory as Record<string, unknown> | undefined;
  if (mem) {
    fields.observer_threshold_tokens = str(mem.observer_threshold_tokens);
    fields.reflector_threshold_tokens = str(mem.reflector_threshold_tokens);
    fields.observer_cooldown_secs = str(mem.observer_cooldown_secs);
    fields.observer_force_threshold_tokens = str(mem.observer_force_threshold_tokens);
    fields.observer_failure_alert_after = str(mem.observer_failure_alert_after);
    const search = mem.search as Record<string, unknown> | undefined;
    if (search) {
      fields.search_vector_weight = str(search.vector_weight);
      fields.search_text_weight = str(search.text_weight);
      fields.search_min_score = str(search.min_score);
      fields.search_candidate_multiplier = str(search.candidate_multiplier);
      fields.search_temporal_decay = bool(search.temporal_decay, false);
      fields.search_temporal_decay_half_life_days = str(search.temporal_decay_half_life_days);
    }
  }

  const discord = doc.discord as Record<string, unknown> | undefined;
  if (discord) {
    fields.discord_token = str(discord.token);
    fields.discord_respond_to_others = bool(discord.respond_to_others, false);
    fields.discord_context_messages = str(discord.context_messages);
    fields.discord_deliver_intermediate = bool(discord.deliver_intermediate, false);
  }

  const telegram = doc.telegram as Record<string, unknown> | undefined;
  if (telegram) {
    fields.telegram_token = str(telegram.token);
    fields.telegram_respond_to_others = bool(telegram.respond_to_others, false);
    fields.telegram_context_messages = str(telegram.context_messages);
    fields.telegram_deliver_intermediate = bool(telegram.deliver_intermediate, false);
  }

  const teams = doc.teams as Record<string, unknown> | undefined;
  if (teams) {
    fields.teams_app_id = str(teams.app_id);
    fields.teams_tenant_id = str(teams.tenant_id);
    fields.teams_app_password = str(teams.app_password);
    fields.teams_respond_to_others = bool(teams.respond_to_others, false);
    fields.teams_context_messages = str(teams.context_messages);
    fields.teams_deliver_intermediate = bool(teams.deliver_intermediate, false);
    fields.teams_port = str(teams.port);
  }

  const a2a = doc.a2a as Record<string, unknown> | undefined;
  if (a2a) {
    fields.a2a_enabled = bool(a2a.enabled, true);
    fields.a2a_port = str(a2a.port);
    fields.a2a_public_url = str(a2a.public_url);
    fields.a2a_visibility = str(a2a.visibility);
  }

  const webhooks = doc.webhooks as Record<string, Record<string, unknown>> | undefined;
  if (webhooks) {
    for (const [name, entry] of Object.entries(webhooks)) {
      fields.webhooks.push({
        name,
        secret: str(entry.secret),
        routing: str(entry.routing),
        format: str(entry.format),
        content_fields: Array.isArray(entry.content_fields)
          ? (entry.content_fields as string[]).join(", ")
          : "",
      });
    }
  }

  const pricing = doc.pricing as Record<string, Record<string, unknown>> | undefined;
  if (pricing) {
    for (const [name, entry] of Object.entries(pricing)) {
      fields.pricing.push({
        name,
        input: str(entry.input),
        output: str(entry.output),
        cache_read: str(entry.cache_read),
        cache_write: str(entry.cache_write),
        cache_write_long: str(entry.cache_write_long),
      });
    }
  }

  const cloud = doc.cloud as Record<string, unknown> | undefined;
  if (cloud) {
    fields.cloud_enabled = bool(cloud.enabled, true);
    fields.cloud_token = str(cloud.token);
    fields.cloud_relay_url = str(cloud.relay_url);
  }

  const push = doc.push as Record<string, unknown> | undefined;
  if (push) fields.push_contact = str(push.contact);

  const systemOne = doc.system_one as Record<string, unknown> | undefined;
  if (systemOne) {
    fields.system_one_provider = str(systemOne.provider);
    fields.system_one_model = str(systemOne.model);
    fields.system_one_url = str(systemOne.url);
    fields.system_one_api_key = str(systemOne.api_key);
    fields.system_one_keep_alive = str(systemOne.keep_alive);
  }

  const autoMode = doc.auto_mode as Record<string, unknown> | undefined;
  if (autoMode) {
    fields.auto_mode_enabled = bool(autoMode.enabled, false);
    fields.auto_mode_deny = stringList(autoMode.deny);
    fields.auto_mode_allow = stringList(autoMode.allow);
    fields.auto_mode_threshold = str(autoMode.threshold);
  }

  const tracing = doc.tracing as Record<string, unknown> | undefined;
  if (tracing) {
    fields.tracing_log_level = str(tracing.log_level);
    fields.tracing_auto_error_reporting = bool(tracing.auto_error_reporting, false);
    fields.tracing_sanitize_content = bool(tracing.sanitize_content, true);
  }

  const skills = doc.skills as Record<string, unknown> | undefined;
  if (skills && Array.isArray(skills.dirs)) {
    fields.skills_dirs = (skills.dirs as unknown[]).map(String);
  }

  const tools = doc.tools as Record<string, unknown> | undefined;
  if (tools && Array.isArray(tools.path)) {
    fields.tools_path = (tools.path as unknown[]).map(String);
  }

  const ws = doc.web_search as Record<string, unknown> | undefined;
  if (ws) {
    fields.ws_backend = str(ws.backend);
    const brave = ws.brave as Record<string, unknown> | undefined;
    if (brave) fields.ws_brave_api_key = str(brave.api_key);
    const tavily = ws.tavily as Record<string, unknown> | undefined;
    if (tavily) fields.ws_tavily_api_key = str(tavily.api_key);
    const ollama = ws.ollama as Record<string, unknown> | undefined;
    if (ollama) {
      fields.ws_ollama_api_key = str(ollama.api_key);
      fields.ws_ollama_base_url = str(ollama.base_url);
    }
    const anthropic = ws.anthropic as Record<string, unknown> | undefined;
    if (anthropic) {
      fields.ws_anthropic_max_uses = str(anthropic.max_uses);
      if (Array.isArray(anthropic.allowed_domains))
        fields.ws_anthropic_allowed_domains = (anthropic.allowed_domains as string[]).join(", ");
      if (Array.isArray(anthropic.blocked_domains))
        fields.ws_anthropic_blocked_domains = (anthropic.blocked_domains as string[]).join(", ");
    }
    const openai = ws.openai as Record<string, unknown> | undefined;
    if (openai) fields.ws_openai_search_context_size = str(openai.search_context_size);
    const gemini = ws.gemini as Record<string, unknown> | undefined;
    if (gemini && Array.isArray(gemini.exclude_domains))
      fields.ws_gemini_exclude_domains = (gemini.exclude_domains as string[]).join(", ");
  }

  return fields;
}

// ── Providers (providers.toml) ───────────────────────────────────────

export interface ProvidersFormState {
  providers: SettingsProviderEntry[];
  models: SettingsModelAssignments;
}

function defaultOverrides(): RoleOverrides {
  return { temperature: "", thinking: "" };
}

export function defaultModels(): SettingsModelAssignments {
  return {
    main: "",
    default: "",
    observer: "",
    reflector: "",
    pulse: "",
    subconscious: "",
    embedding: "",
    bgSmall: "",
    bgMedium: "",
    bgLarge: "",
    overrides: {
      main: defaultOverrides(),
      default: defaultOverrides(),
      observer: defaultOverrides(),
      reflector: defaultOverrides(),
      pulse: defaultOverrides(),
      subconscious: defaultOverrides(),
      bgSmall: defaultOverrides(),
      bgMedium: defaultOverrides(),
      bgLarge: defaultOverrides(),
    },
    fallbacks: {},
  };
}

/** A provider's `models` table: each model's settings, by the model's name. */
function parseProviderModels(raw: unknown): SettingsProviderModel[] {
  if (!isTable(raw)) return [];
  return Object.entries(raw).map(([name, model]) => ({ name, images: imagesOf(model) }));
}

/** A model's image setting, from the `input` list in its table. */
function imagesOf(model: unknown): ModelImageInput {
  if (!isTable(model) || !Array.isArray(model.input)) return "";
  return stringList(model.input).includes("image") ? "image" : "text";
}

export function parseProvidersToml(raw: string): ProvidersFormState {
  const result: ProvidersFormState = { providers: [], models: defaultModels() };
  if (!raw.trim()) return result;

  let doc: Record<string, unknown>;
  try {
    doc = parseToml(raw) as Record<string, unknown>;
  } catch {
    return result;
  }

  const provs = doc.providers as Record<string, Record<string, unknown>> | undefined;
  if (provs) {
    for (const [name, entry] of Object.entries(provs)) {
      result.providers.push({
        name,
        type: str(entry.type),
        apiKey: str(entry.api_key),
        url: str(entry.url),
        keepAlive: str(entry.keep_alive),
        models: parseProviderModels(entry.models),
      });
    }
  }

  const models = doc.models as Record<string, unknown> | undefined;
  if (models) {
    for (const [tomlKey, formKey] of [
      ["main", "main"],
      ["default", "default"],
      ["observer", "observer"],
      ["reflector", "reflector"],
      ["pulse", "pulse"],
      ["subconscious", "subconscious"],
    ] as const) {
      const val = models[tomlKey];
      result.models[formKey as ModelRoleKey] = modelStr(val);
      extractOverrides(val, formKey, result.models.overrides);
      keepFallbacks(val, formKey, result.models.fallbacks);
    }
    result.models.embedding = str(models.embedding);
  }

  const bg = doc.background as Record<string, unknown> | undefined;
  if (bg) {
    const bgModels = bg.models as Record<string, unknown> | undefined;
    if (bgModels) {
      for (const [tomlKey, formKey] of [
        ["small", "bgSmall"],
        ["medium", "bgMedium"],
        ["large", "bgLarge"],
      ] as const) {
        const val = bgModels[tomlKey];
        result.models[formKey as ModelRoleKey] = modelStr(val);
        extractOverrides(val, formKey, result.models.overrides);
        keepFallbacks(val, formKey, result.models.fallbacks);
      }
    }
  }

  return result;
}

/** Model values can be a string, array (failover), or inline table. Show first entry for form. */
function modelStr(v: unknown): string {
  if (Array.isArray(v)) return v.length > 0 ? String(v[0]) : "";
  if (v == null) return "";
  if (typeof v === "object") {
    const obj = v as Record<string, unknown>;
    if ("model" in obj) {
      // Inline table form: { model = "...", temperature = ..., thinking = "..." }
      return modelStr(obj.model);
    }
    return JSON.stringify(v);
  }
  return String(v as string | number | boolean);
}

/** Keep the failover models after the first one, which the form doesn't show, from a list or an inline table's `model` list. */
function keepFallbacks(v: unknown, key: string, fallbacks: Record<string, string[]>): void {
  const list = isTable(v) ? v.model : v;
  if (Array.isArray(list) && list.length > 1) fallbacks[key] = list.slice(1).map(String);
}

/** Extract temperature/thinking overrides from an inline table model assignment. */
function extractOverrides(v: unknown, key: string, overrides: Record<string, RoleOverrides>): void {
  if (v == null || typeof v !== "object" || Array.isArray(v)) return;
  const obj = v as Record<string, unknown>;
  if (!("model" in obj)) return;

  const temp = obj.temperature != null ? str(obj.temperature) : "";
  const thinking = obj.thinking != null ? str(obj.thinking) : "";
  if (temp || thinking) {
    overrides[key] ??= defaultOverrides();
    overrides[key].temperature = temp;
    overrides[key].thinking = thinking;
  }
}

// ── MCP (mcp.json) ──────────────────────────────────────────────────

/**
 * Parse `mcp.json` into form entries, representing each server's transport
 * truthfully. Mirrors the backend loader's transport resolution
 * (`crates/workspace/src/config.rs`): `type` takes priority over `transport`;
 * `"streamable-http"`/`"http"` is HTTP, everything else (including a
 * missing field) is stdio. An HTTP server's URL falls back to `command`
 * for display, matching the loader.
 */
export function parseMcpJson(raw: string): McpServerEntry[] {
  if (!raw.trim()) return [];
  try {
    const doc = JSON.parse(raw) as Record<string, unknown>;
    const servers = (doc.mcpServers as Record<string, Record<string, unknown>> | undefined) ?? {};
    return Object.entries(servers).map(([name, srv]) => {
      const typeField = typeof srv.type === "string" ? srv.type : undefined;
      const transportField = typeof srv.transport === "string" ? srv.transport : undefined;
      const kind = typeField ?? transportField;
      const transport: "stdio" | "http" =
        kind === "http" || kind === "streamable-http" ? "http" : "stdio";
      const command = str(srv.command);
      const url = str(srv.url);
      return {
        name,
        transport,
        command: transport === "http" ? "" : command,
        args: Array.isArray(srv.args) ? (srv.args as string[]) : [],
        env: (srv.env ?? {}) as Record<string, string>,
        url: transport === "http" ? url || command : "",
        headers: (srv.headers ?? {}) as Record<string, string>,
      };
    });
  } catch {
    return [];
  }
}

// ── Diff helpers ───────────────────────────────────────────────────────

/** Split a comma-separated user input into a cleaned string list (no empties). */
function commaList(raw: string): string[] {
  return raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Parse a numeric form field the way a bare TOML literal would: a float if it has a decimal point, else an int. */
function formText(raw: unknown): string {
  if (typeof raw === "string") return raw;
  return typeof raw === "number" ? String(raw) : "";
}

function numberLiteral(raw: string): number {
  return raw.includes(".") ? parseFloat(raw) : parseInt(raw, 10);
}

export function jsonEqual(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** Nest `value` into `root` at `path`, creating intermediate objects as needed. */
function setPath(root: Record<string, unknown>, path: readonly string[], value: unknown): void {
  let node = root;
  for (let i = 0; i < path.length - 1; i++) {
    const seg = path[i];
    if (seg === undefined) continue;
    const existing = node[seg];
    if (typeof existing !== "object" || existing === null || Array.isArray(existing)) {
      node[seg] = {};
    }
    node = node[seg] as Record<string, unknown>;
  }
  const last = path[path.length - 1];
  if (last !== undefined) node[last] = value;
}

export type FieldSpec =
  | { key: keyof ConfigFields; path: readonly string[]; kind: "string" }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "stringDefault"; default: string }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "number" }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "numberDefault"; default: string }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "bool"; default: boolean }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "stringArray" }
  | { key: keyof ConfigFields; path: readonly string[]; kind: "commaList" };

/** Canonicalize a raw form value into the JSON shape it patches to, or `null` when it should be absent (empty/default). */
function canonField(spec: FieldSpec, raw: unknown): unknown {
  switch (spec.kind) {
    case "string": {
      const s = (raw as string | undefined) ?? "";
      return s.trim() ? s : null;
    }
    case "stringDefault": {
      const s = (raw as string | undefined) ?? "";
      return !s || s === spec.default ? null : s;
    }
    // A number input bound with `bind:value` hands back a number once the user
    // types in it, so read the field as text either way.
    case "number": {
      const s = formText(raw);
      return s.trim() ? numberLiteral(s) : null;
    }
    case "numberDefault": {
      const s = formText(raw);
      return !s || s === spec.default ? null : numberLiteral(s);
    }
    case "bool": {
      const b = (raw as boolean | undefined) ?? spec.default;
      return b === spec.default ? null : b;
    }
    case "stringArray": {
      const arr = (raw as string[] | undefined) ?? [];
      return arr.length ? arr : null;
    }
    case "commaList": {
      const parts = commaList((raw as string | undefined) ?? "");
      return parts.length ? parts : null;
    }
  }
}

/** Every scalar and list field of `ConfigFields`, with the key it saves to. The one map diffing and error placement share. */
export const CONFIG_FIELD_MAP: readonly FieldSpec[] = [
  { key: "timezone", path: ["timezone"], kind: "string" },
  { key: "timeout_secs", path: ["timeout_secs"], kind: "number" },
  { key: "max_tokens", path: ["max_tokens"], kind: "number" },
  { key: "temperature", path: ["temperature"], kind: "number" },
  { key: "thinking", path: ["thinking"], kind: "string" },

  { key: "gateway_bind", path: ["gateway", "bind"], kind: "string" },
  { key: "gateway_port", path: ["gateway", "port"], kind: "number" },

  { key: "pulse_enabled", path: ["pulse", "enabled"], kind: "bool", default: true },

  { key: "subconscious_enabled", path: ["subconscious", "enabled"], kind: "bool", default: false },
  { key: "subconscious_mid_turn", path: ["subconscious", "mid_turn"], kind: "bool", default: true },
  {
    key: "subconscious_every_n_iterations",
    path: ["subconscious", "every_n_iterations"],
    kind: "number",
  },
  {
    key: "subconscious_max_transcript_tokens",
    path: ["subconscious", "max_transcript_tokens"],
    kind: "number",
  },
  {
    key: "subconscious_learning",
    path: ["subconscious", "learning"],
    kind: "bool",
    default: false,
  },
  {
    key: "subconscious_learning_cooldown_minutes",
    path: ["subconscious", "learning_cooldown_minutes"],
    kind: "number",
  },

  { key: "learning_nudge_after_turns", path: ["learning", "nudge_after_turns"], kind: "number" },

  { key: "bg_max_concurrent", path: ["background", "max_concurrent"], kind: "number" },
  {
    key: "bg_idle_timeout_scheduled_minutes",
    path: ["background", "idle_timeout_scheduled_minutes"],
    kind: "number",
  },
  {
    key: "bg_idle_timeout_spawned_minutes",
    path: ["background", "idle_timeout_spawned_minutes"],
    kind: "number",
  },
  {
    key: "bg_idle_timeout_external_minutes",
    path: ["background", "idle_timeout_external_minutes"],
    kind: "number",
  },
  {
    key: "bg_idle_timeout_artifact_minutes",
    path: ["background", "idle_timeout_artifact_minutes"],
    kind: "number",
  },
  {
    key: "bg_episode_skip_token_floor",
    path: ["background", "episode_skip_token_floor"],
    kind: "number",
  },
  { key: "bg_subagent_depth_cap", path: ["background", "subagent_depth_cap"], kind: "number" },
  { key: "bg_hop_soft_limit", path: ["background", "hop_soft_limit"], kind: "number" },
  { key: "bg_hop_hard_limit", path: ["background", "hop_hard_limit"], kind: "number" },

  { key: "retry_max_retries", path: ["retry", "max_retries"], kind: "number" },
  { key: "retry_initial_delay_ms", path: ["retry", "initial_delay_ms"], kind: "number" },
  { key: "retry_max_delay_ms", path: ["retry", "max_delay_ms"], kind: "number" },
  { key: "retry_backoff_multiplier", path: ["retry", "backoff_multiplier"], kind: "number" },

  { key: "agent_modify_mcp", path: ["agent", "modify_mcp"], kind: "bool", default: true },
  { key: "agent_modify_channels", path: ["agent", "modify_channels"], kind: "bool", default: true },
  { key: "agent_max_tool_iterations", path: ["agent", "max_tool_iterations"], kind: "number" },
  { key: "agent_context_limit_tokens", path: ["agent", "context_limit_tokens"], kind: "number" },
  {
    key: "agent_repeat_call_guard_enabled",
    path: ["agent", "repeat_call_guard_enabled"],
    kind: "bool",
    default: true,
  },
  {
    key: "agent_repeat_call_steer_after",
    path: ["agent", "repeat_call_steer_after"],
    kind: "number",
  },
  {
    key: "agent_repeat_call_stop_after",
    path: ["agent", "repeat_call_stop_after"],
    kind: "number",
  },

  { key: "idle_timeout_minutes", path: ["idle", "timeout_minutes"], kind: "number" },
  { key: "idle_channel", path: ["idle", "idle_channel"], kind: "string" },

  {
    key: "observer_threshold_tokens",
    path: ["memory", "observer_threshold_tokens"],
    kind: "number",
  },
  {
    key: "reflector_threshold_tokens",
    path: ["memory", "reflector_threshold_tokens"],
    kind: "number",
  },
  { key: "observer_cooldown_secs", path: ["memory", "observer_cooldown_secs"], kind: "number" },
  {
    key: "observer_force_threshold_tokens",
    path: ["memory", "observer_force_threshold_tokens"],
    kind: "number",
  },
  {
    key: "observer_failure_alert_after",
    path: ["memory", "observer_failure_alert_after"],
    kind: "number",
  },
  { key: "search_vector_weight", path: ["memory", "search", "vector_weight"], kind: "number" },
  { key: "search_text_weight", path: ["memory", "search", "text_weight"], kind: "number" },
  { key: "search_min_score", path: ["memory", "search", "min_score"], kind: "number" },
  {
    key: "search_candidate_multiplier",
    path: ["memory", "search", "candidate_multiplier"],
    kind: "number",
  },
  {
    key: "search_temporal_decay",
    path: ["memory", "search", "temporal_decay"],
    kind: "bool",
    default: false,
  },
  {
    key: "search_temporal_decay_half_life_days",
    path: ["memory", "search", "temporal_decay_half_life_days"],
    kind: "number",
  },

  { key: "discord_token", path: ["discord", "token"], kind: "string" },
  {
    key: "discord_respond_to_others",
    path: ["discord", "respond_to_others"],
    kind: "bool",
    default: false,
  },
  {
    key: "discord_context_messages",
    path: ["discord", "context_messages"],
    kind: "numberDefault",
    default: "20",
  },
  {
    key: "discord_deliver_intermediate",
    path: ["discord", "deliver_intermediate"],
    kind: "bool",
    default: false,
  },

  { key: "telegram_token", path: ["telegram", "token"], kind: "string" },
  {
    key: "telegram_respond_to_others",
    path: ["telegram", "respond_to_others"],
    kind: "bool",
    default: false,
  },
  {
    key: "telegram_context_messages",
    path: ["telegram", "context_messages"],
    kind: "numberDefault",
    default: "20",
  },
  {
    key: "telegram_deliver_intermediate",
    path: ["telegram", "deliver_intermediate"],
    kind: "bool",
    default: false,
  },

  { key: "teams_app_id", path: ["teams", "app_id"], kind: "string" },
  { key: "teams_tenant_id", path: ["teams", "tenant_id"], kind: "string" },
  { key: "teams_app_password", path: ["teams", "app_password"], kind: "string" },
  {
    key: "teams_respond_to_others",
    path: ["teams", "respond_to_others"],
    kind: "bool",
    default: false,
  },
  {
    key: "teams_context_messages",
    path: ["teams", "context_messages"],
    kind: "numberDefault",
    default: "20",
  },
  {
    key: "teams_deliver_intermediate",
    path: ["teams", "deliver_intermediate"],
    kind: "bool",
    default: false,
  },
  { key: "teams_port", path: ["teams", "port"], kind: "numberDefault", default: "7701" },

  { key: "a2a_enabled", path: ["a2a", "enabled"], kind: "bool", default: true },
  { key: "a2a_port", path: ["a2a", "port"], kind: "numberDefault", default: "7702" },
  { key: "a2a_public_url", path: ["a2a", "public_url"], kind: "string" },
  { key: "a2a_visibility", path: ["a2a", "visibility"], kind: "stringDefault", default: "public" },

  { key: "cloud_enabled", path: ["cloud", "enabled"], kind: "bool", default: true },
  { key: "cloud_token", path: ["cloud", "token"], kind: "string" },
  { key: "cloud_relay_url", path: ["cloud", "relay_url"], kind: "string" },

  { key: "push_contact", path: ["push", "contact"], kind: "string" },

  { key: "system_one_provider", path: ["system_one", "provider"], kind: "string" },
  { key: "system_one_model", path: ["system_one", "model"], kind: "string" },
  { key: "system_one_url", path: ["system_one", "url"], kind: "string" },
  { key: "system_one_api_key", path: ["system_one", "api_key"], kind: "string" },
  { key: "system_one_keep_alive", path: ["system_one", "keep_alive"], kind: "string" },

  { key: "auto_mode_enabled", path: ["auto_mode", "enabled"], kind: "bool", default: false },
  { key: "auto_mode_deny", path: ["auto_mode", "deny"], kind: "stringArray" },
  { key: "auto_mode_allow", path: ["auto_mode", "allow"], kind: "stringArray" },
  { key: "auto_mode_threshold", path: ["auto_mode", "threshold"], kind: "number" },

  { key: "tracing_log_level", path: ["tracing", "log_level"], kind: "string" },
  {
    key: "tracing_auto_error_reporting",
    path: ["tracing", "auto_error_reporting"],
    kind: "bool",
    default: false,
  },
  {
    key: "tracing_sanitize_content",
    path: ["tracing", "sanitize_content"],
    kind: "bool",
    default: true,
  },

  { key: "skills_dirs", path: ["skills", "dirs"], kind: "stringArray" },
  { key: "tools_path", path: ["tools", "path"], kind: "stringArray" },

  { key: "ws_backend", path: ["web_search", "backend"], kind: "string" },
  { key: "ws_brave_api_key", path: ["web_search", "brave", "api_key"], kind: "string" },
  { key: "ws_tavily_api_key", path: ["web_search", "tavily", "api_key"], kind: "string" },
  { key: "ws_ollama_api_key", path: ["web_search", "ollama", "api_key"], kind: "string" },
  { key: "ws_ollama_base_url", path: ["web_search", "ollama", "base_url"], kind: "string" },
  { key: "ws_anthropic_max_uses", path: ["web_search", "anthropic", "max_uses"], kind: "number" },
  {
    key: "ws_anthropic_allowed_domains",
    path: ["web_search", "anthropic", "allowed_domains"],
    kind: "commaList",
  },
  {
    key: "ws_anthropic_blocked_domains",
    path: ["web_search", "anthropic", "blocked_domains"],
    kind: "commaList",
  },
  {
    key: "ws_openai_search_context_size",
    path: ["web_search", "openai", "search_context_size"],
    kind: "string",
  },
  {
    key: "ws_gemini_exclude_domains",
    path: ["web_search", "gemini", "exclude_domains"],
    kind: "commaList",
  },
];

type WebhookFieldSpec =
  | { key: keyof WebhookFormEntry; kind: "string" }
  | { key: keyof WebhookFormEntry; kind: "stringDefault"; default: string }
  | { key: keyof WebhookFormEntry; kind: "commaList" };

const WEBHOOK_FIELD_MAP: readonly WebhookFieldSpec[] = [
  { key: "secret", kind: "string" },
  { key: "routing", kind: "stringDefault", default: "inbox" },
  { key: "format", kind: "stringDefault", default: "parsed" },
  { key: "content_fields", kind: "commaList" },
];

function canonWebhookField(spec: WebhookFieldSpec, raw: string): unknown {
  switch (spec.kind) {
    case "string":
      return raw.trim() ? raw : null;
    case "stringDefault":
      return !raw || raw === spec.default ? null : raw;
    case "commaList": {
      const parts = commaList(raw);
      return parts.length ? parts : null;
    }
  }
}

function webhookToJson(wh: WebhookFormEntry): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const spec of WEBHOOK_FIELD_MAP) {
    const val = canonWebhookField(spec, wh[spec.key]);
    if (val !== null) out[spec.key] = val;
  }
  return out;
}

function diffWebhookFields(
  base: WebhookFormEntry,
  current: WebhookFormEntry,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const spec of WEBHOOK_FIELD_MAP) {
    const before = canonWebhookField(spec, base[spec.key]);
    const after = canonWebhookField(spec, current[spec.key]);
    if (!jsonEqual(before, after)) out[spec.key] = after;
  }
  return out;
}

/** Diff a named collection (webhooks/providers/mcp servers), keyed by name. */
function diffNamedCollection<T extends { name: string }>(
  baseline: readonly T[],
  current: readonly T[],
  toJson: (entry: T) => Record<string, unknown>,
  diffFields: (base: T, current: T) => Record<string, unknown>,
): { patch: Record<string, unknown>; touched: boolean } {
  const baseByName = new Map(baseline.filter((e) => e.name.trim()).map((e) => [e.name.trim(), e]));
  const seen = new Set<string>();
  const patch: Record<string, unknown> = {};
  let touched = false;

  for (const entry of current) {
    const name = entry.name.trim();
    if (!name) continue;
    seen.add(name);
    const base = baseByName.get(name);
    if (!base) {
      patch[name] = toJson(entry);
      touched = true;
      continue;
    }
    const fieldPatch = diffFields(base, entry);
    if (Object.keys(fieldPatch).length > 0) {
      patch[name] = fieldPatch;
      touched = true;
    }
  }

  for (const name of baseByName.keys()) {
    if (!seen.has(name)) {
      patch[name] = null;
      touched = true;
    }
  }

  return { patch, touched };
}

/**
 * A rate as the price it saves: null while the box is empty, and for a value
 * that isn't a finite price of 0 or more. A null in the patch removes the key,
 * so an entry left incomplete is refused by the hub's validation rather than
 * saved with an old rate still in it.
 */
function priceRate(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed === "") return null;
  const value = Number(trimmed);
  return Number.isFinite(value) && value >= 0 ? value : null;
}

function priceToJson(entry: PriceFormEntry): Record<string, unknown> {
  return Object.fromEntries(PRICE_RATES.map((rate) => [rate, priceRate(entry[rate])]));
}

/**
 * Diff two `ConfigFields` snapshots into the JSON patch shape
 * `PATCH /api/config/patch` expects — only fields that actually changed.
 */
export function diffConfigFields(
  baseline: ConfigFields,
  current: ConfigFields,
): Record<string, unknown> {
  const patch: Record<string, unknown> = {};

  for (const spec of CONFIG_FIELD_MAP) {
    const before = canonField(spec, baseline[spec.key]);
    const after = canonField(spec, current[spec.key]);
    if (!jsonEqual(before, after)) setPath(patch, spec.path, after);
  }

  const { patch: webhooksPatch, touched } = diffNamedCollection(
    baseline.webhooks,
    current.webhooks,
    webhookToJson,
    diffWebhookFields,
  );
  if (touched) patch.webhooks = webhooksPatch;

  // A changed price writes all five rates, so the entry on disk is never a mix of old and new.
  const { patch: pricingPatch, touched: pricingTouched } = diffNamedCollection(
    baseline.pricing,
    current.pricing,
    priceToJson,
    (base, entry) => (jsonEqual(priceToJson(base), priceToJson(entry)) ? {} : priceToJson(entry)),
  );
  if (pricingTouched) patch.pricing = pricingPatch;

  return patch;
}

// ── Hub / agent ownership of config fields ──────────────────────────

/** Top-level sections that live in the hub's `config.toml`. */
const HUB_SECTIONS: ReadonlySet<string> = new Set([
  "timezone",
  "gateway",
  "cloud",
  "push",
  "system_one",
  "tracing",
  "pricing",
]);

/** Keys of shared sections (`[a2a]`, `[background]`) that live in the hub's `config.toml`. */
const HUB_SECTION_KEYS: Readonly<Record<string, ReadonlySet<string>>> = {
  a2a: new Set(["enabled", "port", "public_url"]),
  background: new Set(["max_concurrent", "hop_soft_limit", "hop_hard_limit"]),
};

/** Which `config.toml` a key path saves to: the hub's or the agent's. */
export function configFieldOwner(path: readonly string[]): "hub" | "agent" {
  const [section, key] = path;
  if (section === undefined) return "agent";
  if (HUB_SECTIONS.has(section)) return "hub";
  const hubKeys = HUB_SECTION_KEYS[section];
  return hubKeys !== undefined && key !== undefined && hubKeys.has(key) ? "hub" : "agent";
}

/**
 * Split a config patch (from `diffConfigFields`) into the part for the
 * hub's `config.toml` and the part for the agent's.
 */
export function splitConfigPatch(patch: Record<string, unknown>): {
  hub: Record<string, unknown>;
  agent: Record<string, unknown>;
} {
  const hub: Record<string, unknown> = {};
  const agent: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(patch)) {
    const hubKeys = HUB_SECTION_KEYS[key];
    if (HUB_SECTIONS.has(key)) {
      hub[key] = value;
    } else if (hubKeys && isTable(value)) {
      const hubPart: Record<string, unknown> = {};
      const agentPart: Record<string, unknown> = {};
      for (const [subKey, subValue] of Object.entries(value)) {
        (hubKeys.has(subKey) ? hubPart : agentPart)[subKey] = subValue;
      }
      if (Object.keys(hubPart).length > 0) hub[key] = hubPart;
      if (Object.keys(agentPart).length > 0) agent[key] = agentPart;
    } else {
      agent[key] = value;
    }
  }
  return { hub, agent };
}

// ── Model role assignments (providers.toml `[models]` / `[background.models]`) ──

/**
 * Build the JSON patch value for a model-role assignment: a plain string
 * when there's no override, or `{"$inline": {...}}` when `temperature` or
 * `thinking` overrides the role's default. `null` clears the role.
 *
 * `fallbacks` are the failover models after `modelValue`; the role is written
 * as the whole list so a change to the first model keeps them. `$inline` holds
 * scalars only, so a list with overrides is written as the table's own keys:
 * the server turns what was there into that table and removes an override
 * left `null`.
 */
export function modelRoleJson(
  modelValue: string,
  overrides?: RoleOverrides,
  fallbacks: readonly string[] = [],
): unknown {
  if (!modelValue) return null;
  const chain = fallbacks.length > 0 ? [modelValue, ...fallbacks] : modelValue;
  const hasTemp = Boolean(overrides?.temperature);
  const hasThinking = Boolean(overrides?.thinking);
  if (!hasTemp && !hasThinking) return chain;

  const temperature = hasTemp ? numberLiteral(overrides?.temperature ?? "") : null;
  const thinking = hasThinking ? (overrides?.thinking ?? null) : null;
  if (typeof chain !== "string") return { model: chain, temperature, thinking };
  const inline: Record<string, unknown> = { model: chain };
  if (temperature !== null) inline.temperature = temperature;
  if (thinking !== null) inline.thinking = thinking;
  return { $inline: inline };
}

export const MODEL_ROLE_MAP: readonly { formKey: ModelRoleKey; path: readonly string[] }[] = [
  { formKey: "main", path: ["models", "main"] },
  { formKey: "default", path: ["models", "default"] },
  { formKey: "observer", path: ["models", "observer"] },
  { formKey: "reflector", path: ["models", "reflector"] },
  { formKey: "pulse", path: ["models", "pulse"] },
  { formKey: "subconscious", path: ["models", "subconscious"] },
  { formKey: "bgSmall", path: ["background", "models", "small"] },
  { formKey: "bgMedium", path: ["background", "models", "medium"] },
  { formKey: "bgLarge", path: ["background", "models", "large"] },
];

function diffModels(
  patch: Record<string, unknown>,
  baseline: SettingsModelAssignments,
  current: SettingsModelAssignments,
): void {
  for (const { formKey, path } of MODEL_ROLE_MAP) {
    const before = modelRoleJson(
      baseline[formKey],
      baseline.overrides[formKey],
      baseline.fallbacks[formKey],
    );
    const after = modelRoleJson(
      current[formKey],
      current.overrides[formKey],
      current.fallbacks[formKey],
    );
    if (!jsonEqual(before, after)) setPath(patch, path, after);
  }

  const embeddingBefore = baseline.embedding || null;
  const embeddingAfter = current.embedding || null;
  if (!jsonEqual(embeddingBefore, embeddingAfter)) {
    setPath(patch, ["models", "embedding"], embeddingAfter);
  }
}

/** The `input` list a model's image setting writes. */
function inputList(images: ModelImageInput): string[] | null {
  if (images === "image") return ["text", "image"];
  if (images === "text") return ["text"];
  return null;
}

/** A provider's models as the patch value of its `models` table: a model with no setting has no entry. */
function providerModelsJson(models: readonly SettingsProviderModel[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const model of models) {
    const input = inputList(model.images);
    if (input !== null) out[model.name] = { input };
  }
  return out;
}

/** What changed among a provider's models; a model whose setting was cleared is removed. */
function diffProviderModels(
  base: readonly SettingsProviderModel[],
  current: readonly SettingsProviderModel[],
): Record<string, unknown> {
  const before = providerModelsJson(base);
  const after = providerModelsJson(current);
  const out: Record<string, unknown> = {};
  for (const name of new Set([...Object.keys(before), ...Object.keys(after)])) {
    if (!jsonEqual(before[name], after[name])) out[name] = after[name] ?? null;
  }
  return out;
}

function providerToJson(p: SettingsProviderEntry): Record<string, unknown> {
  const out: Record<string, unknown> = { type: p.type };
  if (p.apiKey) out.api_key = p.apiKey;
  if (p.url) out.url = p.url;
  if (p.keepAlive) out.keep_alive = p.keepAlive;
  const models = providerModelsJson(p.models);
  if (Object.keys(models).length > 0) out.models = models;
  return out;
}

function diffProviderFields(
  base: SettingsProviderEntry,
  current: SettingsProviderEntry,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  if (base.type !== current.type) out.type = current.type;

  const apiKeyBefore = base.apiKey || null;
  const apiKeyAfter = current.apiKey || null;
  if (apiKeyBefore !== apiKeyAfter) out.api_key = apiKeyAfter;

  const urlBefore = base.url || null;
  const urlAfter = current.url || null;
  if (urlBefore !== urlAfter) out.url = urlAfter;

  const keepAliveBefore = base.keepAlive || null;
  const keepAliveAfter = current.keepAlive || null;
  if (keepAliveBefore !== keepAliveAfter) out.keep_alive = keepAliveAfter;

  const models = diffProviderModels(base.models, current.models);
  if (Object.keys(models).length > 0) out.models = models;

  return out;
}

/**
 * Diff providers + model role assignments into the JSON patch shape
 * `PATCH /api/providers/patch` expects.
 */
export function diffProviders(
  baselineProviders: readonly SettingsProviderEntry[],
  currentProviders: readonly SettingsProviderEntry[],
  baselineModels: SettingsModelAssignments,
  currentModels: SettingsModelAssignments,
): Record<string, unknown> {
  const patch: Record<string, unknown> = {};

  const { patch: providersPatch, touched } = diffNamedCollection(
    baselineProviders,
    currentProviders,
    providerToJson,
    diffProviderFields,
  );
  if (touched) patch.providers = providersPatch;

  diffModels(patch, baselineModels, currentModels);
  return patch;
}

// ── MCP servers (mcp.json) ───────────────────────────────────────────

function mcpServerToJson(srv: McpServerEntry): Record<string, unknown> {
  const transport = srv.transport ?? "stdio";
  const out: Record<string, unknown> = { type: transport };
  if (transport === "http") {
    out.url = srv.url || srv.command || "";
    const headers = srv.headers ?? {};
    if (Object.keys(headers).length > 0) out.headers = headers;
  } else {
    out.command = srv.command;
    if (srv.args.length > 0) out.args = srv.args;
    if (Object.keys(srv.env).length > 0) out.env = srv.env;
  }
  return out;
}

/**
 * Diff a server's `env` or `headers` key by key. A patch merges an object into
 * the table that is there, so a variable the form no longer has has to be
 * named as `null`; sending the rest alone would leave it in the file.
 */
function diffStringMap(
  base: Record<string, string>,
  current: Record<string, string>,
): Record<string, unknown> | null {
  if (Object.keys(current).length === 0) return null;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(current)) {
    if (base[key] !== value) out[key] = value;
  }
  for (const key of Object.keys(base)) {
    if (!(key in current)) out[key] = null;
  }
  return out;
}

function diffMcpServerFields(
  base: McpServerEntry,
  current: McpServerEntry,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};

  const baseTransport = base.transport ?? "stdio";
  const curTransport = current.transport ?? "stdio";
  if (baseTransport !== curTransport) out.type = curTransport;

  const cmdBefore = base.command || null;
  const cmdAfter = current.command || null;
  if (cmdBefore !== cmdAfter) out.command = cmdAfter;

  if (!jsonEqual(base.args, current.args)) {
    out.args = current.args.length > 0 ? current.args : null;
  }

  if (!jsonEqual(base.env, current.env)) out.env = diffStringMap(base.env, current.env);

  const urlBefore = base.url || null;
  const urlAfter = current.url || null;
  if (urlBefore !== urlAfter) out.url = urlAfter;

  const baseHeaders = base.headers ?? {};
  const currentHeaders = current.headers ?? {};
  if (!jsonEqual(baseHeaders, currentHeaders))
    out.headers = diffStringMap(baseHeaders, currentHeaders);

  return out;
}

/**
 * Diff MCP server entries into the JSON patch shape
 * `PATCH /api/mcp/patch` expects: `{"mcpServers": {...}}`.
 */
export function diffMcpServers(
  baseline: readonly McpServerEntry[],
  current: readonly McpServerEntry[],
): Record<string, unknown> {
  const { patch: serversPatch, touched } = diffNamedCollection(
    baseline,
    current,
    mcpServerToJson,
    diffMcpServerFields,
  );
  return touched ? { mcpServers: serversPatch } : {};
}
