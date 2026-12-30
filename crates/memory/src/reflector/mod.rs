mod parse;
mod prompt;

use std::sync::Arc;

use anyhow::Context;
use chrono::Timelike;
use chrono_tz::Tz;

use crate::log_store::{load_observation_log, save_observation_log};
use crate::tokens::estimate_tokens;
use crate::types::{Observation, ObservationLog};
pub use parse::ReflectorTruncated;
use parse::parse_reflection_response;
use prompt::{REFLECTION_CONTENT_PROMPT, build_reflection_prompt, reflector_response_schema};
use residuum_config::DEFAULT_REFLECTOR_THRESHOLD;
use residuum_config::WorkspaceLayout;
use residuum_inference::{
    CompletionOptions, InferenceProvider, ResponseFormat, UsageComponent, UsageRecorder,
};

#[derive(Debug, Clone)]
pub struct ReflectorConfig {
    pub threshold_tokens: usize,
    pub tz: Tz,
    pub role_overrides: Option<residuum_config::RoleOverrides>,
}

impl Default for ReflectorConfig {
    fn default() -> Self {
        Self {
            threshold_tokens: DEFAULT_REFLECTOR_THRESHOLD,
            tz: chrono_tz::UTC,
            role_overrides: None,
        }
    }
}

#[derive(Clone)]
pub struct Reflector {
    provider: Arc<dyn InferenceProvider>,
    config: ReflectorConfig,
}

impl Reflector {
    #[must_use]
    pub fn new(provider: Box<dyn InferenceProvider>, config: ReflectorConfig) -> Self {
        Self {
            provider: Arc::from(provider),
            config,
        }
    }

    #[must_use]
    pub fn disabled(tz: Tz) -> Self {
        Self {
            provider: Arc::new(residuum_inference::NullProvider),
            config: ReflectorConfig {
                threshold_tokens: usize::MAX,
                tz,
                role_overrides: None,
            },
        }
    }

    pub fn update_config(&mut self, config: ReflectorConfig) {
        tracing::debug!(
            old_threshold = self.config.threshold_tokens,
            new_threshold = config.threshold_tokens,
            old_tz = %self.config.tz,
            new_tz = %config.tz,
            "updating reflector config"
        );
        self.config = config;
    }

    pub fn swap_provider(&mut self, provider: Box<dyn InferenceProvider>) {
        tracing::debug!("swapping reflector model provider");
        self.provider = Arc::from(provider);
    }

    #[must_use]
    pub fn threshold_tokens(&self) -> usize {
        self.config.threshold_tokens
    }

    #[must_use]
    pub fn should_reflect(&self, log: &ObservationLog) -> bool {
        estimate_tokens(&log.display_formatted()) >= self.config.threshold_tokens
    }

    #[tracing::instrument(skip_all, fields(operation = "reflect", observations = log.observations.len()))]
    pub async fn compress(
        &self,
        layout: &WorkspaceLayout,
        log: &ObservationLog,
    ) -> anyhow::Result<ObservationLog> {
        self.compress_slice(layout, &log.observations).await
    }

    async fn compress_slice(
        &self,
        layout: &WorkspaceLayout,
        observations: &[Observation],
    ) -> anyhow::Result<ObservationLog> {
        let content_guidance = match tokio::fs::read_to_string(layout.reflector_md()).await {
            Ok(s) if !s.trim().is_empty() => s,
            Ok(_) => REFLECTION_CONTENT_PROMPT.to_string(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                REFLECTION_CONTENT_PROMPT.to_string()
            }
            Err(e) => {
                tracing::warn!(path = %layout.reflector_md().display(), error = %e, "failed to read reflector guidance, using default");
                REFLECTION_CONTENT_PROMPT.to_string()
            }
        };

        let serialized =
            serde_json::to_string(observations).context("failed to serialize observations")?;

        let messages = build_reflection_prompt(&serialized, &content_guidance);

        let ov = self.config.role_overrides.as_ref();
        let options = CompletionOptions {
            temperature: ov.and_then(|o| o.temperature),
            thinking: ov.and_then(|o| o.thinking.clone()),
            response_format: ResponseFormat::JsonSchema {
                name: "reflector_compression".to_string(),
                schema: reflector_response_schema(),
            },
            ..CompletionOptions::default()
        };
        let result = self.provider.complete(&messages, &[], &options).await;
        UsageRecorder::new(layout)
            .record_call(&UsageComponent::Reflector, None, &*self.provider, &result)
            .await;
        let response = result.context("reflector LLM call failed")?;

        let compressed = parse_reflection_response(&response, self.config.tz)?;

        if compressed.observations.is_empty() {
            if response.was_truncated() {
                return Err(anyhow::Error::new(ReflectorTruncated::new(
                    "reflector hit output limit before returning any observations",
                )));
            }
            anyhow::bail!(
                "reflector returned empty observations, refusing to replace observation log"
            );
        }

        Ok(compressed)
    }

    /// Compress `observations`, halving the request and retrying whenever the
    /// model's answer comes back cut off (see [`ReflectorTruncated`]). Halving
    /// stops at a single observation or at `MIN_SHRINK_TOKENS` of displayed
    /// text, whichever comes first.
    ///
    /// Returned spans cover a prefix of `observations` in order. Callers
    /// persist `spans` before acting on `error`, so work already done survives
    /// a later failure.
    pub async fn compress_shrinking(
        &self,
        layout: &WorkspaceLayout,
        observations: &[Observation],
    ) -> ShrinkingCompression {
        let mut spans = Vec::new();
        let mut pending: std::collections::VecDeque<&[Observation]> =
            std::collections::VecDeque::from([observations]);
        while let Some(span) = pending.pop_front() {
            match self.compress_slice(layout, span).await {
                Ok(compressed) => spans.push(CompressedSpan {
                    original: span.to_vec(),
                    compressed: compressed.observations,
                }),
                Err(e) if e.downcast_ref::<ReflectorTruncated>().is_some() => {
                    let tokens: usize = span.iter().map(observation_tokens).sum();
                    if span.len() < 2 || tokens <= MIN_SHRINK_TOKENS {
                        return ShrinkingCompression {
                            spans,
                            error: Some(e),
                        };
                    }
                    let (first, second) = span.split_at(span.len() / 2);
                    tracing::warn!(
                        observations = span.len(),
                        first = first.len(),
                        second = second.len(),
                        "reflector response was cut off, retrying as two smaller requests"
                    );
                    pending.push_front(second);
                    pending.push_front(first);
                }
                Err(e) => {
                    return ShrinkingCompression {
                        spans,
                        error: Some(e),
                    };
                }
            }
        }
        ShrinkingCompression { spans, error: None }
    }
}

/// Displayed observation text below which [`Reflector::compress_shrinking`]
/// stops halving: a request this small that still gets a cut-off answer won't
/// be fixed by being smaller.
const MIN_SHRINK_TOKENS: usize = 500;

pub struct CompressedSpan {
    pub original: Vec<Observation>,
    pub compressed: Vec<Observation>,
}

pub struct ShrinkingCompression {
    pub spans: Vec<CompressedSpan>,
    pub error: Option<anyhow::Error>,
}

#[must_use]
pub fn observation_tokens(obs: &Observation) -> usize {
    estimate_tokens(&obs.to_string())
}

/// Split `observations` into consecutive chunks whose displayed tokens stay
/// within `budget`, oldest first. A single observation larger than `budget`
/// gets its own chunk, and a trailing remainder of at most a quarter of
/// `budget` joins the chunk before it.
#[must_use]
pub fn chunk_observations(observations: &[Observation], budget: usize) -> Vec<&[Observation]> {
    let mut chunks = Vec::new();
    let mut rest = observations;
    while !rest.is_empty() {
        let mut len = fitting_len(rest, budget);
        if within(rest.get(len..).unwrap_or_default(), budget / 4) {
            len = rest.len();
        }
        let (chunk, remainder) = rest.split_at(len);
        chunks.push(chunk);
        rest = remainder;
    }
    chunks
}

fn fitting_len(observations: &[Observation], budget: usize) -> usize {
    let mut tokens = 0_usize;
    for (i, obs) in observations.iter().enumerate() {
        tokens = tokens.saturating_add(observation_tokens(obs));
        if i > 0 && tokens > budget {
            return i;
        }
    }
    observations.len()
}

fn within(observations: &[Observation], limit: usize) -> bool {
    let mut tokens = 0_usize;
    for obs in observations {
        tokens = tokens.saturating_add(observation_tokens(obs));
        if tokens > limit {
            return false;
        }
    }
    true
}

pub(crate) async fn backup_observation_log(layout: &WorkspaceLayout) {
    let obs_path = layout.observations_json();
    let backup_path = obs_path.with_extension("json.bak");
    if let Err(e) = tokio::fs::copy(&obs_path, &backup_path).await {
        tracing::warn!(error = %e, "failed to create observation log backup before reflection");
    } else {
        tracing::debug!(path = %backup_path.display(), "created observation log backup");
    }
}

fn with_minute_precision(obs: &Observation) -> Observation {
    let mut normalized = obs.clone();
    if let Some(ts) = normalized
        .timestamp
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
    {
        normalized.timestamp = ts;
    }
    normalized
}

pub(crate) async fn replace_span_with_compressed(
    layout: &WorkspaceLayout,
    committed_prefix: &[Observation],
    original_span: &[Observation],
    compressed_span: &[Observation],
) -> anyhow::Result<ObservationLog> {
    let obs_path = layout.observations_json();
    let current = load_observation_log(&obs_path).await?;
    let normalized_prefix: Vec<Observation> =
        committed_prefix.iter().map(with_minute_precision).collect();
    let Some(after_prefix) = current
        .observations
        .strip_prefix(normalized_prefix.as_slice())
    else {
        anyhow::bail!(
            "the observation log was rewritten while the reflector was compressing it; \
             leaving it unchanged"
        );
    };
    let Some(tail) = after_prefix.strip_prefix(original_span) else {
        anyhow::bail!(
            "the observation log was rewritten while the reflector was compressing it; \
             leaving it unchanged"
        );
    };

    let mut replacement = ObservationLog {
        observations: Vec::with_capacity(
            normalized_prefix.len() + compressed_span.len() + tail.len(),
        ),
    };
    replacement.observations.extend(normalized_prefix);
    replacement
        .observations
        .extend(compressed_span.iter().map(with_minute_precision));
    replacement.observations.extend_from_slice(tail);

    save_observation_log(&obs_path, &replacement).await?;

    tracing::info!(
        original_observations = current.observations.len(),
        compressed_observations = replacement.observations.len(),
        carried_over = tail.len(),
        "reflection chunk persisted"
    );

    Ok(replacement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_store::save_observation_log;
    use crate::testing::MockMemoryProvider;
    use crate::types::{Observation, Visibility};
    use async_trait::async_trait;
    use parse::parse_reflection_response;
    use residuum_inference::{
        CompletionOptions, InferenceError, InferenceProvider, InferenceResponse, Message,
        ToolDefinition,
    };
    use std::sync::Mutex;

    fn sample_observation(episode_id: &str) -> Observation {
        Observation {
            timestamp: chrono::Utc::now().naive_utc(),
            source_episodes: Some(episode_id.to_string()),
            visibility: Visibility::User,
            content: format!("observation from {episode_id}"),
            source: crate::types::SourceTag::main(),
        }
    }

    const COMPRESSED_RESPONSE: &str = r#"{
        "observations": [
            {"content": "workspace uses flat layout", "timestamp": "2026-02-21T14:30", "visibility": "user"},
            {"content": "identity files loaded at startup", "timestamp": "2026-02-21T14:31", "visibility": "user"}
        ]
    }"#;

    #[test]
    fn should_reflect_below_threshold() {
        let reflector = Reflector::new(
            Box::new(MockMemoryProvider::new(COMPRESSED_RESPONSE)),
            ReflectorConfig {
                threshold_tokens: 100_000,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        );

        let mut log = ObservationLog::new();
        log.observations.push(sample_observation("ep-001"));

        assert!(
            !reflector.should_reflect(&log),
            "small log should not trigger reflection"
        );
    }

    #[test]
    fn should_reflect_above_threshold() {
        let reflector = Reflector::new(
            Box::new(MockMemoryProvider::new(COMPRESSED_RESPONSE)),
            ReflectorConfig {
                threshold_tokens: 10,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        );

        let mut log = ObservationLog::new();
        log.observations.push(sample_observation("ep-001"));

        assert!(
            reflector.should_reflect(&log),
            "log exceeding threshold should trigger"
        );
    }

    #[test]
    fn should_reflect_measures_the_displayed_log() {
        let mut log = ObservationLog::new();
        for episode in ["ep-001", "ep-002", "ep-003", "ep-004"] {
            log.observations.push(sample_observation(episode));
        }

        let display_tokens = estimate_tokens(&log.display_formatted());
        let indented = serde_json::to_string_pretty(&log.observations).unwrap();
        assert!(
            estimate_tokens(&indented) > display_tokens + 1,
            "indented JSON must measure larger than the display text, or this test cannot tell them apart"
        );

        let reflector_at = |threshold_tokens| {
            Reflector::new(
                Box::new(MockMemoryProvider::new(COMPRESSED_RESPONSE)),
                ReflectorConfig {
                    threshold_tokens,
                    tz: chrono_tz::UTC,
                    role_overrides: None,
                },
            )
        };
        assert!(
            reflector_at(display_tokens).should_reflect(&log),
            "log at exactly its displayed size should trigger"
        );
        assert!(
            !reflector_at(display_tokens + 1).should_reflect(&log),
            "log one token under the threshold should not trigger, even though its indented JSON would"
        );
    }

    fn resp(content: &str) -> InferenceResponse {
        InferenceResponse::new(content.to_string(), Vec::new())
    }

    #[test]
    fn parse_reflection_converts_to_flat_observations() {
        let log = parse_reflection_response(&resp(COMPRESSED_RESPONSE), chrono_tz::UTC).unwrap();

        assert_eq!(log.observations.len(), 2, "should have two observations");
        assert_eq!(
            log.observations.first().map(|o| o.content.as_str()),
            Some("workspace uses flat layout"),
            "first observation content should match"
        );
        assert!(
            log.observations
                .first()
                .is_some_and(|o| o.source_episodes.is_none()),
            "reflector observations should have no source_episodes"
        );
    }

    #[test]
    fn parse_reflection_handles_code_fences() {
        let fenced = format!("```json\n{COMPRESSED_RESPONSE}\n```");
        let log = parse_reflection_response(&resp(&fenced), chrono_tz::UTC).unwrap();
        assert_eq!(
            log.observations.len(),
            2,
            "should parse despite code fences"
        );
    }

    #[test]
    fn parse_reflection_preserves_visibility() {
        let response = r#"[
            {"content": "background obs", "timestamp": "2026-02-21T03:00", "visibility": "background"},
            {"content": "user obs", "timestamp": "2026-02-21T14:30", "visibility": "user"}
        ]"#;
        let log = parse_reflection_response(&resp(response), chrono_tz::UTC).unwrap();

        assert_eq!(log.observations.len(), 2, "should have two observations");
        assert_eq!(
            log.observations.first().map(|o| &o.visibility),
            Some(&Visibility::Background),
            "background visibility should round-trip"
        );
        assert_eq!(
            log.observations.get(1).map(|o| &o.visibility),
            Some(&Visibility::User),
            "user visibility should round-trip"
        );
    }

    #[test]
    fn parse_reflection_preserves_timestamp() {
        let response = r#"[
            {"content": "an observation", "timestamp": "2026-02-21T14:30", "visibility": "user"}
        ]"#;
        let log = parse_reflection_response(&resp(response), chrono_tz::UTC).unwrap();
        let ts = log.observations.first().map(|o| o.timestamp).unwrap();
        assert_eq!(ts.format("%Y-%m-%dT%H:%M").to_string(), "2026-02-21T14:30");
    }

    #[test]
    fn parse_reflection_missing_timestamp_falls_back() {
        let response = r#"[
            {"content": "an observation", "visibility": "user"}
        ]"#;
        let log = parse_reflection_response(&resp(response), chrono_tz::UTC).unwrap();
        assert_eq!(
            log.observations.len(),
            1,
            "should parse observation despite missing timestamp"
        );
    }

    fn reflector_replying(response: &str) -> Reflector {
        Reflector::new(
            Box::new(MockMemoryProvider::new(response)),
            ReflectorConfig {
                threshold_tokens: 10,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        )
    }

    async fn layout_with_log(
        observations: Vec<Observation>,
    ) -> (tempfile::TempDir, WorkspaceLayout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        save_observation_log(
            &layout.observations_json(),
            &ObservationLog { observations },
        )
        .await
        .unwrap();
        (dir, layout)
    }

    #[tokio::test]
    async fn compress_records_its_model_call_as_reflector_usage() {
        let (_dir, layout) = layout_with_log(vec![sample_observation("ep-001")]).await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        let usage = residuum_inference::Usage {
            uncached_input_tokens: Some(40_000),
            output_tokens: Some(9_000),
            ..residuum_inference::Usage::default()
        };
        Reflector::new(
            Box::new(MockMemoryProvider::new(COMPRESSED_RESPONSE).with_usage(usage)),
            ReflectorConfig::default(),
        )
        .compress(&layout, &reflected)
        .await
        .unwrap();

        let records = UsageRecorder::new(&layout)
            .load(
                chrono::DateTime::<chrono::Utc>::MIN_UTC,
                chrono::DateTime::<chrono::Utc>::MAX_UTC,
                None,
            )
            .await
            .unwrap();
        assert_eq!(records.len(), 1, "one record for the one call");
        let record = records.first().unwrap();
        assert_eq!(record.component, UsageComponent::Reflector);
        assert_eq!(record.conversation, None);
        assert_eq!(record.model, "mock-memory");
        assert_eq!(record.usage, Some(usage));
    }

    #[tokio::test]
    async fn compress_and_replace_writes_the_compressed_log() {
        let (_dir, layout) = layout_with_log(vec![
            sample_observation("ep-001"),
            sample_observation("ep-002"),
        ])
        .await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();

        let compressed = reflector_replying(COMPRESSED_RESPONSE)
            .compress(&layout, &reflected)
            .await
            .unwrap();
        let result = replace_span_with_compressed(
            &layout,
            &[],
            &reflected.observations,
            &compressed.observations,
        )
        .await
        .unwrap();
        assert_eq!(
            result.observations.len(),
            2,
            "compressed log should have two observations"
        );

        let reloaded = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        assert_eq!(
            reloaded.observations, result.observations,
            "file should contain the compressed log"
        );
    }

    #[tokio::test]
    async fn replace_keeps_observations_appended_during_compression() {
        let (_dir, layout) = layout_with_log(vec![sample_observation("ep-001")]).await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        let compressed = reflector_replying(COMPRESSED_RESPONSE)
            .compress(&layout, &reflected)
            .await
            .unwrap();

        crate::log_store::append_observations(
            &layout.observations_json(),
            vec![sample_observation("ep-002")],
        )
        .await
        .unwrap();

        let result = replace_span_with_compressed(
            &layout,
            &[],
            &reflected.observations,
            &compressed.observations,
        )
        .await
        .unwrap();
        let contents: Vec<&str> = result
            .observations
            .iter()
            .map(|o| o.content.as_str())
            .collect();
        assert_eq!(
            contents,
            [
                "workspace uses flat layout",
                "identity files loaded at startup",
                "observation from ep-002",
            ],
            "the compressed log should be followed by what was appended meanwhile"
        );
        let reloaded = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        assert_eq!(reloaded.observations, result.observations);
    }

    #[tokio::test]
    async fn replace_refuses_a_log_rewritten_during_compression() {
        let (_dir, layout) = layout_with_log(vec![sample_observation("ep-001")]).await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        let compressed = reflector_replying(COMPRESSED_RESPONSE)
            .compress(&layout, &reflected)
            .await
            .unwrap();

        let rewritten = ObservationLog {
            observations: vec![sample_observation("ep-009")],
        };
        save_observation_log(&layout.observations_json(), &rewritten)
            .await
            .unwrap();

        let result = replace_span_with_compressed(
            &layout,
            &[],
            &reflected.observations,
            &compressed.observations,
        )
        .await;
        assert!(result.is_err(), "a rewritten log should not be replaced");
        let reloaded = load_observation_log(&layout.observations_json())
            .await
            .unwrap();
        assert_eq!(
            reloaded.observations.first().map(|o| o.content.as_str()),
            Some("observation from ep-009"),
            "the rewritten log should be left as it is"
        );
        assert_eq!(reloaded.observations.len(), 1);
    }

    #[test]
    fn parse_reflection_empty_array_yields_empty_log() {
        let log = parse_reflection_response(&resp("[]"), chrono_tz::UTC).unwrap();
        assert!(
            log.observations.is_empty(),
            "empty array should yield empty log"
        );
    }

    #[test]
    fn parse_reflection_malformed_object_errors() {
        let result = parse_reflection_response(&resp(r#"{"episodes": []}"#), chrono_tz::UTC);
        assert!(
            result.is_err(),
            "object without observations field should error"
        );
    }

    #[test]
    fn parse_reflection_bare_array_fallback() {
        let bare_array = r#"[
            {"content": "obs from bare array", "timestamp": "2026-02-21T14:30", "visibility": "user"}
        ]"#;
        let log = parse_reflection_response(&resp(bare_array), chrono_tz::UTC).unwrap();
        assert_eq!(
            log.observations.len(),
            1,
            "bare array fallback should parse"
        );
        assert_eq!(
            log.observations.first().map(|o| o.content.as_str()),
            Some("obs from bare array"),
            "content should match"
        );
    }

    #[tokio::test]
    async fn backup_saves_original_log() {
        let (_dir, layout) = layout_with_log(vec![
            sample_observation("ep-001"),
            sample_observation("ep-002"),
        ])
        .await;
        let original_content = tokio::fs::read_to_string(&layout.observations_json())
            .await
            .unwrap();

        backup_observation_log(&layout).await;

        let backup_path = layout.observations_json().with_extension("json.bak");
        let backup_content = tokio::fs::read_to_string(&backup_path).await.unwrap();
        assert_eq!(
            backup_content, original_content,
            "backup should contain original log"
        );
    }

    #[tokio::test]
    async fn compress_rejects_empty_llm_response() {
        let (_dir, layout) = layout_with_log(vec![sample_observation("ep-001")]).await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();

        let result = reflector_replying("[]").compress(&layout, &reflected).await;
        assert!(result.is_err(), "empty array response should error");
    }

    struct RecordingProvider {
        response: String,
        requests: Arc<Mutex<Vec<Vec<Message>>>>,
    }

    #[async_trait]
    impl InferenceProvider for RecordingProvider {
        async fn complete(
            &self,
            messages: &[Message],
            _tools: &[ToolDefinition],
            _options: &CompletionOptions,
        ) -> Result<InferenceResponse, InferenceError> {
            self.requests.lock().unwrap().push(messages.to_vec());
            Ok(InferenceResponse::new(self.response.clone(), vec![]))
        }

        fn model_name(&self) -> &'static str {
            "mock-recording"
        }
    }

    #[tokio::test]
    async fn compress_sends_observations_as_compact_json() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reflector = Reflector::new(
            Box::new(RecordingProvider {
                response: COMPRESSED_RESPONSE.to_string(),
                requests: Arc::clone(&requests),
            }),
            ReflectorConfig {
                threshold_tokens: 10,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        let log = ObservationLog {
            observations: vec![sample_observation("ep-001"), sample_observation("ep-002")],
        };

        reflector.compress(&layout, &log).await.unwrap();

        let sent = requests.lock().unwrap();
        let [messages] = sent.as_slice() else {
            panic!("expected one completion call, got {}", sent.len());
        };
        let user = messages.last().map_or("", |m| m.content.as_str());
        let compact = serde_json::to_string(&log.observations).unwrap();
        let indented = serde_json::to_string_pretty(&log.observations).unwrap();
        assert!(
            user.contains(&compact),
            "reflector should receive the observations as compact JSON"
        );
        assert!(
            !user.contains(&indented),
            "reflector should not receive indented JSON"
        );
    }

    #[test]
    fn update_config_changes_threshold() {
        let mut reflector = Reflector::new(
            Box::new(MockMemoryProvider::new(COMPRESSED_RESPONSE)),
            ReflectorConfig {
                threshold_tokens: 1000,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        );

        let mut log = ObservationLog::new();
        log.observations.push(sample_observation("ep-001"));
        assert!(!reflector.should_reflect(&log));

        reflector.update_config(ReflectorConfig {
            threshold_tokens: 10,
            tz: chrono_tz::US::Eastern,
            role_overrides: None,
        });

        assert!(reflector.should_reflect(&log));
    }

    #[tokio::test]
    async fn swap_provider_changes_model() {
        let (_dir, layout) = layout_with_log(vec![sample_observation("ep-001")]).await;
        let reflected = load_observation_log(&layout.observations_json())
            .await
            .unwrap();

        let mut reflector = reflector_replying(COMPRESSED_RESPONSE);
        let new_response = r#"{
            "observations": [
                {"content": "from new provider", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ]
        }"#;
        reflector.swap_provider(Box::new(MockMemoryProvider::new(new_response)));

        let result = reflector.compress(&layout, &reflected).await.unwrap();
        assert_eq!(
            result.observations.len(),
            1,
            "should have 1 observation from new provider"
        );
        assert_eq!(
            result.observations.first().map(|o| o.content.as_str()),
            Some("from new provider"),
            "content should come from new provider"
        );
    }

    fn sized_observation(id: &str, chars: usize) -> Observation {
        Observation {
            timestamp: chrono::Utc::now().naive_utc(),
            source_episodes: Some(id.to_string()),
            visibility: Visibility::User,
            content: format!("{id}: {}", "x".repeat(chars)),
            source: crate::types::SourceTag::main(),
        }
    }

    #[test]
    fn chunk_observations_splits_by_budget_and_absorbs_small_tail() {
        // Each observation is ~100 tokens (~400 chars).
        let obs: Vec<Observation> = (0..5)
            .map(|i| sized_observation(&format!("ep-{i}"), 380))
            .collect();
        let single_tokens = observation_tokens(obs.first().unwrap());

        // Budget fits 2 observations; 5 observations -> [2, 2, 1].
        // Tail of 1 is > budget/4 (since 100 > 50), so it stays its own chunk.
        let chunks = chunk_observations(&obs, single_tokens * 2);
        let lens: Vec<usize> = chunks.iter().map(|c| c.len()).collect();
        assert_eq!(lens, [2, 2, 1]);

        // Budget fits 4 observations; 5 observations -> tail of 1 is <= budget/4,
        // so it joins the first chunk instead of getting its own call.
        let chunks_with_small_tail = chunk_observations(&obs, single_tokens * 4);
        assert_eq!(chunks_with_small_tail.len(), 1);
        assert_eq!(chunks_with_small_tail.first().unwrap().len(), 5);
    }

    #[test]
    fn chunk_observations_gives_oversized_entry_its_own_chunk() {
        let obs = vec![
            sized_observation("ep-big", 1200),
            sized_observation("ep-normal", 200),
        ];
        let chunks = chunk_observations(&obs, 100);
        let lens: Vec<usize> = chunks.iter().map(|c| c.len()).collect();
        assert_eq!(lens, [1, 1]);
    }

    #[tokio::test]
    async fn compress_shrinking_halves_on_truncation_and_returns_both_halves() {
        let obs: Vec<Observation> = (0..4)
            .map(|i| sized_observation(&format!("ep-{i}"), 600))
            .collect();
        let (_dir, layout) = layout_with_log(obs.clone()).await;

        let first_half = r#"{"observations": [{"content": "first half", "timestamp": "2026-02-21T14:30", "visibility": "user"}]}"#;
        let second_half = r#"{"observations": [{"content": "second half", "timestamp": "2026-02-21T14:31", "visibility": "user"}]}"#;
        let provider = crate::testing::ScriptedMemoryProvider::new(second_half).with_script(vec![
            Ok("{\"observations\": [{\"content\": \"cut off".to_string()),
            Ok(first_half.to_string()),
            Ok(second_half.to_string()),
        ]);
        let prompts = provider.prompts();
        let reflector = Reflector::new(Box::new(provider), ReflectorConfig::default());

        let result = reflector.compress_shrinking(&layout, &obs).await;
        assert!(
            result.error.is_none(),
            "halving should recover from truncation"
        );
        assert_eq!(
            prompts.lock().unwrap().len(),
            3,
            "one truncated call followed by one call per half"
        );
        let [first_span, second_span] = result.spans.as_slice() else {
            panic!("expected 2 spans, got {}", result.spans.len());
        };
        assert_eq!(first_span.original.len(), 2);
        assert_eq!(first_span.compressed.first().unwrap().content, "first half");
        assert_eq!(second_span.original.len(), 2);
        assert_eq!(
            second_span.compressed.first().unwrap().content,
            "second half"
        );
    }

    #[tokio::test]
    async fn compress_shrinking_stops_at_minimum_size_and_keeps_earlier_spans() {
        // Two small observations (total well below MIN_SHRINK_TOKENS).
        let obs = vec![sample_observation("ep-1"), sample_observation("ep-2")];
        let (_dir, layout) = layout_with_log(obs.clone()).await;

        let provider = crate::testing::ScriptedMemoryProvider::new("")
            .with_script(vec![Ok("{\"observations\": [".to_string())]);
        let prompts = provider.prompts();
        let reflector = Reflector::new(Box::new(provider), ReflectorConfig::default());

        let result = reflector.compress_shrinking(&layout, &obs).await;
        assert!(
            result
                .error
                .as_ref()
                .is_some_and(|e| e.downcast_ref::<ReflectorTruncated>().is_some()),
            "tiny truncated request should fail with ReflectorTruncated without halving"
        );
        assert_eq!(prompts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn replace_span_with_compressed_preserves_prefix_and_concurrent_tail() {
        let obs = vec![
            sample_observation("ep-1"),
            sample_observation("ep-2"),
            sample_observation("ep-3"),
        ];
        let (_dir, layout) = layout_with_log(obs).await;
        let obs = load_observation_log(&layout.observations_json())
            .await
            .unwrap()
            .observations;

        let [o1, o2, _] = obs.as_slice() else {
            panic!("expected 3 observations");
        };

        // Commit chunk 1 ([ep-1]) -> [c1].
        let c1 = vec![sample_observation("c1")];
        let after_first = replace_span_with_compressed(&layout, &[], std::slice::from_ref(o1), &c1)
            .await
            .unwrap();
        assert_eq!(after_first.observations.len(), 3);

        // Concurrent append while chunk 2 is compressing.
        crate::log_store::append_observations(
            &layout.observations_json(),
            vec![sample_observation("ep-4")],
        )
        .await
        .unwrap();

        // Commit chunk 2 ([ep-2]) after committed_prefix [c1] -> [c2].
        let c2 = vec![sample_observation("c2")];
        let after_second =
            replace_span_with_compressed(&layout, &c1, std::slice::from_ref(o2), &c2)
                .await
                .unwrap();

        let contents: Vec<&str> = after_second
            .observations
            .iter()
            .map(|o| o.content.as_str())
            .collect();
        assert_eq!(
            contents,
            [
                "observation from c1",
                "observation from c2",
                "observation from ep-3",
                "observation from ep-4",
            ]
        );
    }
}
