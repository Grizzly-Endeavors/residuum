//! Observer: extracts observations and a narrative from recent messages via LLM.
//!
//! Runs synchronously after the agent completes a turn when the accumulated
//! recent message token count exceeds the configured threshold. Extraction
//! writes no memory — see [`Observer::extract`]; persisting the result as
//! an episode is [`crate::merge_writer::MemoryMergeWriter`]'s job.

mod parse;
mod prompt;

use std::sync::Arc;

use anyhow::Context;
use chrono::NaiveDateTime;
use chrono_tz::Tz;

use crate::recent_messages::RecentMessage;
use crate::types::Visibility;
pub use parse::ObserverTruncated;
use parse::parse_observer_response;
use prompt::{EXTRACTION_CONTENT_PROMPT, build_extraction_prompt, observer_response_schema};
use residuum_config::{
    DEFAULT_OBSERVER_COOLDOWN_SECS, DEFAULT_OBSERVER_FAILURE_ALERT_AFTER,
    DEFAULT_OBSERVER_FORCE_THRESHOLD, DEFAULT_OBSERVER_THRESHOLD, WorkspaceLayout,
};
use residuum_inference::{
    CompletionOptions, InferenceProvider, ResponseFormat, UsageComponent, UsageRecorder,
};

/// A single observation extracted from a conversation segment, before it is
/// assigned an episode id or written anywhere.
#[derive(Debug, Clone)]
pub struct ExtractedObservation {
    /// When the observed event happened, at minute precision.
    pub timestamp: NaiveDateTime,
    /// Whether the source turn was user-visible or a background turn.
    pub visibility: Visibility,
    /// The observation content as a single concise sentence.
    pub content: String,
}

/// Output of a pure extraction pass: observations and a narrative, plus the
/// plain messages that were extracted from. Carries no side effects — nothing
/// is written to disk, no episode id is allocated. Persisting an extraction
/// (episode id allocation, transcript/observation/index writes, embedding,
/// and the reflector check) is the memory merge writer's job.
pub struct Extraction {
    /// Narrative summary of the conversation at the time of extraction.
    pub narrative: Option<String>,
    /// The extracted observations.
    pub observations: Vec<ExtractedObservation>,
    /// The messages the extraction was run over (with their timestamp and
    /// visibility metadata intact), for the merge writer to persist as an
    /// episode transcript and interaction-pair chunks.
    pub messages: Vec<RecentMessage>,
}

/// What the observer thinks should happen after checking token thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserveAction {
    /// Token count is below the soft threshold — do nothing.
    None,
    /// Token count is at or above the soft threshold — start or reset the cooldown timer.
    StartCooldown,
    /// Token count is at or above the force threshold — observe immediately.
    ForceNow,
}

/// Observer configuration.
#[derive(Debug, Clone)]
pub struct ObserverConfig {
    /// Minimum estimated tokens in recent messages before observation triggers.
    pub threshold_tokens: usize,
    /// Cooldown period in seconds after the soft threshold is crossed.
    pub cooldown_secs: u64,
    /// Token threshold that forces immediate observation (bypasses cooldown).
    pub force_threshold_tokens: usize,
    /// Consecutive automatic failures after which [`Observer::claim_failure_alarm`] fires.
    pub failure_alert_after: u32,
    /// Timezone used for timestamps in observations.
    pub tz: Tz,
    /// Per-role overrides for temperature and thinking.
    pub role_overrides: Option<residuum_config::RoleOverrides>,
}

impl Default for ObserverConfig {
    fn default() -> Self {
        Self {
            threshold_tokens: DEFAULT_OBSERVER_THRESHOLD,
            cooldown_secs: DEFAULT_OBSERVER_COOLDOWN_SECS,
            force_threshold_tokens: DEFAULT_OBSERVER_FORCE_THRESHOLD,
            failure_alert_after: DEFAULT_OBSERVER_FAILURE_ALERT_AFTER,
            tz: chrono_tz::UTC,
            role_overrides: None,
        }
    }
}

/// Provider and config, guarded together so a config/provider reload never
/// observes a torn combination of the two.
struct ObserverInner {
    provider: Arc<dyn InferenceProvider>,
    config: ObserverConfig,
}

/// The observer extracts structured episodes from recent messages.
///
/// Provider and config live behind a lock, not owned directly, so `Observer`
/// can be shared (`Arc<Observer>`) with the background post-turn worker —
/// in the gateway's `post_turn` — while a config reload on the main loop
/// can still swap them in place. `extract` only ever holds the lock briefly,
/// to clone out an `Arc` and a couple of `Copy`/cheap-`Clone` fields, never
/// across the LLM call itself.
pub struct Observer {
    inner: std::sync::RwLock<ObserverInner>,
    /// Backs off the automatic extract trigger (threshold crossings) after a
    /// failure, instead of re-attempting — and re-spending, since this is an
    /// LLM call — on every later threshold crossing while recent messages
    /// keep accumulating unobserved. Manual observes (`observe --force`)
    /// bypass this deliberately and always attempt.
    automatic_failure: residuum_core::util::BackoffTracker,
}

impl Observer {
    /// Create a new observer with the given provider and config.
    #[must_use]
    pub fn new(provider: Box<dyn InferenceProvider>, config: ObserverConfig) -> Self {
        Self {
            inner: std::sync::RwLock::new(ObserverInner {
                provider: Arc::from(provider),
                config,
            }),
            automatic_failure: residuum_core::util::BackoffTracker::new(),
        }
    }

    /// Create a disabled observer that never triggers.
    ///
    /// Uses a `NullProvider` and `usize::MAX` thresholds so observation
    /// never fires. Used when memory subsystem initialization fails.
    #[must_use]
    pub fn disabled(tz: Tz) -> Self {
        Self {
            inner: std::sync::RwLock::new(ObserverInner {
                provider: Arc::new(residuum_inference::NullProvider),
                config: ObserverConfig {
                    threshold_tokens: usize::MAX,
                    cooldown_secs: u64::MAX,
                    force_threshold_tokens: usize::MAX,
                    failure_alert_after: DEFAULT_OBSERVER_FAILURE_ALERT_AFTER,
                    tz,
                    role_overrides: None,
                },
            }),
            automatic_failure: residuum_core::util::BackoffTracker::new(),
        }
    }

    fn read_inner(&self) -> std::sync::RwLockReadGuard<'_, ObserverInner> {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_inner(&self) -> std::sync::RwLockWriteGuard<'_, ObserverInner> {
        self.inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The configured cooldown period in seconds.
    #[must_use]
    pub fn cooldown_secs(&self) -> u64 {
        self.read_inner().config.cooldown_secs
    }

    /// The soft observation threshold in tokens.
    #[must_use]
    pub fn threshold_tokens(&self) -> usize {
        self.read_inner().config.threshold_tokens
    }

    /// The force observation threshold in tokens (bypasses cooldown).
    #[must_use]
    pub fn force_threshold_tokens(&self) -> usize {
        self.read_inner().config.force_threshold_tokens
    }

    /// The configured timezone.
    #[must_use]
    pub fn timezone(&self) -> Tz {
        self.read_inner().config.tz
    }

    /// Tracks consecutive failures of the *automatic* extract trigger
    /// (threshold crossings), for backing off retries and telling the user
    /// once when a failure streak starts or clears. A manually forced
    /// observe doesn't consult this — it always attempts.
    #[must_use]
    pub fn automatic_failure_tracker(&self) -> &residuum_core::util::BackoffTracker {
        &self.automatic_failure
    }

    /// Replace the observer's configuration (e.g. after a config reload).
    pub fn update_config(&self, config: ObserverConfig) {
        let mut inner = self.write_inner();
        tracing::debug!(
            old_threshold = inner.config.threshold_tokens,
            new_threshold = config.threshold_tokens,
            old_cooldown_secs = inner.config.cooldown_secs,
            new_cooldown_secs = config.cooldown_secs,
            old_force_threshold = inner.config.force_threshold_tokens,
            new_force_threshold = config.force_threshold_tokens,
            "updating observer config"
        );
        inner.config = config;
    }

    /// Replace the model provider (e.g. after a provider config change).
    pub fn swap_provider(&self, provider: Box<dyn InferenceProvider>) {
        tracing::debug!("swapping observer model provider");
        self.write_inner().provider = Arc::from(provider);
        self.automatic_failure.clear_backoff_wait();
    }

    /// Replace this observer's provider and configuration in place from
    /// `other`, and clear any active failure-backoff wait so the next
    /// automatic attempt can run immediately against the reloaded provider
    /// while preserving streak state for recovery notices.
    pub fn replace_from(&self, other: Self) {
        tracing::debug!("replacing observer provider and config in place");
        let new_inner = other
            .inner
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *self.write_inner() = new_inner;
        self.automatic_failure.clear_backoff_wait();
    }

    /// Check token thresholds and return the appropriate action.
    ///
    /// Returns `ForceNow` if tokens >= force threshold, `StartCooldown` if
    /// tokens >= soft threshold, or `None` if below both.
    #[must_use]
    pub fn check_thresholds(&self, recent_messages: &[RecentMessage]) -> ObserveAction {
        let tokens = estimate_recent_tokens(recent_messages);
        let inner = self.read_inner();
        if tokens >= inner.config.force_threshold_tokens {
            ObserveAction::ForceNow
        } else if tokens >= inner.config.threshold_tokens {
            ObserveAction::StartCooldown
        } else {
            ObserveAction::None
        }
    }

    /// Claim the one failure alarm of the current automatic failure streak,
    /// if one is due: either `failure_alert_after` failures in a row, or
    /// `recent_messages` past the force threshold while the retry backoff is
    /// holding observation off (the buffer is outgrowing what the observer is
    /// willing to process). `None` when nothing is due or the streak already
    /// alarmed.
    #[must_use]
    pub fn claim_failure_alarm(&self, recent_messages: &[RecentMessage]) -> Option<FailureAlarm> {
        let tracker = &self.automatic_failure;
        let failures = tracker.consecutive_failures();
        let (alert_after, force_threshold) = {
            let inner = self.read_inner();
            (
                inner.config.failure_alert_after,
                inner.config.force_threshold_tokens,
            )
        };
        let buffer_tokens = estimate_recent_tokens(recent_messages);
        let backing_off = tracker.gate() == residuum_core::util::RetryGate::Skip;
        let due = failure_alarm_due(
            failures,
            alert_after,
            buffer_tokens,
            force_threshold,
            backing_off,
        );
        tracker.claim_alarm(due).then_some(FailureAlarm {
            consecutive_failures: failures,
            buffer_tokens,
            force_threshold_tokens: force_threshold,
        })
    }

    /// Extract observations and a narrative from recent messages.
    ///
    /// No memory is written: persisting the result — allocating an episode
    /// id, writing the transcript and observation archives, indexing,
    /// embedding, and checking the reflector — is the memory merge writer's
    /// job, so that all persistence (main agent and session runs alike) is
    /// serialized through one writer. The model call's usage is recorded in
    /// the workspace at `layout`, under `conversation` (the session run the
    /// messages came from, `None` for the main agent's own).
    ///
    /// # Errors
    /// Returns an error if the LLM call fails or its response cannot be parsed.
    #[tracing::instrument(skip_all, fields(operation = "extract", message_count = recent_messages.len()))]
    pub async fn extract(
        &self,
        recent_messages: &[RecentMessage],
        layout: &WorkspaceLayout,
        conversation: Option<&str>,
    ) -> anyhow::Result<Extraction> {
        if recent_messages.is_empty() {
            anyhow::bail!("no recent messages to extract from");
        }

        // Load content guidance from disk, falling back to embedded constant.
        let content_guidance = match tokio::fs::read_to_string(layout.observer_md()).await {
            Ok(s) if !s.trim().is_empty() => s,
            Ok(_) => EXTRACTION_CONTENT_PROMPT.to_string(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                EXTRACTION_CONTENT_PROMPT.to_string()
            }
            Err(e) => {
                tracing::warn!(path = %layout.observer_md().display(), error = %e, "failed to read observer guidance, using default");
                EXTRACTION_CONTENT_PROMPT.to_string()
            }
        };

        // Build extraction prompt using full RecentMessage metadata (timestamps,
        // tool calls) so the observer LLM has complete context.
        let extraction_messages = build_extraction_prompt(recent_messages, &content_guidance);

        // Snapshot the provider (a cheap `Arc` clone) and the config fields
        // this call needs, then drop the lock before the LLM call below —
        // held only briefly, never across the `.await`, so a concurrent
        // config reload is never blocked on an in-flight extraction.
        let (provider, role_overrides, tz) = {
            let inner = self.read_inner();
            (
                Arc::clone(&inner.provider),
                inner.config.role_overrides.clone(),
                inner.config.tz,
            )
        };

        // Call the model with structured output, applying per-role overrides
        let ov = role_overrides.as_ref();
        let options = CompletionOptions {
            temperature: ov.and_then(|o| o.temperature),
            thinking: ov.and_then(|o| o.thinking.clone()),
            response_format: ResponseFormat::JsonSchema {
                name: "observer_extraction".to_string(),
                schema: observer_response_schema(),
            },
            ..CompletionOptions::default()
        };
        let result = provider.complete(&extraction_messages, &[], &options).await;
        UsageRecorder::new(layout)
            .record_call(&UsageComponent::Observer, conversation, &*provider, &result)
            .await;
        let response = result.context("observer LLM call failed")?;

        // Parse the response into extraction results and optional narrative.
        let parsed = parse_observer_response(&response, tz)?;

        let messages: Vec<RecentMessage> = recent_messages.to_vec();
        let observations = parsed
            .extractions
            .into_iter()
            .map(|e| ExtractedObservation {
                timestamp: e.timestamp,
                visibility: e.visibility,
                content: e.content,
            })
            .collect();

        Ok(Extraction {
            narrative: parsed.narrative,
            observations,
            messages,
        })
    }

    /// [`Self::extract`] over `recent_messages`, halving the request and
    /// retrying whenever the model's answer comes back cut off (see
    /// [`ObserverTruncated`]) — an output that ran out of room, which a
    /// smaller request makes less likely. Halving stops at a single message
    /// or at [`MIN_SHRINK_TOKENS`] of extraction text, whichever comes first.
    ///
    /// The extractions come back in message order, each over its own span,
    /// and together cover a prefix of `recent_messages`. When a piece fails
    /// for any other reason, or is still cut off at the minimum size, `error`
    /// is set and the messages past that prefix are not covered. Callers
    /// persist `extractions` before acting on the error, so work already done
    /// isn't redone.
    pub async fn extract_shrinking(
        &self,
        recent_messages: &[RecentMessage],
        layout: &WorkspaceLayout,
        conversation: Option<&str>,
    ) -> ShrinkingExtraction {
        let mut extractions = Vec::new();
        let mut pending: std::collections::VecDeque<&[RecentMessage]> =
            std::collections::VecDeque::from([recent_messages]);
        while let Some(span) = pending.pop_front() {
            match self.extract(span, layout, conversation).await {
                Ok(extraction) => extractions.push(extraction),
                Err(e) if e.downcast_ref::<ObserverTruncated>().is_some() => {
                    let tokens: usize = span.iter().map(extraction_tokens).sum();
                    if span.len() < 2 || tokens <= MIN_SHRINK_TOKENS {
                        return ShrinkingExtraction {
                            extractions,
                            error: Some(e),
                        };
                    }
                    let (first, second) = span.split_at(span.len() / 2);
                    tracing::warn!(
                        messages = span.len(),
                        first = first.len(),
                        second = second.len(),
                        "observer response was cut off, retrying as two smaller requests"
                    );
                    pending.push_front(second);
                    pending.push_front(first);
                }
                Err(e) => {
                    return ShrinkingExtraction {
                        extractions,
                        error: Some(e),
                    };
                }
            }
        }
        ShrinkingExtraction {
            extractions,
            error: None,
        }
    }
}

/// The state of an observer failure streak when it raised its alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureAlarm {
    /// Automatic observer failures in a row.
    pub consecutive_failures: u32,
    /// Estimated tokens waiting unobserved in the recent-messages buffer.
    pub buffer_tokens: usize,
    /// The force threshold the buffer is measured against.
    pub force_threshold_tokens: usize,
}

/// Whether a failing observer has failed enough to raise its alarm:
/// `failures` has reached `alert_after`, or the unobserved buffer is past the
/// force threshold while the retry backoff keeps the observer from running.
/// Never before the first failure.
#[must_use]
pub fn failure_alarm_due(
    failures: u32,
    alert_after: u32,
    buffer_tokens: usize,
    force_threshold: usize,
    backing_off: bool,
) -> bool {
    failures > 0 && (failures >= alert_after || (backing_off && buffer_tokens >= force_threshold))
}

/// Extraction text below which [`Observer::extract_shrinking`] stops halving:
/// a request this small that still gets a cut-off answer won't be fixed by
/// being smaller.
const MIN_SHRINK_TOKENS: usize = 500;

/// What [`Observer::extract_shrinking`] got through.
pub struct ShrinkingExtraction {
    /// Extractions over consecutive spans from the start of the request, in
    /// message order.
    pub extractions: Vec<Extraction>,
    /// Why the messages past `extractions` were not extracted, if any.
    pub error: Option<anyhow::Error>,
}

/// Estimate the total token count of recent messages.
fn estimate_recent_tokens(recent_messages: &[RecentMessage]) -> usize {
    recent_messages
        .iter()
        .map(|rm| crate::tokens::estimate_single_message(&rm.message))
        .sum()
}

/// Estimated tokens one message adds to an extraction request: its rendered
/// transcript entry, the same text [`Observer::extract`] sends. Reasoning
/// text and images are not sent, so they are not counted.
#[must_use]
pub fn extraction_tokens(rm: &RecentMessage) -> usize {
    crate::tokens::estimate_tokens(&prompt::format_recent_message(rm))
}

/// Split `messages` into consecutive chunks whose extraction tokens (see
/// [`extraction_tokens`]) stay within `budget`, so each chunk's observer
/// request stays near the budget. A single message larger than `budget` gets
/// a chunk of its own, since a message is never split or dropped. A
/// remainder of at most a quarter of the budget joins the chunk before it:
/// on its own it would cost an observer call, with the extraction prompt, for
/// a fragment.
#[must_use]
pub fn chunk_within(messages: &[RecentMessage], budget: usize) -> Vec<&[RecentMessage]> {
    let mut chunks = Vec::new();
    let mut rest = messages;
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

/// How many leading messages of `messages` fit within `budget` extraction
/// tokens. Always at least one, so a message over the budget still makes
/// progress.
fn fitting_len(messages: &[RecentMessage], budget: usize) -> usize {
    let mut tokens = 0_usize;
    for (i, rm) in messages.iter().enumerate() {
        tokens = tokens.saturating_add(extraction_tokens(rm));
        if i > 0 && tokens > budget {
            return i;
        }
    }
    messages.len()
}

/// Whether `messages` together come to at most `limit` extraction tokens.
fn within(messages: &[RecentMessage], limit: usize) -> bool {
    let mut tokens = 0_usize;
    for rm in messages {
        tokens = tokens.saturating_add(extraction_tokens(rm));
        if tokens > limit {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recent_messages::RecentMessage;
    use crate::testing::MockMemoryProvider;
    use crate::types::Visibility;
    use parse::{parse_extraction_items, parse_observer_response};
    use prompt::{
        EXTRACTION_CONTENT_PROMPT, EXTRACTION_FORMAT_SPEC, build_extraction_prompt,
        format_recent_message,
    };
    use residuum_inference::{InferenceResponse, Message, Role};

    const SAMPLE_RESPONSE: &str = r#"{
        "observations": [
            {"content": "workspace uses a flat directory layout", "timestamp": "2026-02-21T14:30", "visibility": "user"},
            {"content": "identity files are loaded at startup", "timestamp": "2026-02-21T14:31", "visibility": "user"}
        ],
        "narrative": ""
    }"#;

    fn make_recent_messages(count: usize) -> Vec<RecentMessage> {
        (0..count)
            .map(|i| RecentMessage {
                message: Message::user(format!(
                    "message {i} with enough content to contribute to token count - {}",
                    "a".repeat(100)
                )),
                timestamp: chrono::Utc::now().naive_utc(),
                visibility: Visibility::User,
                turn_id: None,
            })
            .collect()
    }

    #[test]
    fn parse_observer_response_typed_object_format() {
        let response = InferenceResponse::new(SAMPLE_RESPONSE.to_string(), vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 2, "should have 2 extractions");
        assert_eq!(
            parsed.extractions.first().map(|e| e.content.as_str()),
            Some("workspace uses a flat directory layout"),
            "first extraction content should match"
        );
        assert_eq!(
            parsed.extractions.get(1).map(|e| e.content.as_str()),
            Some("identity files are loaded at startup"),
            "second extraction content should match"
        );
        assert!(parsed.narrative.is_none(), "empty narrative should be None");
    }

    #[test]
    fn parse_observer_response_legacy_array_format() {
        let bare_array = r#"[
            {"content": "workspace uses a flat directory layout", "timestamp": "2026-02-21T14:30", "visibility": "user"},
            {"content": "identity files are loaded at startup", "timestamp": "2026-02-21T14:31", "visibility": "user"}
        ]"#;
        let response = InferenceResponse::new(bare_array.to_string(), vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 2, "should have 2 extractions");
        assert!(
            parsed.narrative.is_none(),
            "legacy format should have no narrative"
        );
    }

    #[test]
    fn parse_observer_response_new_format() {
        let json = r#"{
            "observations": [
                {"content": "user prefers Rust", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ],
            "narrative": "We were discussing language preferences."
        }"#;
        let response = InferenceResponse::new(json.to_string(), vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 1, "should have 1 extraction");
        assert_eq!(
            parsed.narrative.as_deref(),
            Some("We were discussing language preferences."),
            "narrative should be extracted"
        );
    }

    #[test]
    fn parse_observer_response_narrative_missing() {
        let json = r#"{
            "observations": [
                {"content": "user prefers Rust", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ]
        }"#;
        let response = InferenceResponse::new(json.to_string(), vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 1, "should have 1 extraction");
        assert!(
            parsed.narrative.is_none(),
            "missing narrative should be None"
        );
    }

    #[test]
    fn parse_observer_response_with_code_fences() {
        let fenced = format!("```json\n{SAMPLE_RESPONSE}\n```");
        let response = InferenceResponse::new(fenced, vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 2, "should parse despite fences");
    }

    #[test]
    fn parse_observer_response_empty_narrative_is_none() {
        let json = r#"{
            "observations": [
                {"content": "user prefers Rust", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ],
            "narrative": ""
        }"#;
        let response = InferenceResponse::new(json.to_string(), vec![]);
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();

        assert_eq!(parsed.extractions.len(), 1, "should have 1 extraction");
        assert!(
            parsed.narrative.is_none(),
            "empty narrative string should be None"
        );
    }

    #[test]
    fn parse_observer_response_invalid_json_errors() {
        let response = InferenceResponse::new("not json at all".to_string(), vec![]);
        let result = parse_observer_response(&response, chrono_tz::UTC);
        assert!(result.is_err(), "invalid JSON should error");
    }

    #[test]
    fn parse_observer_response_empty_array_errors() {
        let response = InferenceResponse::new("[]".to_string(), vec![]);
        let result = parse_observer_response(&response, chrono_tz::UTC);
        assert!(result.is_err(), "empty array should error");
    }

    #[test]
    fn parse_observer_response_timestamp_minute_precision() {
        let response = InferenceResponse::new(
            r#"[{"content": "test obs", "timestamp": "2026-02-21T14:30", "visibility": "user"}]"#
                .to_string(),
            vec![],
        );
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();
        let ts = parsed.extractions.first().unwrap().timestamp;
        assert_eq!(ts.format("%Y-%m-%dT%H:%M").to_string(), "2026-02-21T14:30");
    }

    #[test]
    fn parse_observer_response_background_visibility() {
        let response = InferenceResponse::new(
            r#"[{"content": "cron job ran", "timestamp": "2026-02-21T03:00", "visibility": "background"}]"#
                .to_string(),
            vec![],
        );
        let parsed = parse_observer_response(&response, chrono_tz::UTC).unwrap();
        assert_eq!(
            parsed.extractions.first().map(|e| &e.visibility),
            Some(&Visibility::Background),
            "background visibility should be parsed"
        );
    }

    #[test]
    fn should_observe_below_threshold() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 1000,
                ..ObserverConfig::default()
            },
        );
        let messages = make_recent_messages(2);

        assert!(
            observer.check_thresholds(&messages) == ObserveAction::None,
            "should not observe below threshold"
        );
    }

    #[test]
    fn should_observe_above_threshold() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                force_threshold_tokens: 100_000,
                ..ObserverConfig::default()
            },
        );
        let messages = make_recent_messages(5);

        assert_eq!(
            observer.check_thresholds(&messages),
            ObserveAction::StartCooldown,
            "should start cooldown above soft threshold but below force threshold"
        );
    }

    #[test]
    fn check_thresholds_below_soft() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 100_000,
                force_threshold_tokens: 200_000,
                ..ObserverConfig::default()
            },
        );
        let messages = make_recent_messages(2);
        assert_eq!(
            observer.check_thresholds(&messages),
            ObserveAction::None,
            "below soft threshold should return None"
        );
    }

    #[test]
    fn check_thresholds_between_soft_and_force() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                force_threshold_tokens: 100_000,
                ..ObserverConfig::default()
            },
        );
        let messages = make_recent_messages(5);
        assert_eq!(
            observer.check_thresholds(&messages),
            ObserveAction::StartCooldown,
            "between soft and force should return StartCooldown"
        );
    }

    #[test]
    fn check_thresholds_above_force() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                force_threshold_tokens: 10,
                ..ObserverConfig::default()
            },
        );
        let messages = make_recent_messages(5);
        assert_eq!(
            observer.check_thresholds(&messages),
            ObserveAction::ForceNow,
            "above force threshold should return ForceNow"
        );
    }

    #[test]
    fn an_empty_or_cut_off_response_is_reported_as_truncated() {
        for cut in ["", "  \n", r#"{"observations": [{"content": "a", "timest"#] {
            let response = InferenceResponse::new(cut.to_string(), vec![]);
            let Err(e) = parse_observer_response(&response, chrono_tz::UTC) else {
                panic!("{cut:?} must not parse");
            };
            assert!(
                e.downcast_ref::<ObserverTruncated>().is_some(),
                "{cut:?} must read as truncated, got: {e}"
            );
        }
    }

    #[test]
    fn a_malformed_response_is_not_reported_as_truncated() {
        let response = InferenceResponse::new(r#"{"observations": nope}"#.to_string(), vec![]);
        let Err(e) = parse_observer_response(&response, chrono_tz::UTC) else {
            panic!("malformed JSON must not parse");
        };
        assert!(e.downcast_ref::<ObserverTruncated>().is_none(), "got: {e}");
    }

    /// An observer over `provider` and a layout for it, kept alive by `_dir`.
    fn scripted_observer(
        replies: Vec<Result<String, String>>,
    ) -> (
        Observer,
        crate::testing::RecordedPrompts,
        WorkspaceLayout,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        let provider =
            crate::testing::ScriptedMemoryProvider::new(SAMPLE_RESPONSE).with_script(replies);
        let prompts = provider.prompts();
        let observer = Observer::new(Box::new(provider), ObserverConfig::default());
        (observer, prompts, layout, dir)
    }

    #[tokio::test]
    async fn a_truncated_response_halves_the_request_and_retries() {
        let (observer, prompts, layout, _dir) = scripted_observer(vec![Ok(String::new())]);
        let messages = make_recent_messages(16);

        let shrunk = observer.extract_shrinking(&messages, &layout, None).await;

        assert!(shrunk.error.is_none(), "both halves answer");
        let covered: Vec<usize> = shrunk
            .extractions
            .iter()
            .map(|e| e.messages.len())
            .collect();
        assert_eq!(covered, vec![8, 8], "the halves cover the request in order");
        assert_eq!(
            prompts.lock().unwrap().len(),
            3,
            "the cut-off call plus one call per half"
        );
    }

    #[tokio::test]
    async fn a_failure_that_is_not_truncation_is_not_retried_smaller() {
        let (observer, prompts, layout, _dir) = scripted_observer(vec![Err("boom".to_string())]);
        let messages = make_recent_messages(16);

        let shrunk = observer.extract_shrinking(&messages, &layout, None).await;

        assert!(shrunk.extractions.is_empty());
        assert!(shrunk.error.is_some());
        assert_eq!(prompts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn work_done_before_a_later_half_fails_is_returned() {
        let (observer, _prompts, layout, _dir) = scripted_observer(vec![
            Ok(String::new()),
            Ok(SAMPLE_RESPONSE.to_string()),
            Err("boom".to_string()),
        ]);
        let messages = make_recent_messages(16);

        let shrunk = observer.extract_shrinking(&messages, &layout, None).await;

        assert_eq!(
            shrunk.extractions.len(),
            1,
            "the first half's extraction is kept"
        );
        assert_eq!(
            shrunk.extractions.first().map(|e| e.messages.len()),
            Some(8)
        );
        assert!(
            shrunk.error.is_some(),
            "the second half's failure is reported"
        );
    }

    #[tokio::test]
    async fn shrinking_stops_at_the_minimum_size_and_reports_the_truncation() {
        let (observer, prompts, layout, _dir) = scripted_observer(
            std::iter::repeat_with(|| Ok(String::new()))
                .take(32)
                .collect(),
        );
        let messages = make_recent_messages(16);

        let shrunk = observer.extract_shrinking(&messages, &layout, None).await;

        assert!(shrunk.extractions.is_empty());
        assert!(
            shrunk
                .error
                .is_some_and(|e| e.downcast_ref::<ObserverTruncated>().is_some()),
            "a request that stays cut off at the minimum size ends as a truncation error"
        );
        let calls = prompts.lock().unwrap().len();
        assert!(
            (2..16).contains(&calls),
            "halving stopped before one call per message, got {calls}"
        );
    }

    #[test]
    fn failure_alarm_is_due_after_n_failures_or_when_the_buffer_outgrows_the_backoff() {
        // (failures, alert_after, buffer, force, backing_off, due)
        let cases = [
            (0, 3, 999, 100, true, false),
            (1, 3, 50, 100, true, false),
            (2, 3, 50, 100, true, false),
            (3, 3, 50, 100, true, true),
            (7, 3, 50, 100, false, true),
            (1, 3, 100, 100, true, true),
            (1, 3, 100, 100, false, false),
            (1, 1, 0, 100, false, true),
        ];
        for (failures, after, buffer, force, backing_off, due) in cases {
            assert_eq!(
                failure_alarm_due(failures, after, buffer, force, backing_off),
                due,
                "failures={failures} after={after} buffer={buffer} force={force} backing_off={backing_off}"
            );
        }
    }

    #[test]
    fn the_observer_alarms_once_per_failure_streak() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                failure_alert_after: 2,
                ..ObserverConfig::default()
            },
        );
        let tracker = observer.automatic_failure_tracker();
        let messages = make_recent_messages(1);

        tracker.record_failure();
        assert_eq!(observer.claim_failure_alarm(&messages), None);
        tracker.record_failure();
        let alarm = observer.claim_failure_alarm(&messages).unwrap();
        assert_eq!(alarm.consecutive_failures, 2);
        assert_eq!(
            observer.claim_failure_alarm(&messages),
            None,
            "the same streak does not alarm twice"
        );

        tracker.record_success();
        tracker.record_failure();
        tracker.record_failure();
        assert!(
            observer.claim_failure_alarm(&messages).is_some(),
            "a later streak alarms again"
        );
    }

    #[test]
    fn a_buffer_past_the_force_threshold_alarms_on_the_first_failure() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                force_threshold_tokens: 10,
                ..ObserverConfig::default()
            },
        );
        observer.automatic_failure_tracker().record_failure();

        let alarm = observer
            .claim_failure_alarm(&make_recent_messages(5))
            .unwrap();
        assert_eq!(alarm.consecutive_failures, 1);
        assert!(alarm.buffer_tokens >= alarm.force_threshold_tokens);
    }

    #[tokio::test]
    async fn extract_returns_observations_and_messages_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());

        tokio::fs::create_dir_all(layout.episodes_dir())
            .await
            .unwrap();
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();

        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                ..ObserverConfig::default()
            },
        );

        let messages = make_recent_messages(5);
        let result = observer.extract(&messages, &layout, None).await.unwrap();

        assert_eq!(
            result.observations.len(),
            2,
            "SAMPLE_RESPONSE has 2 observations"
        );
        assert_eq!(
            result.messages.len(),
            5,
            "extraction should carry the plain messages for the caller to persist"
        );
        assert!(
            !layout.episodes_dir().exists()
                || std::fs::read_dir(layout.episodes_dir())
                    .map_or(true, |mut d| d.next().is_none()),
            "extraction alone must not write any episode files — that's the merge writer's job"
        );
    }

    #[tokio::test]
    async fn extract_records_its_model_call_as_observer_usage() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        let usage = residuum_inference::Usage {
            uncached_input_tokens: Some(900),
            output_tokens: Some(60),
            ..residuum_inference::Usage::default()
        };
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE).with_usage(usage)),
            ObserverConfig::default(),
        );

        observer
            .extract(&make_recent_messages(3), &layout, Some("run-7"))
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
        assert_eq!(record.component, UsageComponent::Observer);
        assert_eq!(record.conversation.as_deref(), Some("run-7"));
        assert_eq!(record.model, "mock-memory");
        assert_eq!(record.usage, Some(usage));
    }

    #[test]
    fn extraction_prompt_includes_messages() {
        let recent_messages = vec![RecentMessage {
            message: Message::user("test content"),
            timestamp: chrono::Utc::now().naive_utc(),
            visibility: Visibility::User,
            turn_id: None,
        }];

        let prompt = build_extraction_prompt(&recent_messages, EXTRACTION_CONTENT_PROMPT);
        assert_eq!(prompt.len(), 2, "should have system + user message");
        assert_eq!(
            prompt.first().map(|m| m.role),
            Some(Role::System),
            "first should be system"
        );

        let system_content = prompt.first().map_or("", |m| m.content.as_str());
        assert!(
            system_content.contains(EXTRACTION_FORMAT_SPEC),
            "system prompt should always include format spec"
        );

        let user_content = prompt.get(1).map_or("", |m| m.content.as_str());
        assert!(
            user_content.contains("test content"),
            "should include message content"
        );
    }

    #[test]
    fn format_recent_message_includes_tool_calls() {
        use residuum_inference::ToolCall;

        let rm = RecentMessage {
            message: Message::assistant(
                String::new(),
                Some(vec![ToolCall {
                    id: "call_abc".to_string(),
                    name: "read_file".to_string(),
                    arguments: serde_json::json!({"path": "src/main.rs"}),
                    server: None,
                }]),
            ),
            timestamp: chrono::Utc::now().naive_utc(),
            visibility: Visibility::User,
            turn_id: None,
        };

        let formatted = format_recent_message(&rm);
        assert!(formatted.contains("read_file"), "should include tool name");
        assert!(
            formatted.contains("call_abc"),
            "should include tool call id"
        );
        assert!(
            formatted.contains("src/main.rs"),
            "should include arguments"
        );
    }

    #[test]
    fn format_recent_message_includes_tool_call_id() {
        let rm = RecentMessage {
            message: Message::tool("file contents", "call_abc"),
            timestamp: chrono::Utc::now().naive_utc(),
            visibility: Visibility::User,
            turn_id: None,
        };

        let formatted = format_recent_message(&rm);
        assert!(
            formatted.contains("(call: call_abc)"),
            "should include tool call id in header"
        );
    }

    #[test]
    fn format_recent_message_includes_timestamp() {
        let timestamp = chrono::NaiveDate::from_ymd_opt(2026, 2, 21)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let rm = RecentMessage {
            message: Message::user("hello"),
            timestamp,
            visibility: Visibility::User,
            turn_id: None,
        };

        let formatted = format_recent_message(&rm);
        assert!(
            formatted.contains("2026-02-21"),
            "should include ISO date in timestamp"
        );
        assert!(
            formatted.contains("visibility: user"),
            "should include visibility"
        );
    }

    #[test]
    fn update_config_changes_thresholds() {
        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 1000,
                cooldown_secs: 60,
                force_threshold_tokens: 5000,
                failure_alert_after: 3,
                tz: chrono_tz::UTC,
                role_overrides: None,
            },
        );

        assert_eq!(observer.threshold_tokens(), 1000);
        assert_eq!(observer.cooldown_secs(), 60);
        assert_eq!(observer.force_threshold_tokens(), 5000);

        observer.update_config(ObserverConfig {
            threshold_tokens: 2000,
            cooldown_secs: 120,
            force_threshold_tokens: 10000,
            failure_alert_after: 3,
            tz: chrono_tz::US::Eastern,
            role_overrides: None,
        });

        assert_eq!(observer.threshold_tokens(), 2000);
        assert_eq!(observer.cooldown_secs(), 120);
        assert_eq!(observer.force_threshold_tokens(), 10000);
        assert_eq!(observer.timezone(), chrono_tz::US::Eastern);
    }

    #[tokio::test]
    async fn swap_provider_changes_model() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.episodes_dir())
            .await
            .unwrap();
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();

        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                ..ObserverConfig::default()
            },
        );

        let new_response = r#"{
            "observations": [
                {"content": "new provider obs", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ],
            "narrative": ""
        }"#;
        observer.swap_provider(Box::new(MockMemoryProvider::new(new_response)));

        let messages = make_recent_messages(5);
        let result = observer.extract(&messages, &layout, None).await.unwrap();
        assert_eq!(
            result.observations.len(),
            1,
            "should have 1 observation from new provider"
        );
        assert_eq!(
            result.observations.first().map(|o| o.content.as_str()),
            Some("new provider obs"),
            "content should come from new provider"
        );
    }

    #[tokio::test]
    async fn replace_from_updates_shared_arc_in_place_and_clears_backoff_wait() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.episodes_dir())
            .await
            .unwrap();
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();

        let observer = Arc::new(Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig {
                threshold_tokens: 10,
                ..ObserverConfig::default()
            },
        ));
        let held_by_worker = Arc::clone(&observer);

        assert_eq!(
            observer.automatic_failure_tracker().record_failure(),
            residuum_core::util::NoticeAction::FailureStarted
        );
        assert_eq!(
            held_by_worker.automatic_failure_tracker().gate(),
            residuum_core::util::RetryGate::Skip
        );

        let new_response = r#"{
            "observations": [
                {"content": "reloaded observer obs", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ],
            "narrative": ""
        }"#;
        let replacement = Observer::new(
            Box::new(MockMemoryProvider::new(new_response)),
            ObserverConfig {
                threshold_tokens: 42,
                ..ObserverConfig::default()
            },
        );
        observer.replace_from(replacement);

        assert_eq!(held_by_worker.threshold_tokens(), 42);
        assert_eq!(
            held_by_worker.automatic_failure_tracker().gate(),
            residuum_core::util::RetryGate::Proceed,
            "replace_from should clear backoff wait on existing Arc clones"
        );
        let messages = make_recent_messages(5);
        let result = held_by_worker
            .extract(&messages, &layout, None)
            .await
            .unwrap();
        assert_eq!(
            result.observations.first().map(|o| o.content.as_str()),
            Some("reloaded observer obs")
        );
        assert_eq!(
            held_by_worker.automatic_failure_tracker().record_success(),
            residuum_core::util::NoticeAction::Recovered
        );
    }

    #[tokio::test]
    async fn extract_returns_err_for_empty_messages() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());

        let observer = Observer::new(
            Box::new(MockMemoryProvider::new(SAMPLE_RESPONSE)),
            ObserverConfig::default(),
        );

        let result = observer.extract(&[], &layout, None).await;
        assert!(
            result.is_err(),
            "extract with empty messages should return Err"
        );
    }

    #[test]
    fn parse_extraction_items_skips_missing_content() {
        let items = vec![
            serde_json::json!({"timestamp": "2026-02-21T14:30", "visibility": "user"}),
            serde_json::json!({"content": "valid obs", "timestamp": "2026-02-21T14:31", "visibility": "user"}),
        ];
        let results = parse_extraction_items(&items, chrono_tz::UTC);
        assert_eq!(results.len(), 1, "item missing content should be skipped");
        assert_eq!(
            results.first().map(|e| e.content.as_str()),
            Some("valid obs")
        );
    }

    #[test]
    fn the_extraction_prompt_leaves_out_the_models_thinking() {
        let recent_messages = vec![RecentMessage {
            message: residuum_inference::Message::assistant("The answer is 42.".to_string(), None)
                .with_thinking(vec![residuum_inference::ThinkingBlock {
                    text: "private reasoning about the answer".to_string(),
                    signature: Some("sig-opaque-token".to_string()),
                    redacted: Some("encrypted-blob".to_string()),
                    part: None,
                    origin: None,
                    binding: None,
                }]),
            timestamp: chrono::Utc::now().naive_utc(),
            visibility: Visibility::User,
            turn_id: None,
        }];

        let prompt = build_extraction_prompt(&recent_messages, EXTRACTION_CONTENT_PROMPT);

        let everything: String = prompt
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            everything.contains("The answer is 42."),
            "the reply is still there"
        );
        for leaked in ["private reasoning", "sig-opaque-token", "encrypted-blob"] {
            assert!(
                !everything.contains(leaked),
                "{leaked} must not reach the observer: {everything}"
            );
        }
    }
}
