//! Memory pipeline helpers: observation, reflection, and persistence.
//!
//! Extraction (the LLM call) is [`Observer::extract`]'s job; persistence —
//! episode id allocation, the observation log, indexing, embedding, and the
//! reflector check — is the [`MemoryMergeWriter`]'s, shared with every
//! session run's own completion pipeline so episode numbering and log
//! appends never race. This module's job is the main agent's side of that
//! flow: loading/clearing `recent_messages.json`, saving the recent-context
//! narrative (session merges never touch it), and reloading the agent's
//! context after a merge.

use std::sync::Arc;

use residuum_agent::Agent;
use residuum_bus::Publisher;
use residuum_bus::notice::{publish_error, publish_notice};
use residuum_config::WorkspaceLayout;
use residuum_memory::merge_writer::MemoryMergeWriter;
use residuum_memory::observer::{ObserveAction, Observer, chunk_within};
use residuum_memory::recent_context::{RecentContext, save_recent_context};
use residuum_memory::recent_messages::{
    RecentMessage, append_recent_messages, load_recent_messages, remove_observed_recent_messages,
};
use residuum_memory::types::{SourceTag, Visibility};

/// Persist new messages and check whether observation thresholds are met.
///
/// Appends messages to the recent messages file and returns the appropriate
/// `ObserveAction` based on current token levels. `turn_id` is the
/// correlation id of the turn that produced these messages, or `None` for a
/// non-turn persist (e.g. a message with no matching turn).
pub(super) async fn persist_and_check_thresholds(
    new_messages: &[residuum_inference::Message],
    visibility: Visibility,
    observer: &Observer,
    layout: &WorkspaceLayout,
    tz: chrono_tz::Tz,
    turn_id: Option<&str>,
) -> ObserveAction {
    if new_messages.is_empty() {
        return ObserveAction::None;
    }

    if let Err(e) = append_recent_messages(
        &layout.recent_messages_json(),
        new_messages,
        visibility,
        tz,
        turn_id,
    )
    .await
    {
        tracing::warn!(error = %e, "failed to persist recent messages");
        return ObserveAction::None;
    }

    let recent = match load_recent_messages(&layout.recent_messages_json()).await {
        Ok(msgs) => msgs,
        Err(e) => {
            tracing::warn!(error = %e, "failed to load recent messages");
            return ObserveAction::None;
        }
    };

    observer.check_thresholds(&recent)
}

/// Subsystem handles for the main agent's observation flow. Owned/`Arc`'d
/// rather than borrowed so the same value can be handed to the background
/// post-turn worker (see `crate::post_turn`), which needs `'static`
/// data to spawn with — cheap to construct fresh per call, the same way a
/// borrow used to be.
#[derive(Clone)]
pub(crate) struct MemorySubsystems {
    pub observer: Arc<Observer>,
    pub merge_writer: Arc<MemoryMergeWriter>,
    pub layout: WorkspaceLayout,
    pub tz: chrono_tz::Tz,
    /// For the once-per-streak user notices on an automatic observer/reflector
    /// failure or recovery — see [`execute_observation`].
    pub publisher: Publisher,
}

impl MemorySubsystems {
    /// Snapshot the runtime's current memory components.
    pub(crate) fn from_runtime(rt: &crate::types::AgentRuntime) -> Self {
        Self {
            observer: Arc::clone(&rt.observer),
            merge_writer: Arc::clone(&rt.merge_writer),
            layout: rt.layout.clone(),
            tz: rt.tz,
            publisher: rt.publisher.clone(),
        }
    }
}

/// Run one observation cycle: extract, merge, and persist the file-only
/// outcomes (recent-context narrative, clearing observed messages).
///
/// Returns whether the caller should follow up with
/// [`apply_observation_reload`] — this function never touches `Agent`
/// itself, which is what makes it safe to run off the event loop (see
/// `crate::post_turn::MemoryWorker`); the reload it may call for
/// has to happen back on the main loop instead.
///
/// This is the *automatic* trigger (a threshold crossing) — it backs off
/// after a failure rather than re-attempting, and re-spending an LLM call,
/// on every later crossing while recent messages keep accumulating
/// unobserved; see [`Observer::automatic_failure_tracker`]. A manually
/// forced observe ([`execute_forced_observation`]) always attempts regardless.
///
/// `shutdown` cancelled while the extraction call is in flight drops the
/// cycle with nothing written; once extraction returns, the merge and the
/// removal of observed messages run to completion.
#[tracing::instrument(skip_all)]
pub(crate) async fn execute_observation(
    mem: &MemorySubsystems,
    shutdown: &tokio_util::sync::CancellationToken,
) -> bool {
    use residuum_core::util::{NoticeAction, RetryGate};

    let recent = match load_recent_messages(&mem.layout.recent_messages_json()).await {
        Ok(msgs) => msgs,
        Err(e) => {
            tracing::warn!(error = %e, "failed to load recent messages for observation");
            return false;
        }
    };

    if recent.is_empty() {
        return false;
    }

    let tracker = mem.observer.automatic_failure_tracker();
    if tracker.gate() == RetryGate::Skip {
        tracing::debug!("observer is backing off after a recent failure, skipping this attempt");
        raise_failure_alarm_if_due(mem, &recent, None).await;
        return false;
    }

    let pass = observe_in_chunks(mem, &recent, shutdown).await;
    for notice in &pass.reflector_notices {
        publish_reflector_notice(&mem.publisher, *notice).await;
    }
    let unobserved = recent.get(pass.observed..).unwrap_or_default();
    match pass.stopped {
        None => {
            if tracker.record_success() == NoticeAction::Recovered {
                publish_notice(
                    &mem.publisher,
                    "[memory] the observer has recovered".to_string(),
                )
                .await;
            }
        }
        Some(StopReason::Shutdown) => {}
        Some(StopReason::Extract(e)) => {
            tracing::warn!(error = %e, observed = pass.observed, "observer failed");
            if tracker.record_failure() == NoticeAction::FailureStarted {
                publish_notice(
                    &mem.publisher,
                    "[memory] the observer couldn't process recent messages; it will keep retrying \
                     with a backing-off delay. Recent messages are safe and will be observed once \
                     it recovers."
                        .to_string(),
                )
                .await;
            }
            raise_failure_alarm_if_due(mem, unobserved, Some(format!("{e:#}"))).await;
        }
        Some(StopReason::Merge(e)) => {
            tracing::warn!(error = %e, observed = pass.observed, "failed to merge observation");
            if tracker.record_failure() == NoticeAction::FailureStarted {
                publish_notice(
                    &mem.publisher,
                    "[memory] the observer extracted new observations but couldn't save them; it \
                     will keep retrying with a backing-off delay."
                        .to_string(),
                )
                .await;
            }
            raise_failure_alarm_if_due(mem, unobserved, Some(format!("{e:#}"))).await;
        }
    }
    pass.observed > 0
}

/// Alarm the owner and the agent that the observer keeps failing, once per
/// failure streak, when [`Observer::claim_failure_alarm`] says it is due: the
/// first failure notice is easy to miss, and a buffer that keeps growing
/// unobserved eventually outgrows the main model's context window.
async fn raise_failure_alarm_if_due(
    mem: &MemorySubsystems,
    unobserved: &[RecentMessage],
    cause: Option<String>,
) {
    let Some(alarm) = mem.observer.claim_failure_alarm(unobserved) else {
        return;
    };
    tracing::error!(
        consecutive_failures = alarm.consecutive_failures,
        buffer_tokens = alarm.buffer_tokens,
        force_threshold_tokens = alarm.force_threshold_tokens,
        "observer keeps failing and the conversation is not being summarized"
    );
    publish_error(
        &mem.publisher,
        format!(
            "Memory is falling behind: summarizing the conversation has failed {} times in a \
             row, and about {} tokens of it are still waiting. The conversation keeps growing \
             until this is fixed, and can eventually stop the agent from answering. Check the \
             memory model in Settings, or send /observe to try again.",
            alarm.consecutive_failures, alarm.buffer_tokens
        ),
        cause,
    )
    .await;
    let event = residuum_bus::MessageEvent::from_background(format!(
        "[Memory Alert] The observer, which summarizes older conversation into memory, has \
         failed {} times in a row. About {} tokens of this conversation are waiting to be \
         summarized (it is forced at {}). Until it recovers your context keeps growing and can \
         eventually exceed the model's limit. The owner has been alerted; mention it to them \
         if they are around.",
        alarm.consecutive_failures, alarm.buffer_tokens, alarm.force_threshold_tokens
    ));
    if let Err(e) = mem
        .publisher
        .publish(residuum_bus::topics::UserMessage, event)
        .await
    {
        tracing::warn!(error = %e, "failed to tell main about the observer failure alarm");
    }
}

/// Why a chunked pass over the buffer ended before its last chunk.
enum StopReason {
    /// The gateway is shutting down; nothing more is written.
    Shutdown,
    /// The observer's model call failed or its answer couldn't be used.
    Extract(anyhow::Error),
    /// The extraction came back but couldn't be saved.
    Merge(anyhow::Error),
}

/// What one pass over the buffer got through.
struct ChunkedPass {
    /// Messages observed and already removed from the buffer.
    observed: usize,
    reflected: bool,
    reflector_notices: Vec<residuum_core::util::NoticeAction>,
    /// `None` when every chunk was observed.
    stopped: Option<StopReason>,
}

/// Observe `recent` (the buffer as loaded) in consecutive chunks that each
/// fit the observer's force threshold, oldest first, the way a session run's
/// transcript is — see [`chunk_within`]. Each chunk becomes its own episode
/// and leaves the buffer as soon as it is saved, so progress survives a
/// later chunk failing: that chunk and the ones after it stay in the buffer
/// for the next attempt.
async fn observe_in_chunks(
    mem: &MemorySubsystems,
    recent: &[RecentMessage],
    shutdown: &tokio_util::sync::CancellationToken,
) -> ChunkedPass {
    let chunks = chunk_within(recent, mem.observer.force_threshold_tokens());
    let chunk_count = chunks.len();
    let mut pass = ChunkedPass {
        observed: 0,
        reflected: false,
        reflector_notices: Vec::new(),
        stopped: None,
    };
    for (index, chunk) in chunks.into_iter().enumerate() {
        let shrunk = tokio::select! {
            biased;
            () = shutdown.cancelled() => {
                tracing::debug!("shutting down, dropping in-flight observation before it was written");
                pass.stopped = Some(StopReason::Shutdown);
                return pass;
            }
            shrunk = mem.observer.extract_shrinking(chunk, &mem.layout, None) => shrunk,
        };
        // A chunk the observer had to split comes back as several
        // extractions; each is saved, in order, before a failure is acted on.
        for extraction in shrunk.extractions {
            let covered = extraction.messages.len();
            match mem
                .merge_writer
                .merge(extraction, SourceTag::main(), mem.tz)
                .await
            {
                Ok(outcome) => {
                    tracing::info!(
                        episode_id = %outcome.id,
                        chunk = index + 1,
                        chunks = chunk_count,
                        messages = covered,
                        "observer extracted episode"
                    );
                    persist_observation_outcome(mem, &outcome, covered).await;
                    pass.observed += covered;
                    if outcome.reflected {
                        tracing::info!(episode_id = %outcome.id, "reflection triggered");
                        pass.reflected = true;
                    }
                    pass.reflector_notices.extend(outcome.reflector_notice);
                }
                Err(e) => {
                    pass.stopped = Some(StopReason::Merge(e));
                    return pass;
                }
            }
        }
        if let Some(e) = shrunk.error {
            pass.stopped = Some(StopReason::Extract(e));
            return pass;
        }
    }
    pass
}

/// Tell the user about an automatic reflector failure/recovery, in the same
/// once-per-streak shape as the observer's own notices above.
async fn publish_reflector_notice(
    publisher: &Publisher,
    notice: residuum_core::util::NoticeAction,
) {
    use residuum_core::util::NoticeAction;
    match notice {
        NoticeAction::FailureStarted => {
            publish_notice(
                publisher,
                "[memory] the reflector couldn't compress the observation log; it will keep \
                 retrying with a backing-off delay. Nothing is lost — observations just won't be \
                 compressed until it recovers."
                    .to_string(),
            )
            .await;
        }
        NoticeAction::Recovered => {
            publish_notice(
                publisher,
                "[memory] the reflector has recovered".to_string(),
            )
            .await;
        }
        NoticeAction::None => {}
    }
}

/// Persist a successful merge's file-only side effects: save the
/// recent-context narrative and remove the `observed` messages the cycle
/// loaded (and only those — a turn that ended while the cycle ran appended
/// messages it never saw, and they wait for the next cycle).
/// No `Agent` access needed — see [`execute_observation`]'s own doc for why
/// that matters. Only the main agent's own observations replace the
/// recent-context narrative — session merges never touch it (see the
/// design's "Memory model").
async fn persist_observation_outcome(
    mem: &MemorySubsystems,
    outcome: &residuum_memory::merge_writer::MergeOutcome,
    observed: usize,
) {
    if let Some(narrative) = &outcome.narrative {
        let ctx = RecentContext {
            narrative: narrative.clone(),
            created_at: residuum_core::time::now_local(mem.observer.timezone()),
            episode_id: outcome.id.clone(),
        };
        if let Err(e) = save_recent_context(&mem.layout.recent_context_json(), &ctx).await {
            tracing::warn!(error = %e, "failed to save recent context");
        }
    }

    if let Err(e) =
        remove_observed_recent_messages(&mem.layout.recent_messages_json(), observed).await
    {
        tracing::warn!(error = %e, observed, "failed to remove observed recent messages");
    }
}

/// The `Agent`-touching tail of a successful observation: rotate its
/// in-memory history and reload the observations/recent-context views it
/// assembles prompts from.
///
/// Always applied on the main loop, from the background worker's result
/// once a cycle finishes (see `crate::post_turn`) — never from
/// inside the background task itself, since `Agent` isn't shared off the
/// event loop.
/// This is the "one step stale" window the owner accepted: a turn that
/// starts before this runs still sees the pre-observation context.
pub(crate) async fn apply_observation_reload(agent: &mut Agent, layout: &WorkspaceLayout) {
    agent.rotate_messages_after_observation();
    if let Err(e) = agent.reload_observations(layout).await {
        tracing::warn!(error = %e, "failed to reload observations");
    }
    if let Err(e) = agent.reload_recent_context(layout).await {
        tracing::warn!(error = %e, "failed to reload recent context");
    }
}

/// Force an observation cycle regardless of token threshold (`/observe`):
/// extract, merge, remove the observed messages, and tell the user how it
/// went. Returns whether it merged anything, for the caller to follow up
/// with [`apply_observation_reload`] on the main loop.
///
/// Unlike [`execute_observation`], this ignores the automatic backoff and
/// reports every outcome to the user. `shutdown` cancels it the same way.
#[tracing::instrument(skip_all)]
pub(crate) async fn execute_forced_observation(
    mem: &MemorySubsystems,
    shutdown: &tokio_util::sync::CancellationToken,
) -> bool {
    let publisher = &mem.publisher;
    let recent = match load_recent_messages(&mem.layout.recent_messages_json()).await {
        Ok(msgs) => msgs,
        Err(e) => {
            tracing::warn!(error = %e, "forced observe failed to load recent messages");
            publish_error(
                publisher,
                "Couldn't summarize older messages. Try again.".to_string(),
                Some(format!("{e:#}")),
            )
            .await;
            return false;
        }
    };

    if recent.is_empty() {
        publish_notice(
            publisher,
            "There are no recent messages to summarize.".to_string(),
        )
        .await;
        return false;
    }

    let pass = observe_in_chunks(mem, &recent, shutdown).await;
    let count = pass.observed;
    let partial = if count == 0 {
        String::new()
    } else {
        format!(
            " Summarized {count} older message{} before it stopped; the rest are still waiting.",
            if count == 1 { "" } else { "s" }
        )
    };
    // A manual force always attempts regardless of the automatic tracker's
    // backoff state, but still reports its outcome to it — a working manual
    // retry should un-stick a stuck automatic backoff just as readily as a
    // later automatic success would.
    match pass.stopped {
        Some(StopReason::Shutdown) => return count > 0,
        Some(StopReason::Extract(e)) => {
            mem.observer.automatic_failure_tracker().record_failure();
            tracing::warn!(error = %e, observed = count, "forced observe failed");
            publish_error(
                publisher,
                format!("Couldn't summarize older messages. Try again.{partial}"),
                Some(format!("{e:#}")),
            )
            .await;
            return count > 0;
        }
        Some(StopReason::Merge(e)) => {
            tracing::warn!(error = %e, observed = count, "forced observe failed to merge");
            publish_error(
                publisher,
                format!("Couldn't summarize older messages. Try again.{partial}"),
                Some(format!("{e:#}")),
            )
            .await;
            return count > 0;
        }
        None => {
            mem.observer.automatic_failure_tracker().record_success();
        }
    }

    let suffix = if pass.reflected {
        " and condensed the memory log"
    } else {
        ""
    };
    let notice = format!(
        "Summarized {count} older message{}{suffix}.",
        if count == 1 { "" } else { "s" }
    );
    publish_notice(publisher, notice).await;
    true
}

/// Force a reflection cycle regardless of observation log size (`/reflect`)
/// and tell the user how it went. Returns whether the log was rewritten,
/// for the caller to reload the agent's observations on the main loop.
///
/// `shutdown` drops the reflection. Its one write to the log is atomic, so
/// the log is either replaced or left as it was.
#[tracing::instrument(skip_all)]
pub(crate) async fn execute_forced_reflection(
    mem: &MemorySubsystems,
    shutdown: &tokio_util::sync::CancellationToken,
) -> bool {
    let publisher = &mem.publisher;
    let result = tokio::select! {
        biased;
        () = shutdown.cancelled() => {
            tracing::debug!("shutting down, dropping forced reflection");
            return false;
        }
        result = mem.merge_writer.force_reflect() => result,
    };
    // Same reasoning as `execute_forced_observation`: this bypasses the
    // automatic reflector tracker's backoff gate, but still reports its
    // outcome to it.
    match result {
        Ok(compressed) => {
            mem.merge_writer
                .reflector_failure_tracker()
                .record_success();
            publish_notice(
                publisher,
                format!(
                    "Condensed the memory log into {} observations.",
                    compressed.observations.len()
                ),
            )
            .await;
            true
        }
        Err(e) => {
            mem.merge_writer
                .reflector_failure_tracker()
                .record_failure();
            tracing::warn!(error = %e, "forced reflect failed");
            publish_error(
                publisher,
                "Couldn't condense the memory log. Try again.".to_string(),
                Some(format!("{e:#}")),
            )
            .await;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use residuum_agent::{AgentConfig, HopCounter};
    use residuum_bus::testing::{bus_barrier, next_event};
    use residuum_bus::{ErrorEvent, NoticeEvent, NotifyName, SYSTEM_CHANNEL, spawn_broker, topics};
    use residuum_inference::CompletionOptions;
    use residuum_memory::recent_messages::append_recent_messages;
    use residuum_memory::reflector::{Reflector, ReflectorConfig};
    use residuum_memory::search::MemoryIndex;

    const TEST_TZ: chrono_tz::Tz = chrono_tz::UTC;

    fn test_agent() -> Agent {
        Agent::new(
            Box::new(residuum_inference::NullProvider),
            residuum_agent::ToolRegistry::new(),
            residuum_mcp::McpRegistry::new_shared(),
            residuum_workspace::identity::IdentityFiles::default(),
            AgentConfig {
                options: CompletionOptions::default(),
                tz: TEST_TZ,
                layout: None,
            },
            HopCounter::new(0),
        )
    }

    fn always_failing_observer() -> Observer {
        // The observer's threshold config is irrelevant here — the test
        // calls `execute_observation` directly rather than going through
        // `check_thresholds` — only the `NullProvider`'s guaranteed error
        // matters.
        Observer::new(
            Box::new(residuum_inference::NullProvider),
            residuum_memory::observer::ObserverConfig::default(),
        )
    }

    fn merge_writer(layout: &WorkspaceLayout) -> Arc<MemoryMergeWriter> {
        let search_index =
            Arc::new(MemoryIndex::open_or_create(&layout.search_index_dir()).unwrap());
        let reflector = Reflector::new(
            Box::new(residuum_inference::NullProvider),
            ReflectorConfig {
                threshold_tokens: usize::MAX,
                ..ReflectorConfig::default()
            },
        );
        Arc::new(MemoryMergeWriter::new(
            reflector,
            layout.clone(),
            search_index,
            None,
            None,
        ))
    }

    #[tokio::test]
    async fn automatic_observer_failure_notifies_once_then_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        append_recent_messages(
            &layout.recent_messages_json(),
            &[residuum_inference::Message::user("hello")],
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();

        let observer = always_failing_observer();
        let mw = merge_writer(&layout);
        let handle = spawn_broker();
        let mut notices = handle
            .subscribe::<_, NoticeEvent>(topics::Notification(NotifyName::from(SYSTEM_CHANNEL)))
            .await
            .unwrap();
        let publisher = handle.publisher();

        let mem = MemorySubsystems {
            observer: Arc::new(observer),
            merge_writer: mw,
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher,
        };

        // First attempt: extract fails (NullProvider always errors) — a new
        // failure streak, so the user is told once.
        assert!(
            !execute_observation(&mem, &tokio_util::sync::CancellationToken::new()).await,
            "a failed cycle must not report a reload"
        );
        let first_notice = next_event("the first observer failure notice", &mut notices).await;
        assert!(
            first_notice.message.contains("observer"),
            "got: {}",
            first_notice.message
        );

        // Recent messages must still be there — a failed observation never
        // clears the buffer, so a later success can still observe them.
        let still_pending = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert_eq!(
            still_pending.len(),
            1,
            "a failed observation must not discard unobserved messages"
        );

        // Second attempt, immediately after: backing off, so no repeat
        // attempt and no repeat notice.
        assert!(
            !execute_observation(&mem, &tokio_util::sync::CancellationToken::new()).await,
            "backed off, so nothing should have run"
        );
        bus_barrier(&handle).await;
        assert!(
            notices.drain().is_empty(),
            "must not renotify while backing off from the same failure streak"
        );
    }

    #[tokio::test]
    async fn repeated_observer_failures_alarm_the_owner_and_the_agent_once() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        append_recent_messages(
            &layout.recent_messages_json(),
            &[residuum_inference::Message::user("hello")],
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();
        let observer = Observer::new(
            Box::new(residuum_inference::NullProvider),
            residuum_memory::observer::ObserverConfig {
                failure_alert_after: 2,
                ..residuum_memory::observer::ObserverConfig::default()
            },
        );
        let handle = spawn_broker();
        let mut errors = subscribe_errors(&handle).await;
        let mut to_main: residuum_bus::Subscriber<residuum_bus::MessageEvent> =
            handle.subscribe(topics::UserMessage).await.unwrap();
        let mem = MemorySubsystems {
            observer: Arc::new(observer),
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: handle.publisher(),
        };
        let shutdown = tokio_util::sync::CancellationToken::new();
        let tracker = mem.observer.automatic_failure_tracker();

        execute_observation(&mem, &shutdown).await;
        bus_barrier(&handle).await;
        assert!(errors.drain().is_empty(), "one failure is not an alarm yet");

        tracker.clear_backoff_wait();
        execute_observation(&mem, &shutdown).await;
        let error = next_event("the failure alarm", &mut errors).await;
        assert!(
            error.message.contains("2 times in a row"),
            "got: {}",
            error.message
        );
        assert!(
            error.details.is_some_and(|d| d.contains("null provider")),
            "the cause rides in details"
        );
        let told = next_event("the message to main", &mut to_main).await;
        assert!(
            told.content.contains("[Memory Alert]"),
            "got: {}",
            told.content
        );

        tracker.clear_backoff_wait();
        execute_observation(&mem, &shutdown).await;
        bus_barrier(&handle).await;
        assert!(
            errors.drain().is_empty(),
            "the same failure streak must not alarm again"
        );
    }

    #[tokio::test]
    async fn apply_observation_reload_does_not_panic_with_no_prior_state() {
        // The main-loop-applied tail of a successful observation cycle (see
        // `crate::post_turn`) — this only needs to run cleanly
        // against a freshly created workspace with nothing on disk yet, the
        // same as a brand new gateway's first observation.
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        let mut agent = test_agent();

        apply_observation_reload(&mut agent, &layout).await;
    }

    #[tokio::test]
    async fn persist_and_check_thresholds_sets_turn_id_from_the_turn_correlation_id() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        let observer = always_failing_observer();

        persist_and_check_thresholds(
            &[residuum_inference::Message::user("hello")],
            Visibility::User,
            &observer,
            &layout,
            TEST_TZ,
            Some("turn-abc"),
        )
        .await;

        let recent = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert_eq!(
            recent.first().and_then(|m| m.turn_id.clone()),
            Some("turn-abc".to_string()),
            "persisted message should carry the turn's correlation id"
        );
    }

    #[tokio::test]
    async fn persist_and_check_thresholds_leaves_turn_id_none_when_not_given() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        let observer = always_failing_observer();

        persist_and_check_thresholds(
            &[residuum_inference::Message::user("hello")],
            Visibility::Background,
            &observer,
            &layout,
            TEST_TZ,
            None,
        )
        .await;

        let recent = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert_eq!(
            recent.first().and_then(|m| m.turn_id.clone()),
            None,
            "a persist with no turn id should leave the field unset"
        );
    }

    async fn subscribe_notices(
        handle: &residuum_bus::BusHandle,
    ) -> residuum_bus::Subscriber<NoticeEvent> {
        handle
            .subscribe::<_, NoticeEvent>(topics::Notification(NotifyName::from(SYSTEM_CHANNEL)))
            .await
            .unwrap()
    }

    async fn subscribe_errors(
        handle: &residuum_bus::BusHandle,
    ) -> residuum_bus::Subscriber<ErrorEvent> {
        handle
            .subscribe::<_, ErrorEvent>(topics::Notification(NotifyName::from(SYSTEM_CHANNEL)))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn forced_observe_with_no_recent_messages_reads_as_plain_language() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();

        let handle = spawn_broker();
        let mut notices = subscribe_notices(&handle).await;
        let publisher = handle.publisher();
        let mem = MemorySubsystems {
            observer: Arc::new(always_failing_observer()),
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: publisher.clone(),
        };
        execute_forced_observation(&mem, &tokio_util::sync::CancellationToken::new()).await;

        let notice = next_event("the published notice", &mut notices).await;
        assert_eq!(notice.message, "There are no recent messages to summarize.");
    }

    #[tokio::test]
    async fn forced_observe_failure_reports_plain_message_with_cause_in_details() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        append_recent_messages(
            &layout.recent_messages_json(),
            &[residuum_inference::Message::user("hello")],
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();

        let handle = spawn_broker();
        let mut errors = subscribe_errors(&handle).await;
        let publisher = handle.publisher();
        let mem = MemorySubsystems {
            observer: Arc::new(always_failing_observer()),
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: publisher.clone(),
        };
        execute_forced_observation(&mem, &tokio_util::sync::CancellationToken::new()).await;

        let error = next_event("the published error", &mut errors).await;
        assert_eq!(
            error.message,
            "Couldn't summarize older messages. Try again."
        );
        assert!(
            error.details.is_some_and(|d| d.contains("null provider")),
            "the technical cause should be in details, not the message"
        );
    }

    #[tokio::test]
    async fn forced_observe_success_notice_reads_as_plain_language() {
        const EXTRACT_RESPONSE: &str = r#"{
            "observations": [
                {"content": "an observation", "timestamp": "2026-02-21T14:30", "visibility": "user"}
            ],
            "narrative": ""
        }"#;
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        append_recent_messages(
            &layout.recent_messages_json(),
            &[
                residuum_inference::Message::user("hello"),
                residuum_inference::Message::user("world"),
            ],
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();

        let observer = Arc::new(Observer::new(
            Box::new(residuum_memory::testing::MockMemoryProvider::new(
                EXTRACT_RESPONSE,
            )),
            residuum_memory::observer::ObserverConfig::default(),
        ));
        let handle = spawn_broker();
        let mut notices = subscribe_notices(&handle).await;
        let publisher = handle.publisher();
        let mem = MemorySubsystems {
            observer,
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: publisher.clone(),
        };
        execute_forced_observation(&mem, &tokio_util::sync::CancellationToken::new()).await;

        let notice = next_event("the published notice", &mut notices).await;
        assert_eq!(notice.message, "Summarized 2 older messages.");
    }

    const CHUNK_RESPONSE: &str = r#"{
        "observations": [
            {"content": "an observation", "timestamp": "2026-02-21T14:30", "visibility": "user"}
        ],
        "narrative": ""
    }"#;

    /// Three messages of roughly 75 estimated tokens each, under a 100-token
    /// force threshold, so every message is its own chunk.
    async fn seed_three_oversized_messages(layout: &WorkspaceLayout) {
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        let messages: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|c| residuum_inference::Message::user(c.repeat(300)))
            .collect();
        append_recent_messages(
            &layout.recent_messages_json(),
            &messages,
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();
    }

    fn chunking_mem(
        layout: &WorkspaceLayout,
        provider: residuum_memory::testing::ScriptedMemoryProvider,
        publisher: Publisher,
    ) -> MemorySubsystems {
        let observer = Observer::new(
            Box::new(provider),
            residuum_memory::observer::ObserverConfig {
                force_threshold_tokens: 100,
                ..residuum_memory::observer::ObserverConfig::default()
            },
        );
        MemorySubsystems {
            observer: Arc::new(observer),
            merge_writer: merge_writer(layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher,
        }
    }

    #[tokio::test]
    async fn automatic_observation_splits_an_oversized_buffer_into_threshold_sized_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        seed_three_oversized_messages(&layout).await;
        let provider = residuum_memory::testing::ScriptedMemoryProvider::new(CHUNK_RESPONSE);
        let prompts = provider.prompts();
        let handle = spawn_broker();
        let mem = chunking_mem(&layout, provider, handle.publisher());

        assert!(execute_observation(&mem, &tokio_util::sync::CancellationToken::new()).await);

        assert_eq!(
            prompts.lock().unwrap().len(),
            3,
            "each over-threshold chunk must be its own observer call"
        );
        let left = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert!(left.is_empty(), "every chunk was observed and removed");
    }

    #[tokio::test]
    async fn automatic_observation_keeps_unobserved_chunks_when_a_later_one_fails() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        seed_three_oversized_messages(&layout).await;
        let provider =
            residuum_memory::testing::ScriptedMemoryProvider::new(CHUNK_RESPONSE).with_script(
                vec![Ok(CHUNK_RESPONSE.to_string()), Err("boom".to_string())],
            );
        let handle = spawn_broker();
        let mem = chunking_mem(&layout, provider, handle.publisher());

        assert!(
            execute_observation(&mem, &tokio_util::sync::CancellationToken::new()).await,
            "the first chunk was observed, so the agent still reloads"
        );

        let left = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert_eq!(
            left.len(),
            2,
            "the failed chunk and the one after it stay for the next attempt"
        );
        assert_eq!(
            mem.observer.automatic_failure_tracker().gate(),
            residuum_core::util::RetryGate::Skip,
            "the failed chunk starts the backoff"
        );
    }

    #[tokio::test]
    async fn a_cut_off_observer_answer_is_retried_as_halves_and_both_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        let messages: Vec<_> = (0..8)
            .map(|i| residuum_inference::Message::user(format!("{i}{}", "x".repeat(400))))
            .collect();
        append_recent_messages(
            &layout.recent_messages_json(),
            &messages,
            Visibility::User,
            TEST_TZ,
            None,
        )
        .await
        .unwrap();
        let provider = residuum_memory::testing::ScriptedMemoryProvider::new(CHUNK_RESPONSE)
            .with_script(vec![Ok(String::new())]);
        let prompts = provider.prompts();
        let handle = spawn_broker();
        let observer = Observer::new(
            Box::new(provider),
            residuum_memory::observer::ObserverConfig::default(),
        );
        let mem = MemorySubsystems {
            observer: Arc::new(observer),
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: handle.publisher(),
        };

        assert!(execute_observation(&mem, &tokio_util::sync::CancellationToken::new()).await);

        assert_eq!(
            prompts.lock().unwrap().len(),
            3,
            "the cut-off call, then one call per half"
        );
        let left = load_recent_messages(&layout.recent_messages_json())
            .await
            .unwrap();
        assert!(left.is_empty(), "both halves were observed and removed");
        assert_eq!(
            mem.observer.automatic_failure_tracker().gate(),
            residuum_core::util::RetryGate::Proceed,
            "a truncation the halves recovered from is not a failure"
        );
    }

    #[tokio::test]
    async fn forced_observation_chunks_the_buffer_and_counts_every_message() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        seed_three_oversized_messages(&layout).await;
        let provider = residuum_memory::testing::ScriptedMemoryProvider::new(CHUNK_RESPONSE);
        let prompts = provider.prompts();
        let handle = spawn_broker();
        let mut notices = subscribe_notices(&handle).await;
        let mem = chunking_mem(&layout, provider, handle.publisher());

        assert!(
            execute_forced_observation(&mem, &tokio_util::sync::CancellationToken::new()).await
        );

        assert_eq!(prompts.lock().unwrap().len(), 3);
        let notice = next_event("the published notice", &mut notices).await;
        assert_eq!(notice.message, "Summarized 3 older messages.");
    }

    async fn seed_observation_log(layout: &WorkspaceLayout) {
        let mut log = residuum_memory::types::ObservationLog::new();
        log.observations.push(residuum_memory::types::Observation {
            timestamp: chrono::Utc::now().naive_utc(),
            source_episodes: Some("ep-001".to_string()),
            visibility: Visibility::User,
            content: "an observation".to_string(),
            source: SourceTag::main(),
        });
        residuum_memory::log_store::save_observation_log(&layout.observations_json(), &log)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn forced_reflect_failure_reports_plain_message_with_cause_in_details() {
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        seed_observation_log(&layout).await;

        let handle = spawn_broker();
        let mut errors = subscribe_errors(&handle).await;
        let mem = MemorySubsystems {
            observer: Arc::new(always_failing_observer()),
            merge_writer: merge_writer(&layout),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: handle.publisher(),
        };

        assert!(
            !execute_forced_reflection(&mem, &tokio_util::sync::CancellationToken::new()).await
        );

        let error = next_event("the published error", &mut errors).await;
        assert_eq!(
            error.message,
            "Couldn't condense the memory log. Try again."
        );
        assert!(
            error.details.is_some_and(|d| d.contains("null provider")),
            "the technical cause should be in details, not the message"
        );
    }

    #[tokio::test]
    async fn forced_reflect_success_notice_reads_as_plain_language() {
        const COMPRESSED_RESPONSE: &str = r#"{"observations": [{"content": "compressed", "timestamp": "2026-02-21T14:30", "visibility": "user"}]}"#;
        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path());
        tokio::fs::create_dir_all(layout.memory_dir())
            .await
            .unwrap();
        seed_observation_log(&layout).await;

        let search_index =
            Arc::new(MemoryIndex::open_or_create(&layout.search_index_dir()).unwrap());
        let reflector = Reflector::new(
            Box::new(residuum_memory::testing::MockMemoryProvider::new(
                COMPRESSED_RESPONSE,
            )),
            ReflectorConfig::default(),
        );
        let handle = spawn_broker();
        let mut notices = subscribe_notices(&handle).await;
        let mem = MemorySubsystems {
            observer: Arc::new(always_failing_observer()),
            merge_writer: Arc::new(MemoryMergeWriter::new(
                reflector,
                layout.clone(),
                search_index,
                None,
                None,
            )),
            layout: layout.clone(),
            tz: TEST_TZ,
            publisher: handle.publisher(),
        };

        assert!(execute_forced_reflection(&mem, &tokio_util::sync::CancellationToken::new()).await);

        let notice = next_event("the published notice", &mut notices).await;
        assert_eq!(
            notice.message,
            "Condensed the memory log into 1 observations."
        );
    }
}
